//! CR 616.1 + CR 101.4: the staged population's live replacement-choice
//! scheduler. Every member is consulted once; a member whose consultation parks
//! a decision holds it; the outstanding decisions are asked in APNAP order
//! (CR 101.4); a player with several chooses which comes first (CR 101.4c); and
//! the scheduler asks again after every answer, so APNAP order restarts when a
//! nonactive player's answer exposes an earlier seat's choice (CR 101.4d).
//! Printed Oracle text is quoted from the card data.
//!
//! Infrastructure exception: Auras are attached and control is changed by
//! setting the objects directly, instead of casting them; every destruction
//! population is produced by a public cast.

use engine::game::object_reads::Reader;
use std::sync::Arc;

use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::replacement::ReplacementWork;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{ChosenAttribute, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::support::{advance_until_stack_empty_and_collect_events, assert_damage_dealt};

const WRATH_OF_GOD: &str = "Destroy all creatures. They can't be regenerated.";
const DAY_OF_JUDGMENT: &str = "Destroy all creatures.";
const HYENA_UMBRA: &str = "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";
const SPIDER_UMBRA: &str = "Enchant creature\nEnchanted creature gets +1/+1 and has reach. (It can block creatures with flying.)\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";
const FELIDAR_UMBRA: &str = "Enchant creature\nEnchanted creature has lifelink.\n{1}{W}: Attach this Aura to target creature you control.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";
const DAUTHI_VOIDWALKER: &str = "Shadow (This creature can block or be blocked by only creatures with shadow.)\nIf a card would be put into an opponent's graveyard from anywhere, instead exile it with a void counter on it.\n{T}, Sacrifice this creature: Choose an exiled card an opponent owns with a void counter on it. You may play it this turn without paying its mana cost.";
const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";
const PROGENITUS: &str = "Protection from everything\nIf Progenitus would be put into a graveyard from anywhere, reveal Progenitus and shuffle it into its owner's library instead.";

fn zero_cost_spell(scenario: &mut GameScenario, name: &str, oracle: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn umbra(scenario: &mut GameScenario, owner: PlayerId, name: &str, oracle: &str) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(owner, name, oracle)
        .with_subtypes(vec!["Aura"])
        .id()
}

fn attach(runner: &mut GameRunner, aura: ObjectId, host: ObjectId) {
    engine::game::effects::attach::attach_to(runner.state_mut(), aura, host);
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn attached_to(runner: &GameRunner, aura: ObjectId) -> Option<ObjectId> {
    match runner.state().objects[&aura].attached_to {
        Some(AttachTarget::Object(host)) => Some(host),
        _ => None,
    }
}

/// Save at the current prompt, validate it at rest, and reopen it.
fn round_trip(runner: &mut GameRunner) {
    runner
        .state()
        .resolution_stack
        .validate_at_rest(&runner.state().waiting_for)
        .expect("the prompt validates before the save");
    let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("the prompt serializes");
    let restored = serde_json::from_str::<PersistedGameState>(&saved)
        .expect("the prompt decodes")
        .into_game_state()
        .expect("the prompt restores through checked restore");
    restored
        .resolution_stack
        .validate_at_rest(&restored.waiting_for)
        .expect("the reopened prompt validates");
    *runner.state_mut() = restored;
}

/// CR 614.5 + CR 701.8a: only a consulted, approved member retains outer debt.
fn assert_no_outer_destroy_approval(state: &engine::types::game_state::GameState, case: &str) {
    use engine::types::game_state::{
        StagedBatchMemberState, StagedDestroyOuterApproval, StagedMemberOperation,
    };
    for frame in state.resolution_stack.iter() {
        if let engine::types::resolution::ResolutionFrame::BatchDelivery(batch) = frame {
            if let Some(staged) = &batch.staged {
                for member in &staged.members {
                    let approved = matches!(member.operation, StagedMemberOperation::Destroy(op)
                        if op.outer == StagedDestroyOuterApproval::Approved);
                    if !approved
                        || matches!(
                            member.state,
                            StagedBatchMemberState::Unconsulted
                                | StagedBatchMemberState::Abandoned
                                | StagedBatchMemberState::OuterConsulting
                        )
                    {
                        assert!(
                            member.approved_outer.is_none(),
                            "{case}: invalid retained outer approval"
                        );
                    }
                }
            }
        }
    }
}

/// Cast `spell` and pass priority until the population's first decision.
fn cast_until_decision(runner: &mut GameRunner, spell: ObjectId) {
    runner.cast(spell).commit();
    pass_until_decision(runner);
}

/// Pass priority until a player has another decision to make.
fn pass_until_decision(runner: &mut GameRunner) {
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes");
    }
}

/// The asked replacement choice: its chooser and the object its event is about.
fn asked_choice(runner: &GameRunner) -> (PlayerId, ObjectId) {
    let WaitingFor::ReplacementChoice { player, .. } = runner.state().waiting_for else {
        panic!(
            "expected a replacement choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let subject = runner
        .state()
        .pending_replacement
        .as_ref()
        .and_then(|pending| pending.proposed.affected_object_id())
        .expect("the published decision is about an object");
    (player, subject)
}

/// Apply the replacement whose source is `source`.
fn choose_source(runner: &mut GameRunner, source: ObjectId) {
    let index = candidate_index(runner, source);
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("the chooser answers");
}

/// Where the asked choice lists the replacement whose source is `source`.
fn candidate_index(runner: &GameRunner, source: ObjectId) -> usize {
    let WaitingFor::ReplacementChoice { candidates, .. } = runner.state().waiting_for.clone()
    else {
        panic!("expected a replacement choice");
    };
    candidates
        .iter()
        .position(|candidate| candidate.source_id == source)
        .expect("the source is offered")
}

fn select_decision(runner: &mut GameRunner, object: ObjectId) {
    runner
        .act(GameAction::SelectCards {
            cards: vec![object],
        })
        .expect("the chooser selects which decision to make first");
}

fn finish(runner: &mut GameRunner) {
    for _ in 0..8 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes");
    }
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.pending_replacement.is_none());
    assert!(
        state.resolution_stack.is_empty(),
        "{:?}",
        state.resolution_stack
    );
    state
        .resolution_stack
        .validate_at_rest(&state.waiting_for)
        .expect("the population settles");
}

/// CR 101.4c + CR 616.1 + CR 702.89a: Wrath of God says "Destroy all
/// creatures. They can't be regenerated." P1's two creatures each wear Hyena
/// Umbra and Felidar Umbra, so P1 has two simultaneous choices of which armor
/// applies. P1 chooses which creature's choice to make first, and either may
/// be first. Each answer destroys exactly the chosen Aura; the other stays
/// attached.
#[test]
fn wrath_of_god_lets_one_player_order_their_umbra_choices() {
    for second_first in [false, true] {
        let case = format!("second_first={second_first}");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let first = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let first_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
        let first_felidar = umbra(&mut scenario, P1, "Felidar Umbra", FELIDAR_UMBRA);
        let second = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
        let second_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
        let second_felidar = umbra(&mut scenario, P1, "Felidar Umbra", FELIDAR_UMBRA);
        let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
        let mut runner = scenario.build();
        attach(&mut runner, first_hyena, first);
        attach(&mut runner, first_felidar, first);
        attach(&mut runner, second_hyena, second);
        attach(&mut runner, second_felidar, second);
        engine::game::layers::flush_layers(runner.state_mut());

        cast_until_decision(&mut runner, wrath);
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::ReplacementDecisionOrder {
                player: P1,
                objects: vec![first, second],
            },
            "{case}: P1 holds both choices and chooses which to make first"
        );
        round_trip(&mut runner);
        // The first creature loses Hyena Umbra and the second Felidar Umbra,
        // whichever is answered first.
        let order = if second_first {
            [(second, second_felidar), (first, first_hyena)]
        } else {
            [(first, first_hyena), (second, second_felidar)]
        };
        select_decision(&mut runner, order[0].0);
        assert_eq!(asked_choice(&runner), (P1, order[0].0), "{case}");
        choose_source(&mut runner, order[0].1);
        // One decision is left, so it is asked without a selection.
        assert_eq!(asked_choice(&runner), (P1, order[1].0), "{case}");
        round_trip(&mut runner);
        choose_source(&mut runner, order[1].1);
        finish(&mut runner);

        assert_eq!(zone(&runner, first), Zone::Battlefield, "{case}");
        assert_eq!(zone(&runner, second), Zone::Battlefield, "{case}");
        assert_eq!(zone(&runner, second_felidar), Zone::Graveyard, "{case}");
        assert_eq!(attached_to(&runner, second_hyena), Some(second), "{case}");
        assert_eq!(zone(&runner, first_hyena), Zone::Graveyard, "{case}");
        assert_eq!(attached_to(&runner, first_felidar), Some(first), "{case}");
        assert_eq!(zone(&runner, wrath), Zone::Graveyard, "{case}");
    }
}

/// Wrath of God over P0's two Umbra-armored creatures: C1 wears P1's Hyena
/// Umbra and P0's Spider Umbra, C2 wears P0's Hyena Umbra and Spider Umbra.
/// P0 controls Dauthi Voidwalker; Rest in Peace is on the battlefield. Returns
/// the runner at its first decision and (c1, p1_hyena, c2, c2_hyena).
fn active_player_umbra_board() -> (GameRunner, [ObjectId; 4]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
    scenario.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE);
    let c1 = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let p1_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let c1_spider = umbra(&mut scenario, P0, "Spider Umbra", SPIDER_UMBRA);
    let c2 = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let c2_hyena = umbra(&mut scenario, P0, "Hyena Umbra", HYENA_UMBRA);
    let c2_spider = umbra(&mut scenario, P0, "Spider Umbra", SPIDER_UMBRA);
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, p1_hyena, c1);
    attach(&mut runner, c1_spider, c1);
    attach(&mut runner, c2_hyena, c2);
    attach(&mut runner, c2_spider, c2);
    engine::game::layers::flush_layers(runner.state_mut());
    cast_until_decision(&mut runner, wrath);
    (runner, [c1, p1_hyena, c2, c2_hyena])
}

/// CR 101.4 + CR 616.1: P0, the active player, holds two armor
/// choices. Applying P1's Hyena Umbra to C1 destroys that Aura, and its move to
/// P1's graveyard asks P1 to choose between Dauthi Voidwalker ("If a card would
/// be put into an opponent's graveyard from anywhere, instead exile it with a
/// void counter on it") and Rest in Peace. The active player makes every
/// choice required of them first (CR 101.4), so P0's remaining choice for C2
/// still comes before P1's.
#[test]
fn active_player_finishes_their_choices_before_one_their_answer_exposes() {
    let (mut runner, [c1, p1_hyena, c2, c2_hyena]) = active_player_umbra_board();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![c1, c2],
        }
    );
    select_decision(&mut runner, c1);
    assert_eq!(asked_choice(&runner), (P0, c1));
    choose_source(&mut runner, p1_hyena);
    round_trip(&mut runner);
    assert_eq!(
        asked_choice(&runner),
        (P0, c2),
        "P0 still has a choice, so P1's newly exposed choice waits"
    );
    choose_source(&mut runner, c2_hyena);
    assert_eq!(asked_choice(&runner), (P1, p1_hyena));
    let WaitingFor::ReplacementChoice { candidates, .. } = runner.state().waiting_for.clone()
    else {
        unreachable!()
    };
    assert_eq!(candidates.len(), 2, "Dauthi Voidwalker vs Rest in Peace");
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P1 answers");
    finish(&mut runner);
    assert_eq!(zone(&runner, c1), Zone::Battlefield);
    assert_eq!(zone(&runner, c2), Zone::Battlefield);
    assert_eq!(zone(&runner, p1_hyena), Zone::Exile);
    assert_eq!(zone(&runner, c2_hyena), Zone::Exile);
}

/// Day of Judgment over P1's two Umbra-armored creatures: C1 wears P1's Hyena
/// Umbra and Spider Umbra, C2 wears P0's Hyena Umbra and P1's Spider Umbra.
/// P1 controls Dauthi Voidwalker; Rest in Peace is on the battlefield.
///
/// CR 101.4d + CR 616.1: P1 holds both armor choices and makes C2's first.
/// Applying P0's Hyena Umbra to C2 destroys that Aura, and its move to P0's
/// graveyard asks P0, an earlier seat, to choose between Dauthi Voidwalker and
/// Rest in Peace. APNAP order restarts: P0 is asked before P1's remaining
/// choice for C1, although C1 is earlier in the population. The game is saved
/// and reopened at P0's choice.
#[test]
fn an_answer_that_exposes_an_earlier_seats_choice_restarts_apnap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P1, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
    scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    let c1 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let c1_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let c1_spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let c2 = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let p0_hyena = umbra(&mut scenario, P0, "Hyena Umbra", HYENA_UMBRA);
    let c2_spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let judgment = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);
    let mut runner = scenario.build();
    attach(&mut runner, c1_hyena, c1);
    attach(&mut runner, c1_spider, c1);
    attach(&mut runner, p0_hyena, c2);
    attach(&mut runner, c2_spider, c2);
    engine::game::layers::flush_layers(runner.state_mut());
    cast_until_decision(&mut runner, judgment);

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P1,
            objects: vec![c1, c2],
        }
    );
    select_decision(&mut runner, c2);
    assert_eq!(asked_choice(&runner), (P1, c2));
    choose_source(&mut runner, p0_hyena);
    assert_eq!(
        asked_choice(&runner),
        (P0, p0_hyena),
        "P0's newly exposed choice comes before P1's remaining, earlier-listed one"
    );
    round_trip(&mut runner);
    assert_eq!(asked_choice(&runner), (P0, p0_hyena));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 answers");
    assert_eq!(asked_choice(&runner), (P1, c1));
    choose_source(&mut runner, c1_hyena);
    finish(&mut runner);
    assert_eq!(zone(&runner, c1), Zone::Battlefield);
    assert_eq!(zone(&runner, c2), Zone::Battlefield);
    assert_eq!(zone(&runner, p0_hyena), Zone::Exile);
    assert_eq!(
        zone(&runner, c1_hyena),
        Zone::Exile,
        "P1's own Aura is exiled by Rest in Peace alone"
    );
    assert_eq!(attached_to(&runner, c1_spider), Some(c1));
    assert_eq!(attached_to(&runner, c2_spider), Some(c2));
}

/// CR 903.9b + CR 101.4 + CR 616.1: Day of Judgment says "Destroy all
/// creatures." Each player's commander is a Progenitus ("If Progenitus would be
/// put into a graveyard from anywhere, reveal Progenitus and shuffle it into
/// its owner's library instead"), and each player controls the other's. The
/// redirect exposes CR 903.9b ("its owner may put it into the command zone
/// instead"), so both owners choose: P0, the active player, first, although
/// P1's commander is earlier on the battlefield. Either answer is that member's
/// approval, so the batch goes on to P1 and both commanders land where their
/// owners chose, once each. The game is saved and reopened at the first choice.
#[test]
fn day_of_judgment_asks_exchanged_progenitus_commanders_in_apnap_order() {
    for p0_takes_command in [true, false] {
        let case = format!("p0_takes_command={p0_takes_command}");
        let mut scenario =
            GameScenario::new_with_format(engine::types::format::FormatConfig::commander(), 2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        // CR 613.1b: each commander is under the other player's control, set
        // as its Layer 2 base controller. Nearest printed source: Aminatou,
        // the Fateshifter's "Each player gains control of all nonland
        // permanents other than Aminatou controlled by the next player in the
        // chosen direction", which does not target.
        let progenitus = |scenario: &mut GameScenario, owner: PlayerId, controller: PlayerId| {
            scenario
                .add_creature_from_oracle(owner, "Progenitus", 10, 10, PROGENITUS)
                .as_legendary()
                .with_subtypes(vec!["Hydra", "Avatar"])
                .commander()
                .controlled_by(controller)
                .id()
        };
        let p1_commander = progenitus(&mut scenario, P1, P0);
        let p0_commander = progenitus(&mut scenario, P0, P1);
        let judgment = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);
        let mut runner = scenario.build();

        cast_until_decision(&mut runner, judgment);
        for (commander, owner, controller) in [(p1_commander, P1, P0), (p0_commander, P0, P1)] {
            let object = &runner.state().objects[&commander];
            assert_eq!(
                (object.owner, object.controller, object.zone),
                (owner, controller, Zone::Battlefield),
                "{case}: control is still exchanged at the first choice"
            );
        }
        round_trip(&mut runner);
        let mut asked = Vec::new();
        for _ in 0..4 {
            let WaitingFor::ReplacementChoice {
                player, candidates, ..
            } = runner.state().waiting_for.clone()
            else {
                break;
            };
            asked.push(asked_choice(&runner));
            let take_command = if player == P0 {
                p0_takes_command
            } else {
                !p0_takes_command
            };
            let index = candidates
                .iter()
                .position(|candidate| {
                    (candidate.description == "Move to command zone") == take_command
                })
                .expect("both CR 903.9b branches are offered");
            runner
                .act(GameAction::ChooseReplacement { index })
                .expect("the owner answers");
        }
        assert_eq!(
            asked,
            vec![(P0, p0_commander), (P1, p1_commander)],
            "{case}: each owner chooses for their own commander, APNAP"
        );
        finish(&mut runner);
        let (command, library) = if p0_takes_command {
            (p0_commander, p1_commander)
        } else {
            (p1_commander, p0_commander)
        };
        assert_eq!(zone(&runner, command), Zone::Command, "{case}");
        assert_eq!(zone(&runner, library), Zone::Library, "{case}");
    }
}

const CONTROL_MAGIC: &str = "Enchant creature\nYou control enchanted creature.";

/// P0 (active) controls Grizzly Bears C wearing P0's Hyena Umbra and Spider
/// Umbra. Returns (c, c_hyena).
fn active_two_umbra_creature(scenario: &mut GameScenario) -> (ObjectId, ObjectId, ObjectId) {
    let c = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let hyena = umbra(scenario, P0, "Hyena Umbra", HYENA_UMBRA);
    let spider = umbra(scenario, P0, "Spider Umbra", SPIDER_UMBRA);
    (c, hyena, spider)
}

/// CR 104.3a + CR 800.4a + CR 616.1: Wrath of God in a three-player game. P2
/// controls P0's Runeclaw Bear through Control Magic ("You control enchanted
/// creature"); P1 controls Dauthi Voidwalker and Rest in Peace is on the
/// battlefield, so the Bear's move to P0's graveyard is P2's choice, held while
/// P0 is asked about their own creature's Umbra armor. P2 concedes: Control
/// Magic leaves the game with P2, the Bear's control returns to P0, and its
/// decision is asked of P0. Nothing is lost and the batch finishes.
#[test]
fn a_held_decisions_chooser_concedes_and_its_owner_decides() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P1, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
    scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    let (c, c_hyena, c_spider) = active_two_umbra_creature(&mut scenario);
    let bear = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let magic = umbra(&mut scenario, p2, "Control Magic", CONTROL_MAGIC);
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, c_hyena, c);
    attach(&mut runner, c_spider, c);
    attach(&mut runner, magic, bear);
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&bear].controller, p2);

    cast_until_decision(&mut runner, wrath);
    assert_eq!(
        asked_choice(&runner),
        (P0, c),
        "P0 is asked first (CR 101.4)"
    );
    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concedes while P0's choice is open");
    assert!(runner.state().players[2].is_eliminated);
    assert_eq!(runner.state().objects[&bear].controller, P0);
    // The Bear's decision is consulted again and is now P0's too, so P0 holds
    // two simultaneous decisions and orders them (CR 101.4c).
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![c, bear],
        }
    );
    round_trip(&mut runner);
    select_decision(&mut runner, c);
    assert_eq!(asked_choice(&runner), (P0, c));
    choose_source(&mut runner, c_hyena);
    // The destroyed Hyena Umbra is P0's card and P1 controls Dauthi
    // Voidwalker, so its move is P0's choice too: P0 holds two decisions.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![bear, c_hyena],
        },
        "the Bear's decision is now P0's, beside the Aura's"
    );
    select_decision(&mut runner, bear);
    assert_eq!(asked_choice(&runner), (P0, bear));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 answers for the Bear");
    assert_eq!(asked_choice(&runner), (P0, c_hyena));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 answers for the Aura");
    finish(&mut runner);
    assert_eq!(zone(&runner, bear), Zone::Exile);
    assert_eq!(zone(&runner, c), Zone::Battlefield);
    assert_eq!(zone(&runner, c_hyena), Zone::Exile);
    assert_eq!(attached_to(&runner, c_spider), Some(c));
}

/// CR 104.3a + CR 800.4a + CR 101.4c: Day of Judgment in a three-player
/// Commander game. P0's commander is Progenitus, whose redirect exposes P0's
/// CR 903.9b choice. P2 controls two of P0's creatures through two Control
/// Magics, each wearing P0's Hyena Umbra and Spider Umbra, so each one's armor
/// choice is P2's, both held while P0 is asked about the commander. P2
/// concedes during that question. Both held decisions outlive P2 (the
/// creatures and their Auras are P0's cards) and are consulted again for P0,
/// who now holds three simultaneous decisions and orders them. No selection is
/// ever offered to P2.
#[test]
fn a_departed_chooser_holding_two_decisions_hands_both_to_their_owner() {
    let p2 = PlayerId(2);
    let mut scenario =
        GameScenario::new_with_format(engine::types::format::FormatConfig::commander(), 3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let commander = scenario
        .add_creature_from_oracle(P0, "Progenitus", 10, 10, PROGENITUS)
        .as_legendary()
        .with_subtypes(vec!["Hydra", "Avatar"])
        .commander()
        .id();
    let mut attachments = Vec::new();
    let mut controlled = Vec::new();
    for name in ["Grizzly Bears", "Runeclaw Bear"] {
        let creature = scenario.add_creature(P0, name, 2, 2).id();
        let hyena = umbra(&mut scenario, P0, "Hyena Umbra", HYENA_UMBRA);
        let spider = umbra(&mut scenario, P0, "Spider Umbra", SPIDER_UMBRA);
        let magic = umbra(&mut scenario, p2, "Control Magic", CONTROL_MAGIC);
        attachments.extend([(hyena, creature), (spider, creature), (magic, creature)]);
        controlled.push((creature, hyena, spider));
    }
    let judgment = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);
    let mut runner = scenario.build();
    for (aura, host) in attachments {
        attach(&mut runner, aura, host);
    }
    engine::game::layers::flush_layers(runner.state_mut());
    let [(first, first_hyena, first_spider), (second, second_hyena, second_spider)] =
        controlled[..]
    else {
        unreachable!("two controlled creatures");
    };
    assert_eq!(runner.state().objects[&first].controller, p2);
    assert_eq!(runner.state().objects[&second].controller, p2);

    cast_until_decision(&mut runner, judgment);
    assert_eq!(
        asked_choice(&runner),
        (P0, commander),
        "P0 is asked first (CR 101.4)"
    );
    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concedes while P0's choice is open");
    assert!(runner.state().players[2].is_eliminated);
    assert_eq!(runner.state().objects[&first].controller, P0);
    assert_eq!(runner.state().objects[&second].controller, P0);
    // CR 800.4a: P2 left, so both held decisions are consulted again and are
    // now P0's beside the commander's; P0 chooses which to make first
    // (CR 101.4c).
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![commander, first, second],
        }
    );
    round_trip(&mut runner);
    select_decision(&mut runner, commander);
    assert_eq!(asked_choice(&runner), (P0, commander));
    let WaitingFor::ReplacementChoice { candidates, .. } = runner.state().waiting_for.clone()
    else {
        unreachable!("asked above");
    };
    let command = candidates
        .iter()
        .position(|candidate| candidate.description == "Move to command zone")
        .expect("CR 903.9b offers the command zone");
    runner
        .act(GameAction::ChooseReplacement { index: command })
        .expect("P0 answers for the commander");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![first, second],
        }
    );
    round_trip(&mut runner);
    select_decision(&mut runner, second);
    assert_eq!(asked_choice(&runner), (P0, second));
    choose_source(&mut runner, second_hyena);
    assert_eq!(asked_choice(&runner), (P0, first));
    choose_source(&mut runner, first_spider);
    finish(&mut runner);
    assert_eq!(zone(&runner, commander), Zone::Command);
    assert_eq!(zone(&runner, first), Zone::Battlefield);
    assert_eq!(zone(&runner, second), Zone::Battlefield);
    assert_eq!(zone(&runner, second_hyena), Zone::Graveyard);
    assert_eq!(zone(&runner, first_spider), Zone::Graveyard);
    assert_eq!(attached_to(&runner, first_hyena), Some(first));
    assert_eq!(attached_to(&runner, second_spider), Some(second));
}

/// CR 101.4c + CR 104.3a + CR 800.4a: Wrath of God in a three-player game.
/// P1 holds two Umbra armor choices and is choosing which to make first when
/// P1 concedes; both creatures leave the game with P1. P2's creature with no
/// choice is destroyed, and the batch finishes.
#[test]
fn the_selecting_player_concedes_and_the_batch_finishes() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let first_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let first_spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let second = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let second_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let second_spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let bystander = scenario.add_creature(p2, "Elvish Mystic", 1, 1).id();
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, first_hyena, first);
    attach(&mut runner, first_spider, first);
    attach(&mut runner, second_hyena, second);
    attach(&mut runner, second_spider, second);
    engine::game::layers::flush_layers(runner.state_mut());

    cast_until_decision(&mut runner, wrath);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P1,
            objects: vec![first, second],
        }
    );
    round_trip(&mut runner);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at the selection");
    assert!(runner.state().players[1].is_eliminated);
    finish(&mut runner);
    assert_eq!(zone(&runner, bystander), Zone::Graveyard);
    assert_eq!(zone(&runner, wrath), Zone::Graveyard);
}

/// CR 104.3a + CR 800.4a + CR 702.89a: Wrath of God in a three-player game.
/// P1's Runeclaw Bear wears P0's Hyena Umbra, so the armor destroys that Aura
/// instead, and the Aura's move to P0's graveyard asks P0 to choose between
/// P2's Dauthi Voidwalker and Rest in Peace: an admitted Aura member. P0 also
/// holds an armor choice for their own creature and selects it first. P1
/// concedes while that is asked; the Bear leaves the game, but the Aura is
/// P0's and its own decision is still asked, after which the batch finishes.
#[test]
fn a_live_child_survives_its_hosts_owner_conceding() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(p2, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
    scenario.add_enchantment_from_oracle(p2, "Rest in Peace", REST_IN_PEACE);
    let (c, c_hyena, c_spider) = active_two_umbra_creature(&mut scenario);
    let host = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let p0_hyena = umbra(&mut scenario, P0, "Hyena Umbra", HYENA_UMBRA);
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, c_hyena, c);
    attach(&mut runner, c_spider, c);
    attach(&mut runner, p0_hyena, host);
    engine::game::layers::flush_layers(runner.state_mut());

    cast_until_decision(&mut runner, wrath);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![c, p0_hyena],
        },
        "P0 holds C's armor choice and the Aura's Dauthi/Rest in Peace choice"
    );
    select_decision(&mut runner, c);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while P0's choice is open");
    assert!(runner.state().players[1].is_eliminated);
    round_trip(&mut runner);
    choose_source(&mut runner, c_spider);
    // The destroyed Spider Umbra is P0's card and P2 controls Dauthi
    // Voidwalker, so its move is P0's choice as well.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![p0_hyena, c_spider],
        },
        "the departed host's Aura decision survives beside the new one"
    );
    select_decision(&mut runner, p0_hyena);
    assert_eq!(asked_choice(&runner), (P0, p0_hyena));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 answers for the departed host's Aura");
    assert_eq!(asked_choice(&runner), (P0, c_spider));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 answers for the Spider Umbra");
    finish(&mut runner);
    assert_eq!(zone(&runner, p0_hyena), Zone::Exile);
    assert_eq!(zone(&runner, c_spider), Zone::Exile);
    assert_eq!(zone(&runner, c), Zone::Battlefield);
    assert_eq!(attached_to(&runner, c_hyena), Some(c));
}

/// CR 104.3a + CR 800.4a + CR 702.89a: Wrath of God in a three-player game.
/// P1's Grizzly Bears wears P2's Hyena Umbra, so the armor destroys that Aura
/// instead, and the Aura's move to P2's graveyard is P2's choice between P0's
/// Dauthi Voidwalker and Rest in Peace. P2 concedes before answering. The Aura
/// leaves the game with its owner and the Bears stays: the armor already
/// replaced its destruction. That holds whether P2's choice was the one asked,
/// or was held behind P1's own choice for a second creature.
#[test]
fn an_umbras_owner_concedes_before_choosing_and_the_armored_creature_stays() {
    let p2 = PlayerId(2);
    for held in [false, true] {
        let case = format!("held={held}");
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(P0, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
        scenario.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE);
        let other = held.then(|| scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id());
        let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let p2_hyena = umbra(&mut scenario, p2, "Hyena Umbra", HYENA_UMBRA);
        let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
        let mut runner = scenario.build();
        attach(&mut runner, p2_hyena, host);
        engine::game::layers::flush_layers(runner.state_mut());

        cast_until_decision(&mut runner, wrath);
        match other {
            // P1's choice for the Runeclaw Bear (Dauthi Voidwalker vs Rest in
            // Peace) comes first (CR 101.4); P2's is held.
            Some(other) => assert_eq!(asked_choice(&runner), (P1, other), "{case}"),
            None => assert_eq!(asked_choice(&runner), (p2, p2_hyena), "{case}"),
        }
        runner
            .act(GameAction::Concede { player_id: p2 })
            .expect("P2 concedes before choosing");
        assert!(runner.state().players[2].is_eliminated, "{case}");
        if let Some(other) = other {
            round_trip(&mut runner);
            assert_eq!(asked_choice(&runner), (P1, other), "{case}");
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .expect("P1 answers");
            assert_eq!(zone(&runner, other), Zone::Exile, "{case}");
        }
        finish(&mut runner);
        assert_eq!(
            zone(&runner, host),
            Zone::Battlefield,
            "{case}: the armor replaced the destruction"
        );
        assert!(
            !runner.state().battlefield.contains(&p2_hyena),
            "{case}: the Aura left with its owner"
        );
    }
}

/// A three-player board where P2 controls Rest in Peace and P1 controls
/// Grizzly Bears, to wear P1's Hyena Umbra and Spider Umbra, and a Runeclaw
/// Bear. Returns (scenario, [host, hyena, spider, bear]).
fn armored_host_beside_a_bear() -> (GameScenario, [ObjectId; 4]) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(PlayerId(2), "Rest in Peace", REST_IN_PEACE);
    let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let bear = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    (scenario, [host, hyena, spider, bear])
}

/// Give P0 Wrath of God, build, and attach both Umbras to `host`.
fn build_armored_host(
    mut scenario: GameScenario,
    host: ObjectId,
    hyena: ObjectId,
    spider: ObjectId,
) -> (GameRunner, ObjectId) {
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, hyena, host);
    attach(&mut runner, spider, host);
    engine::game::layers::flush_layers(runner.state_mut());
    (runner, wrath)
}

/// CR 616.1 + CR 800.4a + CR 702.89a: Wrath of God in a three-player game
/// where P0 controls Dauthi Voidwalker.
/// P1 chooses Hyena Umbra's armor for the Grizzly Bears, so "destroy this
/// Aura" is under way and its move to P1's graveyard is P1's choice between
/// P0's Dauthi Voidwalker and P2's Rest in Peace, held beside the same choice
/// for P1's Runeclaw Bear. P2 concedes and Rest in Peace leaves the game, so
/// neither choice remains. The armor was already applied: P1 is not asked
/// again which Umbra applies, Hyena Umbra is exiled with a void counter,
/// Spider Umbra stays on the Bears, and the Runeclaw Bear is exiled with a
/// void counter. The concession comes either while P1 is choosing which
/// decision to make first, or while the Runeclaw Bear's decision is asked.
#[test]
fn a_departure_settles_a_held_umbra_destruction_without_asking_the_armor_again() {
    for bear_asked in [false, true] {
        let case = format!("bear_asked={bear_asked}");
        let (mut scenario, [host, hyena, spider, bear]) = armored_host_beside_a_bear();
        scenario.add_creature_from_oracle(P0, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
        let (mut runner, wrath) = build_armored_host(scenario, host, hyena, spider);
        cast_until_decision(&mut runner, wrath);
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::ReplacementDecisionOrder {
                player: P1,
                objects: vec![host, bear],
            },
            "{case}"
        );
        select_decision(&mut runner, host);
        assert_eq!(asked_choice(&runner), (P1, host), "{case}");
        choose_source(&mut runner, hyena);
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::ReplacementDecisionOrder {
                player: P1,
                objects: vec![bear, hyena],
            },
            "{case}: the Aura's destruction is held beside the Bear's"
        );
        if bear_asked {
            select_decision(&mut runner, bear);
            assert_eq!(asked_choice(&runner), (P1, bear), "{case}");
        }
        round_trip(&mut runner);
        runner
            .act(GameAction::Concede {
                player_id: PlayerId(2),
            })
            .expect("P2 concedes");
        assert!(runner.state().players[2].is_eliminated, "{case}");
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "{case}: no choice remains, got {:?}",
            runner.state().waiting_for
        );
        finish(&mut runner);
        assert_eq!(zone(&runner, host), Zone::Battlefield, "{case}");
        assert_eq!(attached_to(&runner, spider), Some(host), "{case}");
        assert_eq!(zone(&runner, hyena), Zone::Exile, "{case}");
        assert_eq!(void_counters(&runner, hyena), 1, "{case}");
        assert_eq!(zone(&runner, bear), Zone::Exile, "{case}");
        assert_eq!(void_counters(&runner, bear), 1, "{case}");
        assert_eq!(zone(&runner, wrath), Zone::Graveyard, "{case}");
    }
}

const LEYLINE_OF_THE_VOID: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.";

/// CR 616.1 + CR 800.4a + CR 702.89a: the same board with P0 also controlling
/// Leyline of the Void ("If a card would be put into an opponent's graveyard
/// from anywhere, exile it instead"). When P2 concedes and Rest in Peace
/// leaves, each held choice still has two replacements, so P1 is asked both
/// again with the two that remain, in the order P1 chooses. The armor is not
/// asked again and Spider Umbra stays on the Bears.
#[test]
fn a_departure_leaves_a_held_umbra_destruction_a_smaller_choice() {
    for bear_asked in [false, true] {
        let case = format!("bear_asked={bear_asked}");
        let (mut scenario, [host, hyena, spider, bear]) = armored_host_beside_a_bear();
        let dauthi = scenario
            .add_creature_from_oracle(P0, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER)
            .id();
        let leyline = scenario
            .add_enchantment_from_oracle(P0, "Leyline of the Void", LEYLINE_OF_THE_VOID)
            .id();
        let (mut runner, wrath) = build_armored_host(scenario, host, hyena, spider);
        cast_until_decision(&mut runner, wrath);
        select_decision(&mut runner, host);
        choose_source(&mut runner, hyena);
        if bear_asked {
            select_decision(&mut runner, bear);
            assert_eq!(asked_choice(&runner), (P1, bear), "{case}");
        }
        runner
            .act(GameAction::Concede {
                player_id: PlayerId(2),
            })
            .expect("P2 concedes");
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::ReplacementDecisionOrder {
                player: P1,
                objects: vec![bear, hyena],
            },
            "{case}: both moves are still choices, and the armor is not"
        );
        round_trip(&mut runner);
        select_decision(&mut runner, hyena);
        assert_eq!(asked_choice(&runner), (P1, hyena), "{case}");
        let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
            unreachable!("asked_choice checked the prompt");
        };
        assert_eq!(candidates.len(), 2, "{case}: Rest in Peace is gone");
        choose_source(&mut runner, dauthi);
        assert_eq!(asked_choice(&runner), (P1, bear), "{case}");
        choose_source(&mut runner, leyline);
        finish(&mut runner);
        assert_eq!(zone(&runner, host), Zone::Battlefield, "{case}");
        assert_eq!(attached_to(&runner, spider), Some(host), "{case}");
        assert_eq!(zone(&runner, hyena), Zone::Exile, "{case}");
        assert_eq!(void_counters(&runner, hyena), 1, "{case}");
        assert_eq!(zone(&runner, bear), Zone::Exile, "{case}");
        assert_eq!(void_counters(&runner, bear), 0, "{case}");
    }
}

/// CR 616.1 + CR 702.89a: a held Umbra destruction that no longer stands when
/// its turn comes is settled on its own event, whether it is selected from
/// several or is the only one left. P1's two creatures each wear Hyena Umbra
/// and Spider Umbra; P1 chooses Hyena Umbra's armor for both, so both Auras'
/// moves (Dauthi Voidwalker vs Rest in Peace) are held and P1 is choosing
/// which to make first when Rest in Peace's replacement stops existing. P1 is
/// asked nothing more: each Hyena Umbra is exiled with a void counter and each
/// creature keeps its Spider Umbra.
///
/// Synthetic: Rest in Peace loses its replacement by direct state edit while
/// the order prompt is up (no game action is legal there except the selection
/// and a concession, and a concession is settled before the selection, see
/// `a_departure_settles_a_held_umbra_destruction_without_asking_the_armor_again`).
/// The printed shape this stands for is a held decision whose competing
/// replacement is gone by the time its turn comes.
#[test]
fn held_umbra_destructions_whose_choice_is_gone_are_settled_when_selected() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
    let peace = scenario
        .add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE)
        .id();
    let first = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let first_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let first_spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let second = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let second_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let second_spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, first_hyena, first);
    attach(&mut runner, first_spider, first);
    attach(&mut runner, second_hyena, second);
    attach(&mut runner, second_spider, second);
    engine::game::layers::flush_layers(runner.state_mut());

    cast_until_decision(&mut runner, wrath);
    select_decision(&mut runner, first);
    choose_source(&mut runner, first_hyena);
    select_decision(&mut runner, second);
    choose_source(&mut runner, second_hyena);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P1,
            objects: vec![first_hyena, second_hyena],
        }
    );
    let peace_object = runner
        .state_mut()
        .objects
        .get_mut(&peace)
        .expect("Rest in Peace is on the battlefield");
    peace_object.replacement_definitions.clear();
    Arc::make_mut(&mut peace_object.base_replacement_definitions).clear();

    select_decision(&mut runner, second_hyena);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "neither Aura's move is a choice any more, got {:?}",
        runner.state().waiting_for
    );
    // CR 608.2n: the selection settled the whole population, so Wrath of God
    // has finished resolving.
    assert!(runner.state().stack.is_empty());
    assert_eq!(zone(&runner, wrath), Zone::Graveyard);
    finish(&mut runner);
    for (host, hyena, spider) in [
        (first, first_hyena, first_spider),
        (second, second_hyena, second_spider),
    ] {
        assert_eq!(zone(&runner, host), Zone::Battlefield);
        assert_eq!(attached_to(&runner, spider), Some(host));
        assert_eq!(zone(&runner, hyena), Zone::Exile);
        assert_eq!(void_counters(&runner, hyena), 1);
    }
}

const AKROMAS_VENGEANCE: &str = "Destroy all artifacts, creatures, and enchantments.\nCycling {3} ({3}, Discard this card: Draw a card.)";

/// Answer every replacement choice with its first candidate, recording each
/// asked choice's chooser and subject; selections pick announcement order.
fn answer_all(runner: &mut GameRunner) -> Vec<(PlayerId, ObjectId)> {
    let mut asked = Vec::new();
    for _ in 0..256 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementDecisionOrder { objects, .. } => {
                select_decision(runner, objects[0]);
            }
            WaitingFor::ReplacementChoice { .. } => {
                asked.push(asked_choice(runner));
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("the chooser answers");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    asked
}

/// CR 616.1 + CR 702.89a: Akroma's Vengeance destroys P1's creature and the
/// Hyena Umbra on it at once. The armor destroys the Aura instead of the
/// creature, so the Aura's one move to P1's graveyard (Dauthi Voidwalker vs
/// Rest in Peace, P1's choice) is asked exactly once, whether the Aura is
/// consulted before or after its host: the host's decision decides the Aura,
/// which waits on it.
#[test]
fn akromas_vengeance_asks_once_about_an_umbra_in_either_order() {
    for aura_first in [true, false] {
        let case = format!("aura_first={aura_first}");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let dauthi = scenario
            .add_creature_from_oracle(P0, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER)
            .id();
        let peace = scenario
            .add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE)
            .id();
        let (hyena, host) = if aura_first {
            let hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
            (hyena, scenario.add_creature(P1, "Grizzly Bears", 2, 2).id())
        } else {
            let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
            (umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA), host)
        };
        let vengeance = zero_cost_spell(&mut scenario, "Akroma's Vengeance", AKROMAS_VENGEANCE);
        let mut runner = scenario.build();
        attach(&mut runner, hyena, host);
        engine::game::layers::flush_layers(runner.state_mut());

        cast_until_decision(&mut runner, vengeance);
        round_trip(&mut runner);
        let asked = answer_all(&mut runner);
        assert_eq!(
            asked,
            vec![(P1, hyena)],
            "{case}: one question about the Aura"
        );
        finish(&mut runner);
        assert_eq!(zone(&runner, host), Zone::Battlefield, "{case}");
        assert_eq!(zone(&runner, hyena), Zone::Exile, "{case}");
        assert_eq!(zone(&runner, dauthi), Zone::Exile, "{case}");
        assert_eq!(zone(&runner, peace), Zone::Exile, "{case}");
    }
}

/// A prompt shown while a population settles.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shown {
    Order(Vec<ObjectId>),
    Choice(ObjectId),
}

/// CR 101.4c + CR 616.1 + CR 702.89a: Akroma's Vengeance says "Destroy all
/// artifacts, creatures, and enchantments." P1's Grizzly Bears wears P1's
/// Hyena Umbra and Spider Umbra, and P0's Dauthi Voidwalker and Rest in Peace
/// both apply to each Aura's move to P1's graveyard. P1 has three simultaneous
/// choices (which armor applies, and each Aura's own move) and chooses the
/// order: every one of them can be made first, whichever order the battlefield
/// lists the permanents.
///
/// CR 400.6: a decided Aura move remains authoritative. The Aura's own
/// member retains its unanswered choice. Each Aura is asked exactly once.
#[test]
fn akromas_vengeance_lets_one_player_order_the_armor_and_both_auras_moves() {
    for auras_first in [true, false] {
        for first_pick in ["armor", "Hyena Umbra", "Spider Umbra"] {
            let case = format!("auras_first={auras_first}, first_pick={first_pick}");
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let dauthi = scenario
                .add_creature_from_oracle(P0, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER)
                .id();
            let peace = scenario
                .add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE)
                .id();
            let host_first = !auras_first;
            let early_host =
                host_first.then(|| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id());
            let hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
            let spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
            let host =
                early_host.unwrap_or_else(|| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id());
            let vengeance = zero_cost_spell(&mut scenario, "Akroma's Vengeance", AKROMAS_VENGEANCE);
            let mut runner = scenario.build();
            attach(&mut runner, hyena, host);
            attach(&mut runner, spider, host);
            engine::game::layers::flush_layers(runner.state_mut());

            // Which decision P1 makes first when offered several.
            let preference = match first_pick {
                "armor" => [host, hyena, spider],
                "Hyena Umbra" => [hyena, host, spider],
                _ => [spider, host, hyena],
            };
            cast_until_decision(&mut runner, vengeance);
            let mut shown = Vec::new();
            let mut armor_applied = false;
            for _ in 0..16 {
                match runner.state().waiting_for.clone() {
                    WaitingFor::ReplacementDecisionOrder { player, objects } => {
                        assert_eq!(player, P1, "{case}");
                        let pick = *preference
                            .iter()
                            .find(|object| objects.contains(object))
                            .expect("an offered decision");
                        shown.push(Shown::Order(objects));
                        round_trip(&mut runner);
                        assert_no_outer_destroy_approval(runner.state(), &case);
                        select_decision(&mut runner, pick);
                    }
                    WaitingFor::ReplacementChoice { .. } => {
                        let (player, subject) = asked_choice(&runner);
                        assert_eq!(player, P1, "{case}");
                        shown.push(Shown::Choice(subject));
                        round_trip(&mut runner);
                        assert_no_outer_destroy_approval(runner.state(), &case);
                        let source = if subject == host {
                            armor_applied = true;
                            hyena
                        } else if subject == hyena && armor_applied {
                            dauthi
                        } else {
                            peace
                        };
                        choose_source(&mut runner, source);
                    }
                    _ => break,
                }
            }

            // Announcement order: the battlefield's order of the members.
            let members = if auras_first {
                vec![hyena, spider, host]
            } else {
                vec![host, hyena, spider]
            };
            let without = |made: ObjectId| -> Vec<ObjectId> {
                members
                    .iter()
                    .copied()
                    .filter(|object| *object != made)
                    .collect()
            };
            // Coalescing armor destruction does not relocate an announced
            // Aura member: both Aura decisions keep their own slots.
            let after_armor = vec![hyena, spider];
            let expected = match first_pick {
                "armor" => vec![
                    Shown::Order(members.clone()),
                    Shown::Choice(host),
                    Shown::Order(after_armor),
                    Shown::Choice(hyena),
                    Shown::Choice(spider),
                ],
                "Hyena Umbra" => vec![
                    Shown::Order(members.clone()),
                    Shown::Choice(hyena),
                    Shown::Order(without(hyena)),
                    Shown::Choice(host),
                    Shown::Choice(spider),
                ],
                _ => vec![
                    Shown::Order(members.clone()),
                    Shown::Choice(spider),
                    Shown::Order(without(spider)),
                    Shown::Choice(host),
                    Shown::Choice(hyena),
                ],
            };
            assert_eq!(shown, expected, "{case}");
            finish(&mut runner);
            assert_eq!(zone(&runner, host), Zone::Battlefield, "{case}");
            assert_eq!(zone(&runner, hyena), Zone::Exile, "{case}");
            assert_eq!(
                void_counters(&runner, hyena),
                u32::from(first_pick != "Hyena Umbra"),
                "{case}: the chosen redirect stays authoritative"
            );
            assert_eq!(zone(&runner, spider), Zone::Exile, "{case}");
            assert_eq!(void_counters(&runner, spider), 0, "{case}");
            assert_eq!(zone(&runner, vengeance), Zone::Graveyard, "{case}");
        }
    }
}

fn void_counters(runner: &GameRunner, object: ObjectId) -> u32 {
    runner.state().objects[&object]
        .counters(Reader::Outside)
        .get(&CounterType::Generic("void".to_string()))
        .copied()
        .unwrap_or(0)
}

/// CR 101.4 + CR 616.1 + CR 702.89a: Akroma's Vengeance says "Destroy all
/// artifacts, creatures, and enchantments." P1's Grizzly Bears wears Hyena
/// Umbra and Spider Umbra, both controlled by P0, the active player. P1
/// controls Dauthi Voidwalker ("If a card would be put into an opponent's
/// graveyard from anywhere, instead exile it with a void counter on it") and
/// Rest in Peace is on the battlefield, so each Aura's own move to P0's
/// graveyard is P0's choice between them, while which armor applies is P1's.
///
/// All three choices are outstanding at once and P0 is the earlier seat, so P0
/// is asked about both Auras first, in the order P0 chooses (CR 101.4c),
/// whichever order the battlefield lists the members; P1's armor choice does
/// not delay them. Only then does P1 choose the armor.
///
/// CR 400.6: both Aura moves were decided before armor; retain those answers
/// without another choice or void counter.
#[test]
fn akromas_vengeance_asks_the_earlier_seats_auras_before_the_later_seats_armor() {
    for auras_first in [true, false] {
        let case = format!("auras_first={auras_first}");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let dauthi = scenario
            .add_creature_from_oracle(P1, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER)
            .id();
        let peace = scenario
            .add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE)
            .id();
        let host_first = !auras_first;
        let early_host = host_first.then(|| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id());
        let hyena = umbra(&mut scenario, P0, "Hyena Umbra", HYENA_UMBRA);
        let spider = umbra(&mut scenario, P0, "Spider Umbra", SPIDER_UMBRA);
        let host =
            early_host.unwrap_or_else(|| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id());
        let vengeance = zero_cost_spell(&mut scenario, "Akroma's Vengeance", AKROMAS_VENGEANCE);
        let mut runner = scenario.build();
        attach(&mut runner, hyena, host);
        attach(&mut runner, spider, host);
        engine::game::layers::flush_layers(runner.state_mut());

        cast_until_decision(&mut runner, vengeance);
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::ReplacementDecisionOrder {
                player: P0,
                objects: vec![hyena, spider],
            },
            "{case}: P0, the earlier seat, is asked about both Auras first"
        );
        round_trip(&mut runner);
        // P0 makes the later-listed choice first when the Auras are listed
        // first, and the earlier-listed one otherwise.
        let [first, second] = if auras_first {
            [spider, hyena]
        } else {
            [hyena, spider]
        };
        select_decision(&mut runner, first);
        assert_eq!(asked_choice(&runner), (P0, first), "{case}");
        choose_source(&mut runner, peace);
        assert_eq!(asked_choice(&runner), (P0, second), "{case}");
        choose_source(&mut runner, peace);
        assert_eq!(
            asked_choice(&runner),
            (P1, host),
            "{case}: P1's armor choice comes after both of P0's"
        );
        round_trip(&mut runner);
        choose_source(&mut runner, hyena);
        finish(&mut runner);

        assert_eq!(zone(&runner, host), Zone::Battlefield, "{case}");
        assert_eq!(zone(&runner, hyena), Zone::Exile, "{case}");
        assert_eq!(
            void_counters(&runner, hyena),
            0,
            "{case}: Hyena Umbra retains P0's Rest in Peace answer"
        );
        assert_eq!(zone(&runner, spider), Zone::Exile, "{case}");
        assert_eq!(
            void_counters(&runner, spider),
            0,
            "{case}: Spider Umbra moved as P0 first chose, through Rest in Peace"
        );
        assert_eq!(zone(&runner, dauthi), Zone::Exile, "{case}");
        assert_eq!(zone(&runner, peace), Zone::Exile, "{case}");
        assert_eq!(zone(&runner, vengeance), Zone::Graveyard, "{case}");
    }
}

const OPEN_THE_VAULTS: &str = "Return all artifact and enchantment cards from all graveyards to the battlefield under their owners' control. (Auras with nothing to enchant remain in graveyards.)";
const ROOT_MAZE: &str = "Artifacts and lands enter tapped.";
const ARCHELOS: &str = "As long as Archelos is tapped, other permanents enter tapped.\nAs long as Archelos is untapped, other permanents enter untapped.";

/// CR 101.4 + CR 616.1: Open the Vaults returns an Ornithopter to each player.
/// Root Maze ("Artifacts and lands enter tapped") and Archelos ("As long as
/// Archelos is untapped, other permanents enter untapped") both apply to each
/// entry, so each entrant's owner chooses. P0, the active player, is asked
/// first even when P1's card is earlier in the graveyards; the game is saved
/// and reopened at that first choice.
#[test]
fn open_the_vaults_asks_entry_choices_in_apnap_order() {
    for p1_card_first in [true, false] {
        let case = format!("p1_card_first={p1_card_first}");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_enchantment_from_oracle(P0, "Root Maze", ROOT_MAZE);
        scenario.add_creature_from_oracle(P1, "Archelos, Lagoon Mystic", 2, 4, ARCHELOS);
        let thopter = |scenario: &mut GameScenario, owner: PlayerId| {
            scenario
                .add_creature_to_graveyard(owner, "Ornithopter", 0, 2)
                .as_artifact_creature()
                .with_subtypes(vec!["Thopter"])
                .from_oracle_text("Flying")
                .id()
        };
        let (p0_thopter, p1_thopter) = if p1_card_first {
            let p1 = thopter(&mut scenario, P1);
            (thopter(&mut scenario, P0), p1)
        } else {
            let p0 = thopter(&mut scenario, P0);
            (p0, thopter(&mut scenario, P1))
        };
        let vaults = zero_cost_spell(&mut scenario, "Open the Vaults", OPEN_THE_VAULTS);
        let mut runner = scenario.build();

        cast_until_decision(&mut runner, vaults);
        assert_eq!(asked_choice(&runner), (P0, p0_thopter), "{case}");
        round_trip(&mut runner);
        let asked = answer_all(&mut runner);
        assert_eq!(asked, vec![(P0, p0_thopter), (P1, p1_thopter)], "{case}");
        finish(&mut runner);
        assert_eq!(zone(&runner, p0_thopter), Zone::Battlefield, "{case}");
        assert_eq!(zone(&runner, p1_thopter), Zone::Battlefield, "{case}");
    }
}

const PITHING_NEEDLE: &str = "As this artifact enters, choose a card name.\nActivated abilities of sources with the chosen name can't be activated unless they're mana abilities.";
const PHYREXIAN_PROCESSOR: &str = "As this artifact enters, pay any amount of life.\n{4}, {T}: Create an X/X black Phyrexian Minion creature token, where X is the life paid as this artifact entered.";

/// CR 614.12a + CR 101.4 + CR 616.1: Open the Vaults returns P1's Pithing
/// Needle ("As this artifact enters, choose a card name") and P0's Phyrexian
/// Processor ("As this artifact enters, pay any amount of life"). Both
/// as-enters choices are made before the artifacts enter, P0's first although
/// the Needle is earlier in the graveyards. Each held prompt is restored as the
/// replacement raised it, through a save and reopen at each.
#[test]
fn open_the_vaults_asks_as_enters_choices_in_apnap_order() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let needle = scenario
        .add_creature_to_graveyard(P1, "Pithing Needle", 0, 0)
        .as_artifact()
        .from_oracle_text(PITHING_NEEDLE)
        .id();
    let processor = scenario
        .add_creature_to_graveyard(P0, "Phyrexian Processor", 0, 0)
        .as_artifact()
        .from_oracle_text(PHYREXIAN_PROCESSOR)
        .id();
    let vaults = zero_cost_spell(&mut scenario, "Open the Vaults", OPEN_THE_VAULTS);
    let mut runner = scenario.build();
    // Infrastructure exception: the card-name universe a name is chosen from.
    runner.state_mut().all_card_names = std::sync::Arc::from(["Llanowar Elves".to_string()]);
    let life_before = runner.life(P0);

    cast_until_decision(&mut runner, vaults);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayAmountChoice { player: P0, .. }
        ),
        "P0's life payment comes first: {:?}",
        runner.state().waiting_for
    );
    round_trip(&mut runner);
    runner
        .act(GameAction::SubmitPayAmount { amount: 3 })
        .expect("P0 pays 3 life");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice { player: P1, .. }
        ),
        "then P1 names a card: {:?}",
        runner.state().waiting_for
    );
    round_trip(&mut runner);
    // The card-name universe is runtime data that a reopen rehydrates.
    runner.state_mut().all_card_names = std::sync::Arc::from(["Llanowar Elves".to_string()]);
    let named = "Llanowar Elves".to_string();
    runner
        .act(GameAction::ChooseOption {
            choice: named.clone(),
        })
        .expect("P1 names a card");
    finish(&mut runner);
    assert_eq!(zone(&runner, processor), Zone::Battlefield);
    assert_eq!(zone(&runner, needle), Zone::Battlefield);
    assert_eq!(runner.life(P0), life_before - 3);
    assert!(runner.state().objects[&needle]
        .chosen_attributes
        .iter()
        .any(|attribute| matches!(attribute, ChosenAttribute::CardName(name) if *name == named)));
}

const COLDSTEEL_HEART: &str = "This artifact enters tapped.\nAs this artifact enters, choose a color.\n{T}: Add one mana of the chosen color.";
const HERALDIC_BANNER: &str = "As this artifact enters, choose a color.\nCreatures you control of the chosen color get +1/+0.\n{T}: Add one mana of the chosen color.";

/// CR 614.12a + CR 616.1 + CR 101.4: Open the Vaults returns one artifact with
/// an as-enters color choice to each player while Root Maze ("Artifacts and
/// lands enter tapped") also applies to each entry. Coldsteel Heart adds its
/// own "This artifact enters tapped". Whichever of an entry's replacements the
/// pipeline reaches first and whichever card is earlier in the graveyards,
/// each held color choice is asked exactly once, P0's first, and both
/// artifacts enter tapped with the chosen color.
#[test]
fn open_the_vaults_asks_each_held_color_choice_once() {
    for (name, oracle) in [
        ("Coldsteel Heart", COLDSTEEL_HEART),
        ("Heraldic Banner", HERALDIC_BANNER),
    ] {
        for (maze_owner, p1_card_first) in [(P0, true), (P0, false), (P1, true), (P1, false)] {
            let case = format!(
                "{name}, Root Maze controlled by {maze_owner:?}, p1_card_first={p1_card_first}"
            );
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.add_enchantment_from_oracle(maze_owner, "Root Maze", ROOT_MAZE);
            let mut artifact = |owner: PlayerId| {
                scenario
                    .add_artifact_to_graveyard(owner, name)
                    .from_oracle_text(oracle)
                    .id()
            };
            let (p0_artifact, p1_artifact) = if p1_card_first {
                let p1 = artifact(P1);
                (artifact(P0), p1)
            } else {
                let p0 = artifact(P0);
                (p0, artifact(P1))
            };
            let vaults = zero_cost_spell(&mut scenario, "Open the Vaults", OPEN_THE_VAULTS);
            let mut runner = scenario.build();

            cast_until_decision(&mut runner, vaults);
            let mut asked = Vec::new();
            for color in ["Red", "Green"] {
                let WaitingFor::NamedChoice { player, .. } = runner.state().waiting_for else {
                    panic!(
                        "{case}: expected a color choice, got {:?}",
                        runner.state().waiting_for
                    );
                };
                let subject = runner
                    .state()
                    .pending_replacement
                    .as_ref()
                    .and_then(|pending| pending.proposed.affected_object_id())
                    .expect("the color choice is about an entering artifact");
                asked.push((player, subject));
                round_trip(&mut runner);
                runner
                    .act(GameAction::ChooseOption {
                        choice: color.to_string(),
                    })
                    .expect("the entrant's controller chooses a color");
            }
            assert_eq!(asked, vec![(P0, p0_artifact), (P1, p1_artifact)], "{case}");
            finish(&mut runner);
            for (artifact, color) in [(p0_artifact, "Red"), (p1_artifact, "Green")] {
                let object = &runner.state().objects[&artifact];
                assert_eq!(object.zone, Zone::Battlefield, "{case}");
                assert!(object.tapped, "{case}: Root Maze taps the entrant");
                assert!(
                    object.chosen_attributes.iter().any(|attribute| matches!(
                        attribute,
                        ChosenAttribute::Color(chosen) if format!("{chosen:?}") == color
                    )),
                    "{case}: {:?}",
                    object.chosen_attributes
                );
            }
        }
    }
}

/// CR 101.4c + CR 614.12a: Open the Vaults returns P0's two Heraldic Banners
/// ("As this artifact enters, choose a color") while Root Maze also applies to
/// each entry. P0 holds both color choices and chooses which to make first;
/// the selected Banner's choice is the one asked, in either order.
#[test]
fn one_player_orders_their_held_color_choices() {
    for second_first in [false, true] {
        let case = format!("second_first={second_first}");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_enchantment_from_oracle(P1, "Root Maze", ROOT_MAZE);
        let mut banner = || {
            scenario
                .add_artifact_to_graveyard(P0, "Heraldic Banner")
                .from_oracle_text(HERALDIC_BANNER)
                .id()
        };
        let banners = [banner(), banner()];
        let vaults = zero_cost_spell(&mut scenario, "Open the Vaults", OPEN_THE_VAULTS);
        let mut runner = scenario.build();

        cast_until_decision(&mut runner, vaults);
        let WaitingFor::ReplacementDecisionOrder {
            player,
            mut objects,
        } = runner.state().waiting_for.clone()
        else {
            panic!(
                "{case}: expected the order prompt, got {:?}",
                runner.state().waiting_for
            );
        };
        objects.sort();
        assert_eq!((player, objects), (P0, banners.to_vec()), "{case}");
        let order = if second_first {
            [banners[1], banners[0]]
        } else {
            banners
        };
        select_decision(&mut runner, order[0]);
        for (banner, color) in order.into_iter().zip(["Red", "Green"]) {
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::NamedChoice { player: P0, .. }
                ),
                "{case}: {:?}",
                runner.state().waiting_for
            );
            let subject = runner
                .state()
                .pending_replacement
                .as_ref()
                .and_then(|pending| pending.proposed.affected_object_id());
            assert_eq!(subject, Some(banner), "{case}");
            runner
                .act(GameAction::ChooseOption {
                    choice: color.to_string(),
                })
                .expect("P0 chooses a color");
        }
        finish(&mut runner);
        for (banner, color) in order.into_iter().zip(["Red", "Green"]) {
            let object = &runner.state().objects[&banner];
            assert_eq!(object.zone, Zone::Battlefield, "{case}");
            assert!(object.tapped, "{case}: Root Maze taps the entrant");
            assert!(
                object.chosen_attributes.iter().any(|attribute| matches!(
                    attribute,
                    ChosenAttribute::Color(chosen) if format!("{chosen:?}") == color
                )),
                "{case}: {:?}",
                object.chosen_attributes
            );
        }
    }
}

const PENDANT_OF_PROSPERITY: &str = "This artifact enters under the control of an opponent of your choice.\n{2}, {T}: Draw a card, then you may put a land card from your hand onto the battlefield. This artifact's owner draws a card, then that player may put a land card from their hand onto the battlefield.";

/// CR 614.12a + CR 101.4 + CR 616.1: in a three-player game Open the Vaults
/// returns a Pendant of Prosperity ("This artifact enters under the control of
/// an opponent of your choice") to P0 and to P1. Each owner chooses the
/// opponent before the artifacts enter: P0, the active player, first, whichever
/// Pendant is earlier in the graveyards. The game is saved and reopened at each
/// choice.
#[test]
fn open_the_vaults_asks_entry_controller_choices_in_apnap_order() {
    const P2: PlayerId = PlayerId(2);
    for p1_card_first in [true, false] {
        let case = format!("p1_card_first={p1_card_first}");
        let mut scenario = GameScenario::new_n_player(3, 0x10637);
        scenario.at_phase(Phase::PreCombatMain);
        let mut pendant = |owner: PlayerId| {
            scenario
                .add_artifact_to_graveyard(owner, "Pendant of Prosperity")
                .from_oracle_text(PENDANT_OF_PROSPERITY)
                .id()
        };
        let (p0_pendant, p1_pendant) = if p1_card_first {
            let p1 = pendant(P1);
            (pendant(P0), p1)
        } else {
            let p0 = pendant(P0);
            (p0, pendant(P1))
        };
        let vaults = zero_cost_spell(&mut scenario, "Open the Vaults", OPEN_THE_VAULTS);
        let mut runner = scenario.build();

        cast_until_decision(&mut runner, vaults);
        for (owner, pendant, opponent) in [(P0, p0_pendant, P2), (P1, p1_pendant, P0)] {
            let WaitingFor::EntryControllerChoice { player, candidates } =
                runner.state().waiting_for.clone()
            else {
                panic!(
                    "{case}: expected an entry controller choice, got {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!(player, owner, "{case}");
            assert!(candidates.contains(&opponent), "{case}: {candidates:?}");
            let subject = runner
                .state()
                .pending_replacement
                .as_ref()
                .and_then(|pending| pending.proposed.affected_object_id());
            assert_eq!(subject, Some(pendant), "{case}");
            round_trip(&mut runner);
            runner
                .act(GameAction::ChooseEntryController { opponent })
                .expect("the owner chooses an opponent");
        }
        finish(&mut runner);
        for (pendant, controller) in [(p0_pendant, P2), (p1_pendant, P0)] {
            let object = &runner.state().objects[&pendant];
            assert_eq!(object.zone, Zone::Battlefield, "{case}");
            assert_eq!(object.controller, controller, "{case}");
        }
    }
}

/// Wrath of God over `n` of P1's creatures with Rest in Peace on the
/// battlefield. Each creature wears zero, one, or two Umbras; only two require
/// an armor choice. Returns the replacement work of the whole resolution,
/// answered through public actions.
fn wrath_work(n: usize, umbra_count: usize) -> ReplacementWork {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE);
    let mut attachments = Vec::new();
    let mut creatures = Vec::new();
    for _ in 0..n {
        let creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        creatures.push(creature);
        if umbra_count > 0 {
            attachments.push((
                umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA),
                creature,
            ));
        }
        if umbra_count > 1 {
            attachments.push((
                umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA),
                creature,
            ));
        }
    }
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    for (aura, host) in attachments {
        attach(&mut runner, aura, host);
    }
    engine::game::layers::flush_layers(runner.state_mut());
    let ((), work) = engine::game::replacement::measure_replacement_work(|| {
        cast_until_decision(&mut runner, wrath);
        let asked = answer_all(&mut runner);
        assert_eq!(asked.len(), if umbra_count > 1 { n } else { 0 });
        finish(&mut runner);
    });
    let expected = if umbra_count > 0 {
        Zone::Battlefield
    } else {
        Zone::Exile
    };
    for creature in creatures {
        assert_eq!(zone(&runner, creature), expected);
    }
    assert_eq!(work.pause_probes, 0);
    if umbra_count == 0 {
        assert_eq!(work.staged_outer_consults, n as u64);
        assert_eq!(work.staged_inner_consults, n as u64);
        assert_eq!(
            [
                work.armor_admission_entries,
                work.reconciliation_entries,
                work.reconciliation_member_visits,
                work.destruction_index_builds,
                work.destruction_index_lookups
            ],
            [0; 5]
        );
    }
    work
}

/// CR 616.1: the scheduler's work is bounded per pending choice, measured on
/// populations with many replacements. Each member is consulted once through
/// the replacement pipeline, and the work per member is a constant, measured at
/// three population sizes so the fixed cost of casting cancels out:
/// - no choice: exactly two pipeline entries (the outer destruction and its
///   move, CR 701.8a) and two index rebuilds per member, and no dependency
///   refresh per member (one for the whole sweep);
/// - armor (CR 702.89a): three entries and five rebuilds per member, including
///   the Aura's own outer destruction consult, and two blocking refreshes.
#[test]
fn staged_scheduler_consults_each_member_once() {
    for (umbras, expected) in [(false, [2, 2, 0]), (true, [3, 5, 2])] {
        let [w1, w2, w3] = [8, 16, 24].map(|n| wrath_work(n, if umbras { 2 } else { 0 }));
        let per_member = |pick: fn(&ReplacementWork) -> u64| {
            let first = (pick(&w2) - pick(&w1)) / 8;
            assert_eq!(
                pick(&w3) - pick(&w2),
                first * 8,
                "umbras={umbras}: linear in the population: {w1:?} {w2:?} {w3:?}"
            );
            first
        };
        assert_eq!(
            [
                per_member(|work| work.pipeline_entries),
                per_member(|work| work.index_rebuilds),
                per_member(|work| work.blocking_refreshes),
            ],
            expected,
            "umbras={umbras}: pipeline entries, index rebuilds and dependency \
             refreshes per member: {w1:?} {w2:?} {w3:?}"
        );
    }
    for n in [8, 16, 24] {
        let work = wrath_work(n, 1);
        assert_eq!(work.armor_admission_entries, n as u64);
        assert_eq!(
            work.blocking_refreshes, 1,
            "single armor adds children without withdrawing decisions: n={n}, {work:?}"
        );
    }
}

const FEEDCE4FC_UMBRA_ORDER: &str = include_str!("../fixtures/feedce4fc_staged_umbra_order.json");
const FEEDCE4FC_LIVE_CHILD: &str =
    include_str!("../fixtures/feedce4fc_staged_umbra_live_child.json");

/// Restore a predecessor save through checked restore.
fn restore_fixture(payload: &str) -> Result<GameRunner, String> {
    let state = serde_json::from_str::<PersistedGameState>(payload)
        .map_err(|error| error.to_string())?
        .into_game_state()
        .map_err(|error| error.to_string())?;
    state
        .resolution_stack
        .validate_at_rest(&state.waiting_for)
        .map_err(|error| error.to_string())?;
    Ok(GameRunner::from_state(state))
}

/// The staged owner's asking member and sweep cursor.
fn asking_and_cursor(runner: &GameRunner) -> (Option<ObjectId>, usize) {
    runner
        .state()
        .resolution_stack
        .iter()
        .find_map(|frame| match frame {
            engine::types::resolution::ResolutionFrame::BatchDelivery(batch) => {
                batch.staged.as_ref().map(|staged| {
                    (
                        staged.asking.map(|identity| identity.object_id),
                        staged.cursor,
                    )
                })
            }
            _ => None,
        })
        .expect("a staged owner is parked")
}

/// CR 616.1: a save written before the scheduler existed parks the member
/// being asked at the approval cursor (Day of Judgment, Grizzly Bears wearing
/// Hyena Umbra and Spider Umbra; the frozen fixture's provenance names the
/// writer). Checked restore makes that member the asking one and moves the
/// sweep past it, and the reopened choice settles the population.
#[test]
fn a_pre_scheduler_save_restores_its_member_as_the_asking_one() {
    let (bears, hyena, spider, runeclaw) = (ObjectId(1), ObjectId(2), ObjectId(3), ObjectId(4));
    let mut runner = restore_fixture(FEEDCE4FC_UMBRA_ORDER).expect("the old save restores");
    assert_eq!(runner.state().objects[&bears].name, "Grizzly Bears");
    assert_eq!(asking_and_cursor(&runner), (Some(bears), 1));
    assert_eq!(asked_choice(&runner), (P1, bears));
    choose_source(&mut runner, hyena);
    finish(&mut runner);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    assert_eq!(zone(&runner, hyena), Zone::Graveyard);
    assert_eq!(attached_to(&runner, spider), Some(bears));
    assert_eq!(zone(&runner, runeclaw), Zone::Graveyard);
}

/// The historical live child has no recorded destruction authority. Refuse
/// rather than reopen it without the Aura's owed destruction report.
#[test]
fn a_pre_scheduler_live_child_save_is_refused_without_provenance() {
    let error = match restore_fixture(FEEDCE4FC_LIVE_CHILD) {
        Ok(_) => panic!("ambiguous live child must not restore"),
        Err(error) => error,
    };
    assert!(
        error.contains(engine::types::resolution::DESTRUCTION_PROVENANCE_RESTORE_ERROR),
        "{error}"
    );
}

/// Checked restore refuses a pre-scheduler save whose member is
/// mid-consultation at the cursor with no pause of its own (the first fixture
/// with its pause boundary removed): no published decision can be bound to it,
/// so the staged frame fails validation.
#[test]
fn a_pre_scheduler_save_without_its_pause_is_refused() {
    fn clear_paused(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                if map.contains_key("staged") && map.contains_key("paused_current") {
                    map.insert("paused_current".to_string(), serde_json::Value::Null);
                }
                for child in map.values_mut() {
                    clear_paused(child);
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(clear_paused),
            _ => {}
        }
    }
    let mut value: serde_json::Value =
        serde_json::from_str(FEEDCE4FC_UMBRA_ORDER).expect("the fixture is JSON");
    clear_paused(&mut value);
    let error = match restore_fixture(&value.to_string()) {
        Ok(_) => panic!("a mid-consultation member with no pause must not restore"),
        Err(error) => error,
    };
    assert!(
        error.contains("a consulted staged member follows the approval cursor"),
        "{error}"
    );
}

/// Apply `edit` to every JSON object under `value`.
fn edit_objects(
    value: &mut serde_json::Value,
    edit: &mut dyn FnMut(&mut serde_json::Map<String, serde_json::Value>),
) {
    match value {
        serde_json::Value::Object(map) => {
            edit(map);
            for child in map.values_mut() {
                edit_objects(child, edit);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                edit_objects(item, edit);
            }
        }
        _ => {}
    }
}

/// CR 616.1 + CR 101.4c: checked restore refuses a save at the selection
/// prompt (Wrath of God over P1's two creatures, each wearing Hyena Umbra and
/// Felidar Umbra) whose held decisions do not agree with the game: a selection
/// that omits one of its chooser's decisions, a held decision whose chooser is
/// no seat, two held decisions about one object, a held decision whose pause
/// boundary is not the event its replacement parked on, held decisions with
/// nothing asked, and an asking member that still holds its decision. The
/// untouched save restores.
#[test]
fn a_selection_save_with_inconsistent_held_decisions_is_refused() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut attachments = Vec::new();
    for name in ["Grizzly Bears", "Runeclaw Bear"] {
        let creature = scenario.add_creature(P1, name, 2, 2).id();
        attachments.push((
            umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA),
            creature,
        ));
        attachments.push((
            umbra(&mut scenario, P1, "Felidar Umbra", FELIDAR_UMBRA),
            creature,
        ));
    }
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    for (aura, host) in attachments {
        attach(&mut runner, aura, host);
    }
    engine::game::layers::flush_layers(runner.state_mut());
    cast_until_decision(&mut runner, wrath);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder { .. }
    ));
    let saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the selection prompt serializes");
    restore_fixture(&saved.to_string()).expect("the untouched save restores");

    type Edit = fn(&mut serde_json::Map<String, serde_json::Value>, &mut Vec<serde_json::Value>);
    let cases: [(&str, Edit, &str); 6] = [
        (
            "the selection omits a decision",
            |map, _| {
                if map.get("type").and_then(|kind| kind.as_str())
                    == Some("ReplacementDecisionOrder")
                {
                    map["data"]["objects"]
                        .as_array_mut()
                        .expect("the offered decisions")
                        .pop();
                }
            },
            "a replacement decision order does not offer its first chooser's decisions",
        ),
        (
            "a held chooser is no seat",
            |map, _| {
                if let Some(decision) = map.get_mut("held_decision").filter(|held| held.is_object())
                {
                    decision["chooser"] = serde_json::json!(7);
                }
            },
            "a held staged decision's chooser is not in the game",
        ),
        (
            "two held decisions are about one object",
            |map, seen| {
                if let Some(decision) = map.get_mut("held_decision").filter(|held| held.is_object())
                {
                    match seen.first() {
                        Some(first) => decision["pending"] = first.clone(),
                        None => seen.push(decision["pending"].clone()),
                    }
                }
            },
            "two held staged decisions are about the same object",
        ),
        (
            "a held boundary names another source",
            |map, seen| {
                if let Some(decision) = map
                    .get_mut("held_decision")
                    .filter(|held| held.is_object() && seen.is_empty())
                {
                    let destroy = &mut decision["boundary"]["expected_event"]["Destroy"];
                    seen.push(destroy["source"].clone());
                    destroy["source"] = destroy["object_id"].clone();
                }
            },
            "a held staged decision's boundary is not its replacement's",
        ),
        (
            "nothing is asked",
            |map, _| {
                if map.get("type").and_then(|kind| kind.as_str())
                    == Some("ReplacementDecisionOrder")
                {
                    map["type"] = serde_json::json!("Priority");
                    map["data"] = serde_json::json!({ "player": 0 });
                }
            },
            "held staged decisions are outstanding and none is asked",
        ),
        (
            "the asking member still holds its decision",
            |map, _| {
                if map.contains_key("cursor") && map.contains_key("members") {
                    let first = map["members"][0]["identity"].clone();
                    map.insert("asking".to_string(), first);
                }
            },
            "the asking staged member also holds its decision",
        ),
    ];
    for (case, edit, expected) in cases {
        let mut tampered = saved.clone();
        let mut seen = Vec::new();
        edit_objects(&mut tampered, &mut |map| edit(map, &mut seen));
        assert_ne!(tampered, saved, "{case}: the edit applies");
        let error = match restore_fixture(&tampered.to_string()) {
            Ok(_) => panic!("{case}: the save must not restore"),
            Err(error) => error,
        };
        assert!(error.contains(expected), "{case}: {error}");
    }
}

/// CR 800.4a + CR 101.4c: checked restore refuses a save at the selection
/// prompt in which another held decision's chooser has left the game. Wrath of
/// God in a three-player game: P0's two creatures each wear Hyena Umbra and
/// Spider Umbra, so P0 is choosing which armor choice to make first, while
/// P2, who controls P0's Runeclaw Bear through Control Magic, holds the Bear's
/// Dauthi Voidwalker vs Rest in Peace choice. The save is edited so that P2 is
/// eliminated: a live game consults a departed player's decision again before
/// it raises a selection, so this save is not one the engine writes.
#[test]
fn a_selection_save_whose_other_held_chooser_has_left_is_refused() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P1, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
    scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    let mut attachments = Vec::new();
    let mut armored = Vec::new();
    for name in ["Grizzly Bears", "Bear Cub"] {
        let creature = scenario.add_creature(P0, name, 2, 2).id();
        let hyena = umbra(&mut scenario, P0, "Hyena Umbra", HYENA_UMBRA);
        let spider = umbra(&mut scenario, P0, "Spider Umbra", SPIDER_UMBRA);
        attachments.extend([(hyena, creature), (spider, creature)]);
        armored.push(creature);
    }
    let bear = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let magic = umbra(&mut scenario, p2, "Control Magic", CONTROL_MAGIC);
    attachments.push((magic, bear));
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    for (aura, host) in attachments {
        attach(&mut runner, aura, host);
    }
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&bear].controller, p2);
    cast_until_decision(&mut runner, wrath);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: armored,
        }
    );
    let saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the selection prompt serializes");
    restore_fixture(&saved.to_string()).expect("the untouched save restores");

    let mut tampered = saved.clone();
    edit_objects(&mut tampered, &mut |map| {
        if map.contains_key("is_eliminated") && map.get("id") == Some(&serde_json::json!(2)) {
            map.insert("is_eliminated".to_string(), serde_json::json!(true));
        }
    });
    assert_ne!(tampered, saved, "the edit applies");
    let error = match restore_fixture(&tampered.to_string()) {
        Ok(_) => panic!("a selection beside a departed chooser's decision must not restore"),
        Err(error) => error,
    };
    assert!(
        error.contains("a held staged decision's chooser is not in the game"),
        "{error}"
    );
}

/// CR 101.4c: at the replacement decision order prompt, the AI's legal actions
/// are exactly one selection per held decision, and each is accepted.
#[test]
fn ai_offers_one_selection_per_held_decision() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let first_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let first_spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let second = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let second_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let second_spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, first_hyena, first);
    attach(&mut runner, first_spider, first);
    attach(&mut runner, second_hyena, second);
    attach(&mut runner, second_spider, second);
    engine::game::layers::flush_layers(runner.state_mut());
    cast_until_decision(&mut runner, wrath);

    let mut legal = engine::ai_support::legal_actions(runner.state());
    legal.sort_by_key(|action| format!("{action:?}"));
    let mut expected = vec![
        GameAction::SelectCards { cards: vec![first] },
        GameAction::SelectCards {
            cards: vec![second],
        },
    ];
    expected.sort_by_key(|action| format!("{action:?}"));
    assert_eq!(legal, expected);
    for action in legal {
        let mut probe = GameRunner::from_state(runner.state().clone());
        probe
            .act(action)
            .expect("each offered selection is accepted");
        assert!(matches!(
            probe.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P1, .. }
        ));
    }
}

/// CR 104.3a + CR 800.4a + CR 903.9b: Day of Judgment in a three-player
/// Commander game. P1's commander is Progenitus, whose redirect to its owner's
/// library carries a shuffle that waits above the staged batch while P1 makes
/// the CR 903.9b command-zone choice. P1 concedes at that choice; Progenitus
/// leaves the game with P1, and the batch, still below the shuffle, delivers
/// P2's Grizzly Bears and settles.
#[test]
fn a_commander_owner_concedes_at_the_command_zone_choice_and_the_batch_settles() {
    let p2 = PlayerId(2);
    let mut scenario =
        GameScenario::new_with_format(engine::types::format::FormatConfig::commander(), 3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let progenitus = scenario
        .add_creature_from_oracle(P1, "Progenitus", 10, 10, PROGENITUS)
        .as_legendary()
        .with_subtypes(vec!["Hydra", "Avatar"])
        .commander()
        .id();
    let bears = scenario.add_creature(p2, "Grizzly Bears", 2, 2).id();
    let judgment = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);
    let mut runner = scenario.build();

    cast_until_decision(&mut runner, judgment);
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the CR 903.9b choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1);
    assert!(candidates
        .iter()
        .any(|candidate| candidate.description == "Move to command zone"));
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    round_trip(&mut runner);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at the command-zone choice");
    assert!(runner.state().players[1].is_eliminated);
    finish(&mut runner);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(zone(&runner, judgment), Zone::Graveyard);
    let _ = progenitus;
}

const THALIA_HERETIC_CATHAR: &str =
    "First strike\nCreatures and nonbasic lands your opponents control enter tapped.";

/// CR 101.4c + CR 616.1f: Open the Vaults returns two of P0's Ornithopters.
/// Root Maze ("Artifacts and lands enter tapped"), Archelos ("As long as
/// Archelos is untapped, other permanents enter untapped") and P1's Thalia,
/// Heretic Cathar ("Creatures and nonbasic lands your opponents control enter
/// tapped") all apply to each entry, so P0 holds two decisions. After P0
/// applies one replacement to the first Ornithopter, its entry still needs an
/// order between the remaining two: that new choice is held, and P0 again
/// chooses which decision to make next.
#[test]
fn a_further_choice_on_the_same_entry_is_ordered_with_the_others() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let maze = scenario
        .add_enchantment_from_oracle(P0, "Root Maze", ROOT_MAZE)
        .id();
    scenario.add_creature_from_oracle(P1, "Archelos, Lagoon Mystic", 2, 4, ARCHELOS);
    scenario
        .add_creature_from_oracle(P1, "Thalia, Heretic Cathar", 3, 2, THALIA_HERETIC_CATHAR)
        .as_legendary();
    let thopter = |scenario: &mut GameScenario| {
        scenario
            .add_creature_to_graveyard(P0, "Ornithopter", 0, 2)
            .as_artifact_creature()
            .with_subtypes(vec!["Thopter"])
            .from_oracle_text("Flying")
            .id()
    };
    let first = thopter(&mut scenario);
    let second = thopter(&mut scenario);
    let vaults = zero_cost_spell(&mut scenario, "Open the Vaults", OPEN_THE_VAULTS);
    let mut runner = scenario.build();

    cast_until_decision(&mut runner, vaults);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![first, second],
        }
    );
    select_decision(&mut runner, first);
    assert_eq!(asked_choice(&runner), (P0, first));
    choose_source(&mut runner, maze);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![first, second],
        },
        "the first entry's further choice is ordered with the second's"
    );
    round_trip(&mut runner);
    answer_all(&mut runner);
    finish(&mut runner);
    assert_eq!(zone(&runner, first), Zone::Battlefield);
    assert_eq!(zone(&runner, second), Zone::Battlefield);
}

/// CR 101.4 + CR 800.4a: Wrath of God in a three-player game. P1's creature
/// wears Hyena Umbra and Spider Umbra, so P1 chooses its armor. P0's Runeclaw
/// Bear is controlled by P2 through Control Magic, and P1's Dauthi Voidwalker
/// and Rest in Peace both apply to its move, so P2 holds that choice; P1 is
/// asked first. P2 concedes: Control Magic leaves the game, the Bear returns to
/// P0, and its choice becomes P0's. P0 is earlier in APNAP order than P1, so
/// P0's choice is asked before P1's.
#[test]
fn a_departure_that_hands_a_choice_to_an_earlier_seat_restarts_apnap() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P1, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
    scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    let c = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let c_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let c_spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let bear = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let magic = umbra(&mut scenario, p2, "Control Magic", CONTROL_MAGIC);
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, c_hyena, c);
    attach(&mut runner, c_spider, c);
    attach(&mut runner, magic, bear);
    engine::game::layers::flush_layers(runner.state_mut());

    cast_until_decision(&mut runner, wrath);
    assert_eq!(asked_choice(&runner), (P1, c), "P0 has no choice yet");
    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concedes while P1's choice is open");
    assert_eq!(runner.state().objects[&bear].controller, P0);
    assert_eq!(
        asked_choice(&runner),
        (P0, bear),
        "P0's choice now comes first"
    );
    round_trip(&mut runner);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 answers");
    assert_eq!(asked_choice(&runner), (P1, c));
    choose_source(&mut runner, c_hyena);
    answer_all(&mut runner);
    finish(&mut runner);
    assert_eq!(zone(&runner, bear), Zone::Exile);
    assert_eq!(zone(&runner, c), Zone::Battlefield);
}

/// CR 101.4c + CR 101.4d + CR 800.4a: the same three-player Wrath of God, with
/// P1 controlling two creatures that each wear Hyena Umbra and Spider Umbra, so
/// P1 is choosing which of their two choices to make first while P2 holds the
/// choice for P0's Runeclaw Bear (Control Magic, with P1's Dauthi Voidwalker
/// and Rest in Peace both applying to its move). P2 concedes while P1's
/// selection is open: the Bear returns to P0, its choice becomes P0's, and P0
/// is asked before P1 selects. P1's selection is then offered again.
#[test]
fn a_departure_during_a_selection_asks_the_earlier_seat_first() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P1, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
    scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    let c1 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let c1_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let c1_spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let c2 = scenario.add_creature(P1, "Balduvian Bears", 2, 2).id();
    let c2_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let c2_spider = umbra(&mut scenario, P1, "Spider Umbra", SPIDER_UMBRA);
    let bear = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let magic = umbra(&mut scenario, p2, "Control Magic", CONTROL_MAGIC);
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, c1_hyena, c1);
    attach(&mut runner, c1_spider, c1);
    attach(&mut runner, c2_hyena, c2);
    attach(&mut runner, c2_spider, c2);
    attach(&mut runner, magic, bear);
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&bear].controller, p2);

    cast_until_decision(&mut runner, wrath);
    let selection = WaitingFor::ReplacementDecisionOrder {
        player: P1,
        objects: vec![c1, c2],
    };
    assert_eq!(
        runner.state().waiting_for,
        selection,
        "P1 selects first: P0 has no choice yet"
    );
    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concedes while P1's selection is open");
    assert_eq!(runner.state().objects[&bear].controller, P0);
    assert_eq!(
        asked_choice(&runner),
        (P0, bear),
        "P0's choice now comes before P1's selection"
    );
    round_trip(&mut runner);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 answers");
    assert_eq!(
        runner.state().waiting_for,
        selection,
        "P1's selection is offered again"
    );
    select_decision(&mut runner, c2);
    assert_eq!(asked_choice(&runner), (P1, c2));
    choose_source(&mut runner, c2_spider);
    assert_eq!(asked_choice(&runner), (P1, c1));
    choose_source(&mut runner, c1_hyena);
    finish(&mut runner);
    assert_eq!(zone(&runner, bear), Zone::Exile);
    assert_eq!(zone(&runner, c1), Zone::Battlefield);
    assert_eq!(zone(&runner, c2), Zone::Battlefield);
    // Rest in Peace exiles each destroyed Aura.
    assert_eq!(zone(&runner, c1_hyena), Zone::Exile);
    assert_eq!(attached_to(&runner, c1_spider), Some(c1));
    assert_eq!(zone(&runner, c2_spider), Zone::Exile);
    assert_eq!(attached_to(&runner, c2_hyena), Some(c2));
}

/// CR 614.5 + CR 616.1f + CR 800.4a: in a three-player game Open the Vaults
/// returns two of P0's Ornithopters. P0's Root Maze ("Artifacts and lands
/// enter tapped"), P1's Archelos ("As long as Archelos is untapped, other
/// permanents enter untapped") and P2's Thalia, Heretic Cathar ("Creatures and
/// nonbasic lands your opponents control enter tapped") all apply to each
/// entry. P0 applies Root Maze to the first Ornithopter, whose entry then
/// needs an order between Archelos and Thalia: that further choice is held
/// beside the second Ornithopter's. P2 concedes and Thalia leaves the game.
///
/// The first entry keeps Root Maze applied and has only Archelos left, so it
/// is not asked about again and Root Maze is not offered for it a second time.
/// The second entry is asked with the two replacements that remain.
#[test]
fn a_departure_keeps_the_replacements_already_applied_to_a_held_entry() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let maze = scenario
        .add_enchantment_from_oracle(P0, "Root Maze", ROOT_MAZE)
        .id();
    let archelos = scenario
        .add_creature_from_oracle(P1, "Archelos, Lagoon Mystic", 2, 4, ARCHELOS)
        .as_legendary()
        .id();
    scenario
        .add_creature_from_oracle(p2, "Thalia, Heretic Cathar", 3, 2, THALIA_HERETIC_CATHAR)
        .as_legendary();
    let thopter = |scenario: &mut GameScenario| {
        scenario
            .add_creature_to_graveyard(P0, "Ornithopter", 0, 2)
            .as_artifact_creature()
            .with_subtypes(vec!["Thopter"])
            .from_oracle_text("Flying")
            .id()
    };
    let first = thopter(&mut scenario);
    let second = thopter(&mut scenario);
    let vaults = zero_cost_spell(&mut scenario, "Open the Vaults", OPEN_THE_VAULTS);
    let mut runner = scenario.build();

    cast_until_decision(&mut runner, vaults);
    let selection = WaitingFor::ReplacementDecisionOrder {
        player: P0,
        objects: vec![first, second],
    };
    assert_eq!(runner.state().waiting_for, selection);
    select_decision(&mut runner, first);
    assert_eq!(asked_choice(&runner), (P0, first));
    choose_source(&mut runner, maze);
    assert_eq!(
        runner.state().waiting_for,
        selection,
        "the first entry's further choice is held beside the second's"
    );
    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concedes while P0's selection is open");

    assert_eq!(
        asked_choice(&runner),
        (P0, second),
        "the first entry has one replacement left and is not asked about again"
    );
    let WaitingFor::ReplacementChoice { candidates, .. } = runner.state().waiting_for.clone()
    else {
        unreachable!("asked_choice checked the prompt");
    };
    let mut sources: Vec<ObjectId> = candidates
        .iter()
        .map(|candidate| candidate.source_id)
        .collect();
    sources.sort();
    let mut remaining = vec![maze, archelos];
    remaining.sort();
    assert_eq!(sources, remaining, "Thalia left the game");
    round_trip(&mut runner);
    choose_source(&mut runner, archelos);
    finish(&mut runner);
    // First entry: Root Maze, then Archelos. Second entry: Archelos, then
    // Root Maze. The replacement applied last decides how each enters.
    assert_eq!(zone(&runner, first), Zone::Battlefield);
    assert!(!runner.state().objects[&first].tapped);
    assert_eq!(zone(&runner, second), Zone::Battlefield);
    assert!(runner.state().objects[&second].tapped);
    assert_eq!(zone(&runner, vaults), Zone::Graveyard);
}

/// CR 614.12a + CR 800.4a: Open the Vaults returns a Pendant of Prosperity
/// ("This artifact enters under the control of an opponent of your choice") to
/// P0 and to P1. P0 is asked first and P1's choice is held. P2 concedes while
/// P0's choice is open.
///
/// Each choice is made as its Pendant enters, so it offers the opponents its
/// owner has then. With four players P0 is asked again with P1 and P3, then P1
/// with P0 and P3; P2 is offered to neither. With three players each owner has
/// one opponent left, so nothing is asked and each Pendant enters under the
/// other owner's control.
#[test]
fn a_held_entry_controller_choice_offers_the_opponents_still_in_the_game() {
    let (p2, p3) = (PlayerId(2), PlayerId(3));
    for players in [3u8, 4] {
        let case = format!("{players} players");
        let mut scenario = GameScenario::new_n_player(players, 0x10637);
        scenario.at_phase(Phase::PreCombatMain);
        let mut pendant = |owner: PlayerId| {
            scenario
                .add_artifact_to_graveyard(owner, "Pendant of Prosperity")
                .from_oracle_text(PENDANT_OF_PROSPERITY)
                .id()
        };
        let p0_pendant = pendant(P0);
        let p1_pendant = pendant(P1);
        let vaults = zero_cost_spell(&mut scenario, "Open the Vaults", OPEN_THE_VAULTS);
        let mut runner = scenario.build();

        cast_until_decision(&mut runner, vaults);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::EntryControllerChoice { player: P0, .. }
            ),
            "{case}: {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::Concede { player_id: p2 })
            .expect("P2 concedes while P1's choice is held");
        let (p0_choice, p1_choice) = if players == 4 {
            for (owner, opponents) in [(P0, vec![P1, p3]), (P1, vec![P0, p3])] {
                assert_eq!(
                    runner.state().waiting_for,
                    WaitingFor::EntryControllerChoice {
                        player: owner,
                        candidates: opponents,
                    },
                    "{case}: each owner is offered the opponents still in the game"
                );
                round_trip(&mut runner);
                runner
                    .act(GameAction::ChooseEntryController { opponent: p3 })
                    .expect("the owner chooses an opponent");
            }
            (p3, p3)
        } else {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "{case}: each owner has one opponent left and is not asked, got {:?}",
                runner.state().waiting_for
            );
            (P1, P0)
        };
        finish(&mut runner);
        for (pendant, controller) in [(p0_pendant, p0_choice), (p1_pendant, p1_choice)] {
            let object = &runner.state().objects[&pendant];
            assert_eq!(object.zone, Zone::Battlefield, "{case}");
            assert_eq!(object.controller, controller, "{case}");
        }
    }
}

const TWILIGHTS_CALL: &str = "You may cast this spell as though it had flash if you pay {2} more to cast it. (You may cast it any time you could cast an instant.)\nEach player returns all creature cards from their graveyard to the battlefield.";
const NAMELESS_RACE: &str = "Trample\nAs this creature enters, pay any amount of life. The amount you pay can't be more than the total number of white nontoken permanents your opponents control plus the total number of white cards in their graveyards.\nNameless Race's power and toughness are each equal to the life paid as it entered.";
const MINION_OF_THE_WASTES: &str = "Trample\nAs this creature enters, pay any amount of life.\nMinion of the Wastes's power and toughness are each equal to the life paid as it entered.";
const SWORDS_TO_PLOWSHARES: &str =
    "Exile target creature. Its controller gains life equal to its power.";

/// CR 614.12a + CR 800.4a: in a three-player game Twilight's Call ("Each
/// player returns all creature cards from their graveyard to the battlefield")
/// returns P0's Nameless Race and Minion of the Wastes, each with "As this
/// creature enters, pay any amount of life." Nameless Race's payment "can't be
/// more than the total number of white nontoken permanents your opponents
/// control plus the total number of white cards in their graveyards": the one
/// white card is Swords to Plowshares in P2's graveyard, so its payment is at
/// most 1 while P0 is choosing which payment to make first.
///
/// P2 concedes at that selection and Swords to Plowshares leaves the game. The
/// payment is made as the creature enters, so Nameless Race's is now a
/// determined 0 and is not asked; only Minion of the Wastes's payment is.
#[test]
fn a_held_entry_payment_is_asked_on_its_present_terms_after_a_departure() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let race = scenario
        .add_creature_to_graveyard(P0, "Nameless Race", 0, 0)
        .from_oracle_text(NAMELESS_RACE)
        .id();
    let minion = scenario
        .add_creature_to_graveyard(P0, "Minion of the Wastes", 0, 0)
        .with_subtypes(vec!["Minion"])
        .from_oracle_text(MINION_OF_THE_WASTES)
        .id();
    scenario
        .add_spell_to_graveyard(p2, "Swords to Plowshares", true)
        .from_oracle_text(SWORDS_TO_PLOWSHARES)
        .with_color(vec![ManaColor::White]);
    let call = zero_cost_spell(&mut scenario, "Twilight's Call", TWILIGHTS_CALL);
    let mut runner = scenario.build();
    let life_before = runner.life(P0);

    cast_until_decision(&mut runner, call);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![race, minion],
        },
        "P0 holds both payments and chooses which to make first"
    );
    round_trip(&mut runner);
    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concedes while P0's selection is open");

    let WaitingFor::PayAmountChoice {
        player,
        max,
        source_id,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Minion of the Wastes's payment, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((player, source_id), (P0, minion));
    assert_eq!(i32::try_from(max).expect("a life total"), life_before);
    round_trip(&mut runner);
    runner
        .act(GameAction::SubmitPayAmount { amount: 3 })
        .expect("P0 pays 3 life for Minion of the Wastes");
    finish(&mut runner);
    assert_eq!(runner.life(P0), life_before - 3);
    assert_eq!(zone(&runner, minion), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&minion].power(Reader::Outside),
        Some(3)
    );
    // CR 704.5f: Nameless Race entered as a 0/0 and was put into its owner's
    // graveyard.
    assert_eq!(zone(&runner, race), Zone::Graveyard);
    assert_eq!(zone(&runner, call), Zone::Graveyard);
}

/// CR 614.12a: Open the Vaults returns P0's two Phyrexian Processors ("As this
/// artifact enters, pay any amount of life"). P0 holds both payments and makes
/// the second Processor's first, paying 15 of 20 life. The other payment is
/// made as its Processor enters, so it is offered at most the 5 life P0 has
/// left, not the 20 P0 had when it was first raised.
#[test]
fn a_held_entry_payment_is_limited_by_the_payment_made_before_it() {
    for second_first in [false, true] {
        let case = format!("second_first={second_first}");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mut processor = || {
            scenario
                .add_artifact_to_graveyard(P0, "Phyrexian Processor")
                .from_oracle_text(PHYREXIAN_PROCESSOR)
                .id()
        };
        let processors = [processor(), processor()];
        let vaults = zero_cost_spell(&mut scenario, "Open the Vaults", OPEN_THE_VAULTS);
        let mut runner = scenario.build();
        assert_eq!(runner.life(P0), 20, "{case}");

        cast_until_decision(&mut runner, vaults);
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::ReplacementDecisionOrder {
                player: P0,
                objects: processors.to_vec(),
            },
            "{case}"
        );
        let [early, late] = if second_first {
            [processors[1], processors[0]]
        } else {
            processors
        };
        select_decision(&mut runner, early);
        for (processor, offered, paid) in [(early, 20, 15), (late, 5, 4)] {
            let WaitingFor::PayAmountChoice {
                player,
                max,
                source_id,
                ..
            } = runner.state().waiting_for.clone()
            else {
                panic!(
                    "{case}: expected a life payment, got {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!((player, source_id, max), (P0, processor, offered), "{case}");
            round_trip(&mut runner);
            runner
                .act(GameAction::SubmitPayAmount { amount: paid })
                .expect("P0 pays life");
        }
        finish(&mut runner);
        assert_eq!(runner.life(P0), 1, "{case}");
        for processor in processors {
            assert_eq!(zone(&runner, processor), Zone::Battlefield, "{case}");
        }
    }
}

/// Find the staged batch owner's JSON object (the frame holding both `staged`
/// and its own `logical_zone_change_group`).
fn staged_owner_json(value: &mut serde_json::Value) -> Option<&mut serde_json::Value> {
    let is_owner = value.as_object().is_some_and(|map| {
        map.get("staged").is_some_and(|staged| !staged.is_null())
            && map.contains_key("logical_zone_change_group")
    });
    if is_owner {
        return Some(value);
    }
    match value {
        serde_json::Value::Object(map) => map.values_mut().find_map(staged_owner_json),
        serde_json::Value::Array(items) => items.iter_mut().find_map(staged_owner_json),
        _ => None,
    }
}

/// The saved staged member of `object`.
fn staged_member_json(owner: &mut serde_json::Value, object: ObjectId) -> &mut serde_json::Value {
    owner["staged"]["members"]
        .as_array_mut()
        .expect("the staged owner lists its members")
        .iter_mut()
        .find(|member| member["identity"]["object_id"] == serde_json::json!(object.0))
        .expect("the staged owner holds the member")
}

/// CR 701.8a + CR 603.10a + CR 616.1: Wrath of God destroys P0's plain Grizzly
/// Bears and P1's Runeclaw Bear wearing Hyena Umbra and Felidar Umbra. P1's
/// choice is open, and the saved staged batch holds both members. Checked
/// restore (the path the Debug Panel's import takes) must reject a staged member
/// whose reported terminal the batch's logical zone-change group does not agree
/// with: a reported move the group never retained would otherwise be skipped by
/// the resumed delivery and panic when the batch settles. A prevented member
/// whose slot is still pending is a legitimate state and restores.
#[test]
fn checked_restore_rejects_a_staged_terminal_the_logical_group_does_not_back() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let plain = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let armored = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let felidar = umbra(&mut scenario, P1, "Felidar Umbra", FELIDAR_UMBRA);
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, hyena, armored);
    attach(&mut runner, felidar, armored);
    engine::game::layers::flush_layers(runner.state_mut());
    cast_until_decision(&mut runner, wrath);
    assert_eq!(
        asked_choice(&runner),
        (P1, armored),
        "reach guard: P1's armor choice is open with the plain Bear held in the batch"
    );
    let saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the staged save serializes");
    let restore = |wire: serde_json::Value| -> Result<GameRunner, String> {
        let state = serde_json::from_value::<PersistedGameState>(wire)
            .map_err(|error| error.to_string())?
            .into_game_state()
            .map_err(|error| error.to_string())?;
        Ok(GameRunner::from_state(state))
    };

    // Control: the save as written restores and plays to completion.
    let mut control = restore(saved.clone()).expect("the unmodified staged save restores");
    choose_source(&mut control, hyena);
    finish(&mut control);
    assert_eq!(zone(&control, plain), Zone::Graveyard);
    assert_eq!(zone(&control, armored), Zone::Battlefield);

    // A member reported moved while the group's slot for it is still pending.
    let mut falsely_moved = saved.clone();
    let owner = staged_owner_json(&mut falsely_moved).expect("a staged owner is saved");
    let member = staged_member_json(owner, plain);
    member["state"] = serde_json::json!("Terminal");
    member["terminal"] = serde_json::json!("Moved");
    member["approved_event"] = serde_json::Value::Null;
    let error = restore(falsely_moved)
        .err()
        .expect("a reported move the group never retained is rejected at the import boundary");
    assert!(
        error.contains("logical zone-change slot"),
        "rejected for the disagreeing slot: {error}"
    );

    // A member reported prevented against a slot another outcome already filled.
    let mut contradicted = saved.clone();
    let owner = staged_owner_json(&mut contradicted).expect("a staged owner is saved");
    let member = staged_member_json(owner, plain);
    member["state"] = serde_json::json!("Terminal");
    member["terminal"] = serde_json::json!("Prevented");
    member["approved_event"] = serde_json::Value::Null;
    let slot = owner["logical_zone_change_group"]["prospective_battlefield_members"]
        .as_array()
        .expect("the group lists its members")
        .iter()
        .position(|candidate| candidate["identity"]["object_id"] == serde_json::json!(plain.0))
        .expect("the group announced the plain Bear");
    owner["logical_zone_change_group"]["terminal_outcomes"][slot] =
        serde_json::json!({ "type": "remained" });
    let error = restore(contradicted.clone())
        .err()
        .expect("a prevented member against a remained slot is rejected");
    assert!(error.contains("logical zone-change slot"), "{error}");

    // Control: the same prevented member with its slot still pending restores.
    let owner = staged_owner_json(&mut contradicted).expect("a staged owner is saved");
    owner["logical_zone_change_group"]["terminal_outcomes"][slot] =
        serde_json::json!({ "type": "pending" });
    restore(contradicted).expect("a prevented member with a pending slot is a legitimate state");
}

/// Every saved staged member request of the owner.
fn staged_member_requests_json(owner: &mut serde_json::Value) -> Vec<&mut serde_json::Value> {
    owner["staged"]["members"]
        .as_array_mut()
        .expect("the staged owner lists its members")
        .iter_mut()
        .map(|member| &mut member["request"])
        .collect()
}

fn restore_wire(wire: serde_json::Value) -> Result<GameRunner, String> {
    let state = serde_json::from_value::<PersistedGameState>(wire)
        .map_err(|error| error.to_string())?
        .into_game_state()
        .map_err(|error| error.to_string())?;
    Ok(GameRunner::from_state(state))
}

/// CR 608.2c + CR 406.6: Open the Vaults is a ChangeZone population (a
/// graveyard-to-battlefield move, no exile) performed by its controller, and
/// its writer records that player on every member request. Checked restore
/// refuses a current save whose member lost it: the save would otherwise
/// restore and silently drop who performed the move. The unmodified save
/// restores and plays to completion.
#[test]
fn checked_restore_refuses_a_change_zone_population_member_without_its_performer() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Root Maze", ROOT_MAZE);
    scenario.add_creature_from_oracle(P1, "Archelos, Lagoon Mystic", 2, 4, ARCHELOS);
    let mut thopter = |owner: PlayerId| {
        scenario
            .add_creature_to_graveyard(owner, "Ornithopter", 0, 2)
            .as_artifact_creature()
            .with_subtypes(vec!["Thopter"])
            .from_oracle_text("Flying")
            .id()
    };
    let (p0_thopter, p1_thopter) = (thopter(P0), thopter(P1));
    let vaults = zero_cost_spell(&mut scenario, "Open the Vaults", OPEN_THE_VAULTS);
    let mut runner = scenario.build();
    cast_until_decision(&mut runner, vaults);
    assert_eq!(
        asked_choice(&runner),
        (P0, p0_thopter),
        "reach guard: the staged ChangeZone population is parked on P0's entry choice"
    );
    let saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the staged save serializes");

    // Control: the save as written records the performer on each member and restores.
    let mut written = saved.clone();
    let owner = staged_owner_json(&mut written).expect("a staged owner is saved");
    for request in staged_member_requests_json(owner) {
        assert!(
            request.get("performed_by").is_some(),
            "reach guard: the writer records the performer on every member"
        );
    }
    let mut control = restore_wire(saved.clone()).expect("the unmodified save restores");
    let _ = answer_all(&mut control);
    finish(&mut control);
    assert_eq!(zone(&control, p0_thopter), Zone::Battlefield);
    assert_eq!(zone(&control, p1_thopter), Zone::Battlefield);

    // Every member, then just one member, with the performer removed.
    for only_first in [false, true] {
        let mut damaged = saved.clone();
        let owner = staged_owner_json(&mut damaged).expect("a staged owner is saved");
        for request in staged_member_requests_json(owner)
            .into_iter()
            .take(if only_first { 1 } else { usize::MAX })
        {
            request
                .as_object_mut()
                .expect("a member request is an object")
                .remove("performed_by");
        }
        let error = restore_wire(damaged)
            .err()
            .expect("a population member without its performer is refused at import");
        assert!(
            error.contains("performed_by"),
            "only_first={only_first}: {error}"
        );
    }
}

/// CR 701.8a: a Destroy population moves objects no player performs, so its
/// members legitimately carry no performer, and the validation that requires
/// one of a ChangeZone population's members leaves them alone. The same
/// two-player Wrath of God save as above restores and plays to completion.
#[test]
fn a_destroy_population_member_without_a_performer_still_restores() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let plain = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let armored = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let felidar = umbra(&mut scenario, P1, "Felidar Umbra", FELIDAR_UMBRA);
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, hyena, armored);
    attach(&mut runner, felidar, armored);
    engine::game::layers::flush_layers(runner.state_mut());
    cast_until_decision(&mut runner, wrath);
    assert_eq!(asked_choice(&runner), (P1, armored));
    let mut saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the staged save serializes");
    let owner = staged_owner_json(&mut saved).expect("a staged owner is saved");
    for request in staged_member_requests_json(owner) {
        assert!(
            request.get("performed_by").is_none(),
            "reach guard: a Destroy population's members record no performer"
        );
    }
    let mut restored = restore_wire(saved).expect("a performer-less Destroy population restores");
    choose_source(&mut restored, hyena);
    finish(&mut restored);
    assert_eq!(zone(&restored, plain), Zone::Graveyard);
}

const PRAETORS_COUNSEL: &str = "Return all cards from your graveyard to your hand. Exile Praetor's Counsel. You have no maximum hand size for the rest of the game.";

/// CR 400.3 + CR 108.3: in Dandân (`EntryOwnership::ActorOwns`) the
/// graveyard is shared, so Praetor's Counsel ("Return all cards from your
/// graveyard to your hand") takes P1's two cards into P0's hand and they become
/// P0's. The mass return is a staged population (two members), whose requests
/// must carry the instruction's controller as the ownership actor, apart from
/// the performer; the single-member path and the former serial sweep did.
///
/// Revert sensitivity: a staged request without the ownership actor sends each
/// card to its owner's hand, P1's, still owned by P1.
#[test]
fn a_dandan_staged_mass_return_gives_the_caster_the_cards_it_takes() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::dandan(), 2, 11);
    scenario.at_phase(Phase::PreCombatMain);
    let counsel = zero_cost_spell(&mut scenario, "Praetor's Counsel", PRAETORS_COUNSEL);
    let cards: Vec<ObjectId> = (0..2)
        .map(|i| {
            scenario
                .add_spell_to_graveyard(P1, &format!("P1 Grave Spell {i}"), true)
                .id()
        })
        .collect();
    let mut runner = scenario.build();
    runner.cast(counsel).commit();
    for _ in 0..8 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes");
    }
    assert_eq!(
        zone(&runner, counsel),
        Zone::Exile,
        "reach guard: the printed spell resolved through its exile clause"
    );
    for card in cards {
        assert_eq!(zone(&runner, card), Zone::Hand, "{card:?}");
        assert!(
            runner.state().players[P0.0 as usize].hand.contains(&card),
            "the card is in the caster's hand"
        );
        assert_eq!(
            runner.state().objects[&card].owner,
            P0,
            "the Dandân caster owns the card they took into hand"
        );
    }
}

const REKNIT: &str = "Regenerate target permanent.";

/// CR 400.6 + CR 701.19a + CR 702.89a: Reknit's one decided regeneration
/// protects the simultaneously destroyed Aura even after armor applies.
#[test]
fn a_regenerated_aura_still_saves_its_host_after_restore() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bear_a = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let hyena_a = umbra(&mut scenario, P0, "Hyena Umbra", HYENA_UMBRA);
    let spider_a = umbra(&mut scenario, P0, "Spider Umbra", SPIDER_UMBRA);
    let bear_b = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let hyena_b = umbra(&mut scenario, P0, "Hyena Umbra", HYENA_UMBRA);
    let spider_b = umbra(&mut scenario, P0, "Spider Umbra", SPIDER_UMBRA);
    let reknit = scenario
        .add_spell_to_hand_from_oracle(P0, "Reknit", true, REKNIT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let vengeance = zero_cost_spell(&mut scenario, "Akroma's Vengeance", AKROMAS_VENGEANCE);
    let mut runner = scenario.build();
    attach(&mut runner, hyena_a, bear_a);
    attach(&mut runner, spider_a, bear_a);
    attach(&mut runner, hyena_b, bear_b);
    attach(&mut runner, spider_b, bear_b);
    engine::game::layers::flush_layers(runner.state_mut());

    runner.cast(reknit).target_object(hyena_a).resolve();
    cast_until_decision(&mut runner, vengeance);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![bear_a, bear_b],
        },
        "reach guard: P0 holds both Bears' armor choices"
    );
    select_decision(&mut runner, bear_a);
    assert_eq!(asked_choice(&runner), (P0, bear_a));
    choose_source(&mut runner, hyena_a);
    assert_eq!(
        asked_choice(&runner),
        (P0, bear_b),
        "reach guard: the second Bear parks the run after the first Aura regenerated"
    );
    round_trip(&mut runner);
    choose_source(&mut runner, hyena_b);
    finish(&mut runner);
    assert_eq!(zone(&runner, bear_a), Zone::Battlefield);
    assert_eq!(zone(&runner, bear_b), Zone::Battlefield);
    assert_eq!(zone(&runner, hyena_a), Zone::Battlefield);
    assert!(runner.state().objects[&hyena_a].tapped);
    assert_eq!(attached_to(&runner, hyena_a), Some(bear_a));
    assert!(!runner.state().objects[&hyena_a]
        .replacement_definitions
        .as_slice()
        .iter()
        .any(|replacement| replacement.shield_kind.is_shield() && !replacement.is_consumed));
    assert_eq!(zone(&runner, hyena_b), Zone::Graveyard);
}

/// CR 603.10a + CR 701.8a: Wrath of God's staged batch holds a logical
/// zone-change slot for each creature, and settlement records each pending slot
/// from the staged member carrying that incarnation. A save whose group names an
/// incarnation no staged member carries would present a prompt that can never
/// complete (the batch's completion requires every slot terminal), so checked
/// restore refuses it. The unmodified save, whose slots all have members and
/// which plays on to completion, is the control.
#[test]
fn checked_restore_rejects_a_pending_logical_slot_no_staged_member_can_settle() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let plain = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let armored = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let felidar = umbra(&mut scenario, P1, "Felidar Umbra", FELIDAR_UMBRA);
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, hyena, armored);
    attach(&mut runner, felidar, armored);
    engine::game::layers::flush_layers(runner.state_mut());
    cast_until_decision(&mut runner, wrath);
    assert_eq!(asked_choice(&runner), (P1, armored));
    let saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the staged save serializes");

    let mut control = restore_wire(saved.clone()).expect("the unmodified save restores");
    choose_source(&mut control, hyena);
    finish(&mut control);
    assert_eq!(zone(&control, plain), Zone::Graveyard);

    let mut orphaned = saved;
    let owner = staged_owner_json(&mut orphaned).expect("a staged owner is saved");
    let group = &mut owner["logical_zone_change_group"];
    let slot = group["prospective_battlefield_members"]
        .as_array()
        .expect("the group lists its members")
        .iter()
        .position(|candidate| candidate["identity"]["object_id"] == serde_json::json!(plain.0))
        .expect("the group announced the plain Bear");
    assert_eq!(
        group["terminal_outcomes"][slot]["type"], "pending",
        "reach guard: the plain Bear's slot is pending in the saved batch"
    );
    let identity = &mut group["prospective_battlefield_members"][slot]["identity"];
    let original_identity = identity.clone();
    identity["incarnation"] = serde_json::json!(99);
    let orphaned_identity = identity.clone();

    // Keep the group's departure observation consistent so validation reaches
    // the missing staged member, whose identity is still the original one.
    if let Some(snapshot) = group
        .get_mut("departure_combat")
        .and_then(serde_json::Value::as_array_mut)
        .and_then(|snapshots| {
            snapshots
                .iter_mut()
                .find(|snapshot| snapshot["identity"] == original_identity)
        })
    {
        snapshot["identity"] = orphaned_identity;
    }
    let error = restore_wire(orphaned)
        .err()
        .expect("a pending slot no staged member carries is refused at import");
    assert!(error.contains("no staged member to settle it"), "{error}");
}

const STORM_OF_SOULS: &str = "Return all creature cards from your graveyard to the battlefield. Each of them is a 1/1 Spirit with flying in addition to its other types. Exile Storm of Souls.";
const DROGSKOL_CAVALRY: &str = "Flying\nWhenever another Spirit you control enters, you gain 2 life.\n{3}{W}: Create a 1/1 white Spirit creature token with flying.";
const METALLIC_MIMIC: &str = "As this creature enters, choose a creature type.\nThis creature is the chosen type in addition to its other types.\nEach other creature you control of the chosen type enters with an additional +1/+1 counter on it.";

/// CR 611.2e + CR 603.10 + CR 603.6a + CR 101.4c: Storm of Souls
/// returns Hill Giant and Metallic Mimic in ONE event ("Each of them is a 1/1
/// Spirit with flying in addition to its other types"), a population this PR
/// stages; the Mimic's "As this creature enters, choose a creature type" parks
/// it. Two behaviours must meet here. The rider applies with the entry to every
/// member that moved, also after the pause (the staged completion publishes the
/// arrivals the following instruction reads, CR 608.2c). And Drogskol Cavalry,
/// "Whenever another Spirit you control enters", sees each entrant as the Spirit
/// it enters as: the population hands its entry occurrences to the post-action
/// collector (the rider's effect exists then) instead of checking them at its
/// own completion (#10806).
///
/// Revert sensitivity: without the settled-arrival publication the Giant is no
/// Spirit; with the owner collector (no hand-off) Cavalry sees no Spirit enter
/// and P0 gains nothing.
#[test]
fn a_staged_population_applies_the_with_entry_rider_and_its_observers_see_it() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cavalry = scenario
        .add_creature_from_oracle(P0, "Drogskol Cavalry", 4, 4, DROGSKOL_CAVALRY)
        .with_subtypes(vec!["Spirit", "Knight"])
        .id();
    let giant = scenario
        .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
        .with_subtypes(vec!["Giant"])
        .id();
    let mimic = scenario
        .add_creature_to_graveyard(P0, "Metallic Mimic", 2, 1)
        .as_artifact_creature()
        .with_subtypes(vec!["Shapeshifter"])
        .from_oracle_text(METALLIC_MIMIC)
        .id();
    let storm = scenario
        .add_spell_to_hand_from_oracle(P0, "Storm of Souls", false, STORM_OF_SOULS)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let life_before = runner.state().players[P0.0 as usize].life;

    runner.cast(storm).commit();
    let mut paused_on_the_mimic = false;
    for _ in 0..24 {
        match runner.state().waiting_for.clone() {
            WaitingFor::NamedChoice { .. } => {
                paused_on_the_mimic = true;
                runner
                    .act(GameAction::ChooseOption {
                        choice: "Spirit".to_string(),
                    })
                    .expect("the Mimic names Spirit");
            }
            WaitingFor::ReplacementChoice { .. } => {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("the replacement is chosen");
            }
            WaitingFor::ReplacementDecisionOrder { objects, .. } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![objects[0]],
                    })
                    .expect("the first held decision is made first");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes while the stack is not empty");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    assert!(
        paused_on_the_mimic,
        "reach guard: the Mimic's as-enters choice parked the staged population"
    );
    assert_eq!(zone(&runner, giant), Zone::Battlefield);
    assert_eq!(zone(&runner, mimic), Zone::Battlefield);
    assert_eq!(
        zone(&runner, storm),
        Zone::Exile,
        "the spell's last clause ran"
    );
    for entrant in [giant, mimic] {
        assert!(
            runner.state().objects[&entrant]
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Spirit"),
            "{entrant:?} enters as a Spirit"
        );
    }
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        life_before + 4,
        "Drogskol Cavalry ({cavalry:?}) saw both Spirits enter"
    );
}

const GLIMPSE_THE_UNTHINKABLE: &str = "Target player mills ten cards.";
const DRYAD_MILITANT: &str = "({G/W} can be paid with either {G} or {W}.)\nIf an instant or sorcery card would be put into a graveyard from anywhere, exile it instead.";

/// CR 400.2 + CR 401.2 + CR 616.1: P0 controls Rest in Peace and Dryad Militant
/// and casts Glimpse the Unthinkable ("Target player mills ten cards.") at P1.
/// Only P1's two instant/sorcery cards have competing replacements (Rest in
/// Peace and Dryad Militant), so their owner is asked the order of those two
/// decisions before anything is delivered. The prompt names exactly the hidden
/// library cards that are instants or sorceries, so a viewer who may not see P1's
/// library must not receive them, nor how many there are (the ten cards' faces
/// are hidden until they leave the library). The chooser still gets real ids and
/// can answer; a public battlefield population (Wrath of God) stays usable by
/// every viewer.
#[test]
fn the_replacement_order_prompt_withholds_hidden_library_cards_from_other_viewers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    use engine::types::events::GameEvent;
    use engine::types::game_state::ReplacementChoiceKind;
    let rip = scenario
        .add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE)
        .id();
    let dryad = scenario
        .add_creature_from_oracle(P0, "Dryad Militant", 2, 1, DRYAD_MILITANT)
        .id();
    let mut library: Vec<ObjectId> = Vec::new();
    for _ in 0..8 {
        library.push(scenario.add_land_to_library_top(P1, "Forest").id());
    }
    let spells: Vec<ObjectId> = ["Shock", "Lightning Bolt"]
        .into_iter()
        .map(|name| scenario.add_spell_to_library_top(P1, name, true).id())
        .collect();
    library.extend(spells.iter().copied());
    let glimpse = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Glimpse the Unthinkable",
            false,
            GLIMPSE_THE_UNTHINKABLE,
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let (events, work) = engine::game::replacement::measure_replacement_work(|| {
        let mut events = runner
            .cast(glimpse)
            .target_player(P1)
            .commit()
            .events()
            .to_vec();
        for _ in 0..8 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            events.extend(
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes")
                    .events,
            );
        }
        let WaitingFor::ReplacementDecisionOrder { player, objects } =
            runner.state().waiting_for.clone()
        else {
            panic!(
                "reach guard: the mill reaches the ordering prompt: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, P1, "the milled cards' owner orders their decisions");
        let mut held = objects.clone();
        held.sort();
        let mut expected = spells.clone();
        expected.sort();
        assert_eq!(
            held, expected,
            "reach guard: exactly the two spell cards hold decisions"
        );

        let ids_in = |waiting_for: &WaitingFor| match waiting_for {
            WaitingFor::ReplacementDecisionOrder { objects, .. } => objects.clone(),
            other => panic!("the prompt survives the projection: {other:?}"),
        };
        // The chooser keeps real ids and can answer.
        let chooser_view = engine::game::visibility::filter_state_for_viewer(runner.state(), P1);
        assert_eq!(ids_in(&chooser_view.waiting_for).len(), 2);
        // The opponent and an unseated spectator learn neither which hidden cards
        // hold decisions nor how many.
        let opponent_view = engine::game::visibility::filter_state_for_viewer(runner.state(), P0);
        let spectator_view =
            engine::game::visibility::filter_state_for_unseated_viewer(runner.state());
        for (who, view) in [("opponent", &opponent_view), ("spectator", &spectator_view)] {
            assert!(
                ids_in(&view.waiting_for).is_empty(),
                "{who} receives hidden library ids: {:?}",
                view.waiting_for
            );
        }
        // The authorized player answers and both decisions complete.
        events.extend(
            runner
                .act(GameAction::SelectCards {
                    cards: vec![objects[0]],
                })
                .unwrap()
                .events,
        );
        for subject in objects {
            let WaitingFor::ReplacementChoice {
                player: P1,
                kind: ReplacementChoiceKind::Order,
                candidates,
                ..
            } = &runner.state().waiting_for
            else {
                panic!("required library-card redirect");
            };
            assert_eq!(
                runner
                    .state()
                    .pending_replacement
                    .as_ref()
                    .unwrap()
                    .proposed
                    .affected_object_id(),
                Some(subject)
            );
            assert_eq!(candidates.len(), 2);
            assert!(candidates
                .iter()
                .any(|candidate| candidate.source_id == dryad));
            let index = candidates
                .iter()
                .position(|candidate| candidate.source_id == rip)
                .unwrap();
            events.extend(
                runner
                    .act(GameAction::ChooseReplacement { index })
                    .unwrap()
                    .events,
            );
        }
        for _ in 0..16 {
            let action = match &runner.state().waiting_for {
                WaitingFor::ReplacementChoice {
                    player: P0,
                    kind: ReplacementChoiceKind::Order,
                    candidates,
                    ..
                } => {
                    assert_eq!(
                        runner
                            .state()
                            .pending_replacement
                            .as_ref()
                            .unwrap()
                            .proposed
                            .affected_object_id(),
                        Some(glimpse)
                    );
                    assert_eq!(candidates.len(), 2);
                    assert!(candidates
                        .iter()
                        .any(|candidate| candidate.source_id == dryad));
                    GameAction::ChooseReplacement {
                        index: candidates
                            .iter()
                            .position(|candidate| candidate.source_id == rip)
                            .unwrap(),
                    }
                }
                WaitingFor::Priority { .. }
                    if runner.state().stack.is_empty()
                        && runner.state().resolution_stack.is_empty() =>
                {
                    break
                }
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                other => panic!("unexpected mill completion {other:?}"),
            };
            events.extend(runner.act(action).unwrap().events);
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "the mill completes: {:?}",
            runner.state().waiting_for
        );
        events
    });
    assert_eq!(work.staged_zone_move_consults, 10);
    // Neither printed redirect changes the other held question's applicability.
    // The separate lib control reaches the actual held-reconsult counter.
    assert_eq!(work.staged_held_reconsults, 0);
    assert_eq!(
        [
            work.armor_admission_entries,
            work.reconciliation_entries,
            work.reconciliation_member_visits,
            work.destruction_index_builds,
            work.destruction_index_lookups
        ],
        [0; 5]
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::Milled { .. }))
            .count(),
        10
    );
    for id in library {
        assert_eq!(zone(&runner, id), Zone::Exile);
    }
    assert!(runner.state().stack.is_empty() && runner.state().resolution_stack.is_empty());
}

/// The public control: a battlefield population's ordering prompt names visible
/// permanents, which every viewer may see.
#[test]
fn the_replacement_order_prompt_keeps_public_battlefield_members_for_every_viewer() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let first_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let first_felidar = umbra(&mut scenario, P1, "Felidar Umbra", FELIDAR_UMBRA);
    let second = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let second_hyena = umbra(&mut scenario, P1, "Hyena Umbra", HYENA_UMBRA);
    let second_felidar = umbra(&mut scenario, P1, "Felidar Umbra", FELIDAR_UMBRA);
    let wrath = zero_cost_spell(&mut scenario, "Wrath of God", WRATH_OF_GOD);
    let mut runner = scenario.build();
    attach(&mut runner, first_hyena, first);
    attach(&mut runner, first_felidar, first);
    attach(&mut runner, second_hyena, second);
    attach(&mut runner, second_felidar, second);
    engine::game::layers::flush_layers(runner.state_mut());
    cast_until_decision(&mut runner, wrath);
    for view in [
        engine::game::visibility::filter_state_for_viewer(runner.state(), P0),
        engine::game::visibility::filter_state_for_unseated_viewer(runner.state()),
    ] {
        let WaitingFor::ReplacementDecisionOrder { objects, .. } = view.waiting_for else {
            panic!("the prompt survives the projection");
        };
        assert_eq!(objects, vec![first, second]);
    }
}

/// CR 400.6 + CR 614.5 + CR 603.7b: Arrogant Bloodlord's two combat
/// firings install separate end-of-combat destructions, not one population.
///
/// Complete Oracle, typed infrastructure (not a full-card parse claim):
/// "Whenever this creature blocks or becomes blocked by a creature with power
/// 1 or less, destroy this creature at end of combat."
#[test]
fn arrogant_bloodlords_second_end_of_combat_destruction_is_a_new_event() {
    use engine::types::ability::{
        AbilityDefinition, AbilityKind, Comparator, DelayedTriggerCondition, Effect, FilterProp,
        PtStat, PtValueScope, QuantityExpr, TargetFilter, TriggerDefinition, TypeFilter,
        TypedFilter,
    };
    use engine::types::events::GameEvent;
    use engine::types::triggers::TriggerMode;
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let trigger = TriggerDefinition::new(TriggerMode::BlocksOrBecomesBlocked)
        .valid_card(TargetFilter::SelfRef)
        .valid_target(TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 1 },
            }],
        }))
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase {
                    phase: Phase::EndCombat,
                },
                effect: Box::new(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::Destroy {
                        target: TargetFilter::SelfRef,
                        cant_regenerate: false,
                    },
                )),
                uses_tracked_set: false,
            },
        ));
    let bloodlord = s
        .add_creature(P0, "Arrogant Bloodlord", 4, 4)
        .with_trigger_definition(trigger)
        .id();
    let aura = umbra(&mut s, P0, "Hyena Umbra", HYENA_UMBRA);
    let alarm = s
        .add_spell_to_hand_from_oracle(
            P1,
            "Raise the Alarm",
            true,
            "Create two 1/1 white Soldier creature tokens.",
        )
        .id();
    let mut runner = s.build();
    attach(&mut runner, aura, bloodlord);
    engine::game::layers::flush_layers(runner.state_mut());
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.cast(alarm).resolve();
    let soldiers: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let o = &runner.state().objects[id];
            o.is_token && o.card_types.subtypes.iter().any(|s| s == "Soldier")
        })
        .collect();
    assert_eq!(soldiers.len(), 2);
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bloodlord, engine::game::combat::AttackTarget::Player(P1))])
        .unwrap();
    // CR 508.2 + CR 117.4 + CR 509.1: blockers follow the attackers'
    // priority window, not merely a phase label returned by the driver.
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player, .. } if player == P1
    ));
    runner
        .declare_blockers(&[(soldiers[0], bloodlord), (soldiers[1], bloodlord)])
        .unwrap();
    if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
        engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
    }
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|e| e.source_id == bloodlord)
            .count(),
        2
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        runner
            .state()
            .delayed_triggers
            .iter()
            .filter(|d| d.source_id == bloodlord)
            .count(),
        2
    );
    let incarnation = runner.state().objects[&bloodlord].incarnation;
    let mut events = vec![];
    for _ in 0..4 {
        events.extend(runner.combat_damage().events().iter().cloned());
        if runner.state().phase == Phase::EndCombat {
            break;
        }
        if let WaitingFor::AssignCombatDamage {
            total_damage,
            blockers,
            ..
        } = runner.state().waiting_for.clone()
        {
            assert_eq!(blockers.len(), 2);
            events.extend(
                runner
                    .act(GameAction::AssignCombatDamage {
                        mode: Default::default(),
                        assignments: vec![
                            (blockers[0].blocker_id, 1),
                            (blockers[1].blocker_id, total_damage - 1),
                        ],
                        trample_damage: 0,
                        controller_damage: 0,
                    })
                    .unwrap()
                    .events,
            );
        }
    }
    assert_eq!(runner.state().phase, Phase::EndCombat);
    if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
        engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
    }
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|e| e.source_id == bloodlord)
            .count(),
        2
    );
    for _ in 0..4 {
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
        if runner.state().objects[&aura].zone == Zone::Graveyard {
            break;
        }
    }
    let reports = |events: &[GameEvent], id| {
        events
            .iter()
            .filter(|e| {
                matches!(e,
        GameEvent::CreatureDestroyed { object_id, .. } if *object_id == id)
            })
            .count()
    };
    assert_eq!(reports(&events, aura), 1);
    assert_eq!(reports(&events, bloodlord), 0);
    assert_eq!(runner.state().objects[&bloodlord].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&bloodlord].incarnation, incarnation);
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|e| e.source_id == bloodlord)
            .count(),
        1
    );
    for _ in 0..4 {
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
        if runner.state().stack.is_empty() {
            break;
        }
    }
    assert_eq!(runner.state().objects[&bloodlord].zone, Zone::Graveyard);
    assert_eq!(reports(&events, bloodlord), 1);
    assert_eq!(reports(&events, aura), 1);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolution_stack.is_empty());
}

/// CR 701.17a: ordinary staged mill reaches replacement consultation without
/// doing any armor admission/reconciliation, at several small populations.
#[test]
fn ordinary_mill_has_no_destruction_reconciliation_work() {
    use engine::types::events::GameEvent;
    for n in [4, 8, 10] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE);
        let cards: Vec<_> = (0..n)
            .map(|_| s.add_card_to_library_top(P1, "Forest"))
            .collect();
        let glimpse = zero_cost_spell(&mut s, "Glimpse the Unthinkable", GLIMPSE_THE_UNTHINKABLE);
        let mut runner = s.build();
        let (outcome, work) = engine::game::replacement::measure_replacement_work(|| {
            runner.cast(glimpse).target_player(P1).resolve()
        });
        assert_eq!(work.staged_zone_move_consults, n as u64);
        assert_eq!(
            [
                work.staged_outer_consults,
                work.staged_inner_consults,
                work.armor_admission_entries,
                work.reconciliation_entries,
                work.reconciliation_member_visits,
                work.destruction_index_builds,
                work.destruction_index_lookups
            ],
            [0; 7]
        );
        assert_eq!(
            outcome
                .events()
                .iter()
                .filter(|event| matches!(event, GameEvent::Milled { .. }))
                .count(),
            n
        );
        for id in cards {
            assert_eq!(zone(&runner, id), Zone::Exile);
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().stack.is_empty() && runner.state().resolution_stack.is_empty());
    }
}

/// CR 702.89a + CR 400.6: two actual child admissions share one lazy index;
/// a checked restore cools that cache without changing the owner's decisions.
#[test]
fn armor_children_share_a_warm_index_and_restore_rebuilds_only_on_demand() {
    use engine::game::game_object::ObjectIncarnationRefExt;
    use engine::types::events::GameEvent;
    use engine::types::game_state::ReplacementChoiceKind;
    use engine::types::identifiers::ObjectIncarnationRef;
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE);
    let hosts = [
        s.add_creature(P1, "Grizzly Bears", 2, 2).id(),
        s.add_creature(P1, "Runeclaw Bear", 2, 2).id(),
    ];
    let auras = hosts.map(|host| {
        (
            host,
            umbra(&mut s, P1, "Hyena Umbra", HYENA_UMBRA),
            umbra(&mut s, P1, "Spider Umbra", SPIDER_UMBRA),
        )
    });
    let wrath = zero_cost_spell(&mut s, "Wrath of God", WRATH_OF_GOD);
    let mut runner = s.build();
    for (host, hyena, spider) in auras {
        attach(&mut runner, hyena, host);
        attach(&mut runner, spider, host);
    }
    engine::game::layers::flush_layers(runner.state_mut());
    let mut events = Vec::new();
    let ((), prelude) = engine::game::replacement::measure_replacement_work(|| {
        events.extend(runner.cast(wrath).commit().events().to_vec());
        for _ in 0..8 {
            match runner.state().waiting_for {
                WaitingFor::ReplacementDecisionOrder { .. } => break,
                WaitingFor::Priority { .. } => {
                    events.extend(runner.act(GameAction::PassPriority).unwrap().events)
                }
                ref other => panic!("expected host decision order, got {other:?}"),
            }
        }
        let WaitingFor::ReplacementDecisionOrder { player, objects } = &runner.state().waiting_for
        else {
            panic!("two hosts")
        };
        assert_eq!(*player, P1);
        assert_eq!(objects, &hosts);
        events.extend(
            runner
                .act(GameAction::SelectCards {
                    cards: vec![hosts[0]],
                })
                .unwrap()
                .events,
        );
    });
    assert!(prelude.staged_outer_consults > 0);
    assert_eq!(
        [
            prelude.armor_admission_entries,
            prelude.reconciliation_entries,
            prelude.reconciliation_member_visits,
            prelude.destruction_index_builds,
            prelude.destruction_index_lookups
        ],
        [0; 5]
    );
    let initial_population = runner
        .state()
        .active_batch_delivery()
        .unwrap()
        .staged
        .as_ref()
        .unwrap()
        .members
        .len() as u64;
    assert!(initial_population > 0);
    assert!(runner
        .state()
        .active_batch_delivery()
        .unwrap()
        .staged
        .as_ref()
        .unwrap()
        .destruction_member_index
        .is_none());
    let choose_armor = |runner: &GameRunner, host: ObjectId, chosen: ObjectId, other: ObjectId| {
        let WaitingFor::ReplacementChoice {
            player: P1,
            kind: ReplacementChoiceKind::Order,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("armor source order")
        };
        assert_eq!(
            runner
                .state()
                .pending_replacement
                .as_ref()
                .unwrap()
                .proposed
                .affected_object_id(),
            Some(host)
        );
        assert_eq!(candidates.len(), 2);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == other));
        candidates
            .iter()
            .position(|candidate| candidate.source_id == chosen)
            .unwrap()
    };
    let index = choose_armor(&runner, hosts[0], auras[0].1, auras[0].2);
    let (_, first) = engine::game::replacement::measure_replacement_work(|| {
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index })
                .unwrap()
                .events,
        );
    });
    assert_eq!(first.armor_admission_entries, 1);
    assert_eq!(first.reconciliation_entries, 1);
    assert_eq!(first.reconciliation_member_visits, initial_population);
    assert_eq!(first.destruction_index_builds, 1);
    assert!(first.destruction_index_lookups > 0);
    let staged = runner
        .state()
        .active_batch_delivery()
        .unwrap()
        .staged
        .as_ref()
        .unwrap();
    let identity = ObjectIncarnationRef::from_object(&runner.state().objects[&auras[0].1]);
    let slot = staged
        .members
        .iter()
        .position(|member| member.identity == identity)
        .unwrap();
    assert_eq!(
        staged
            .destruction_member_index
            .as_ref()
            .unwrap()
            .get(&identity),
        Some(&slot)
    );
    let saved =
        serde_json::to_string(&PersistedGameState::capture(runner.state().clone())).unwrap();
    assert!(!saved.contains("destruction_member_index"));
    let index = choose_armor(&runner, hosts[1], auras[1].1, auras[1].2);
    assert!(runner
        .state()
        .active_batch_delivery()
        .unwrap()
        .staged
        .as_ref()
        .unwrap()
        .destruction_member_index
        .is_some());
    let (_, second) = engine::game::replacement::measure_replacement_work(|| {
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index })
                .unwrap()
                .events,
        );
    });
    assert_eq!(second.armor_admission_entries, 1);
    assert_eq!(
        [
            second.reconciliation_entries,
            second.reconciliation_member_visits,
            second.destruction_index_builds
        ],
        [0; 3]
    );
    assert!(second.destruction_index_lookups > 0);
    assert_eq!(
        first.reconciliation_entries + second.reconciliation_entries,
        1
    );
    assert_eq!(
        first.reconciliation_member_visits + second.reconciliation_member_visits,
        initial_population
    );
    let (restored, restore_work) = engine::game::replacement::measure_replacement_work(|| {
        serde_json::from_str::<PersistedGameState>(&saved)
            .unwrap()
            .into_game_state()
            .unwrap()
    });
    assert_eq!(
        [
            restore_work.reconciliation_entries,
            restore_work.reconciliation_member_visits,
            restore_work.destruction_index_builds
        ],
        [0; 3]
    );
    let mut reopened = GameRunner::from_state(restored);
    let staged = reopened
        .state()
        .active_batch_delivery()
        .unwrap()
        .staged
        .as_ref()
        .unwrap();
    assert!(staged.destruction_member_index.is_none());
    let restored_population = staged.members.len() as u64;
    let index = choose_armor(&reopened, hosts[1], auras[1].1, auras[1].2);
    let (answer, cold) = engine::game::replacement::measure_replacement_work(|| {
        reopened
            .act(GameAction::ChooseReplacement { index })
            .unwrap()
    });
    assert_eq!(cold.armor_admission_entries, 1);
    assert_eq!(cold.reconciliation_entries, 1);
    assert_eq!(cold.reconciliation_member_visits, restored_population);
    assert_eq!(cold.destruction_index_builds, 1);
    assert!(cold.destruction_index_lookups > 0);
    for (runner, branch_events) in [(&runner, &events), (&reopened, &answer.events)] {
        for (host, chosen, unselected) in auras {
            assert_eq!(zone(runner, host), Zone::Battlefield);
            assert_eq!(zone(runner, chosen), Zone::Exile);
            assert_eq!(zone(runner, unselected), Zone::Battlefield);
            assert_eq!(branch_events.iter().filter(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, source_id: Some(source), .. } if *object_id == chosen && *source == wrath)).count(), 1);
            assert_eq!(branch_events.iter().filter(|event| matches!(event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Exile, .. } if *object_id == chosen)).count(), 1);
            assert!(!branch_events.iter().any(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == host)));
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().stack.is_empty() && runner.state().resolution_stack.is_empty());
        assert_eq!(branch_events.iter().filter(|event| matches!(event, GameEvent::EffectResolved { source_id, kind: engine::types::ability::EffectKind::DestroyAll, .. } if *source_id == wrath)).count(), 1);
    }
}

const LOYAL_SENTRY: &str =
    "When this creature blocks a creature, destroy that creature and this creature.";
const BLOOD_ARTIST: &str = "Whenever this creature or another creature dies, target player loses 1 life and you gain 1 life.";
const HULL_BREACH: &str = "Choose one —\n• Destroy target artifact.\n• Destroy target enchantment.\n• Destroy target artifact and target enchantment.";
const WHIP_OF_EREBOS: &str = "Creatures you control have lifelink.\n{2}{B}{B}, {T}: Return target creature card from your graveyard to the battlefield. It gains haste. Exile it at the beginning of the next end step. If it would leave the battlefield, exile it instead of putting it anywhere else. Activate only as a sorcery.";
const WELDING_JAR: &str = "Sacrifice this artifact: Regenerate target artifact.";
const JADE_MONOLITH: &str = "{1}: The next time a source of your choice would deal damage to target creature this turn, that source deals that damage to you instead.";
const GLORIOUS_ANTHEM: &str = "Creatures you control get +1/+1.";
const MAELSTROM_PULSE: &str = "Destroy target nonland permanent and all other permanents with the same name as that permanent.";
const VOLCANIC_OFFERING: &str = "Destroy target nonbasic land you don't control and target nonbasic land of an opponent's choice you don't control.\nVolcanic Offering deals 7 damage to target creature you don't control and 7 damage to target creature of an opponent's choice you don't control.";
const DECIMATE: &str = "Destroy target artifact, target creature, target enchantment, and target land. (You can't cast this spell unless you have legal choices for all its targets.)";
const TERRA_ETERNAL: &str = "All lands have indestructible.";

/// `player`'s Leyline of the Void and Dauthi Voidwalker, in that order. Each replaces a card
/// going to an opponent's graveyard, so that card's controller chooses between them.
fn add_two_exilers(scenario: &mut GameScenario, player: PlayerId) -> [ObjectId; 2] {
    let leyline = scenario
        .add_enchantment_from_oracle(player, "Leyline of the Void", LEYLINE_OF_THE_VOID)
        .id();
    let dauthi = scenario
        .add_creature_from_oracle(player, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER)
        .id();
    [leyline, dauthi]
}

/// Put every waiting trigger on the stack with `target` as its target. Returns who chose each
/// target.
fn aim_triggers(runner: &mut GameRunner, target: PlayerId) -> Vec<PlayerId> {
    let mut choosers = Vec::new();
    for _ in 0..16 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::TriggerTargetSelection { player, .. } => {
                choosers.push(player);
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(target)),
                }
            }
            _ => return choosers,
        };
        runner.act(action).expect("the trigger is announced");
    }
    panic!("the triggers never settled");
}

/// P0's Blood Artist attacks and P1's Loyal Sentry blocks it, with Leyline of the Void and
/// Dauthi Voidwalker controlled by `exilers`. Returns the runner at the first decision after
/// the block, then the Artist, the Sentry and the Voidwalker.
fn loyal_sentry_blocks_blood_artist(
    exilers: Option<PlayerId>,
) -> (GameRunner, [ObjectId; 2], Option<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let artist = scenario
        .add_creature_from_oracle(P0, "Blood Artist", 0, 1, BLOOD_ARTIST)
        .id();
    let sentry = scenario
        .add_creature_from_oracle(P1, "Loyal Sentry", 1, 1, LOYAL_SENTRY)
        .id();
    let dauthi = exilers.map(|player| add_two_exilers(&mut scenario, player)[1]);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(artist, AttackTarget::Player(P1))])
        .expect("Blood Artist can attack");
    pass_until_decision(&mut runner);
    runner
        .declare_blockers(&[(sentry, artist)])
        .expect("Loyal Sentry can block");
    assert_eq!(runner.state().stack.len(), 1, "the block trigger waits");
    pass_until_decision(&mut runner);
    (runner, [artist, sentry], dauthi)
}

/// CR 608.2f + CR 616.1 + CR 603.10a: Loyal Sentry destroys both creatures at once. The choice
/// of how one of them is exiled is made while both are on the battlefield, and Blood Artist
/// still sees the other one die. The exiled card didn't die (CR 700.4).
#[test]
fn loyal_sentry_and_blood_artist_leave_together_across_a_replacement_choice() {
    for exilers in [P1, P0] {
        let case = format!("exilers={exilers:?}");
        let (mut runner, [artist, sentry], dauthi) =
            loyal_sentry_blocks_blood_artist(Some(exilers));
        let dauthi = dauthi.expect("the Voidwalker is on the battlefield");
        let (chooser, exiled, dies) = if exilers == P1 {
            (P0, artist, sentry)
        } else {
            (P1, sentry, artist)
        };

        assert_eq!(asked_choice(&runner), (chooser, exiled), "{case}");
        let WaitingFor::ReplacementChoice { candidates, .. } = runner.state().waiting_for.clone()
        else {
            unreachable!()
        };
        assert_eq!(candidates.len(), 2, "{case}");
        assert_eq!(zone(&runner, artist), Zone::Battlefield, "{case}");
        assert_eq!(zone(&runner, sentry), Zone::Battlefield, "{case}");
        round_trip(&mut runner);
        // The second candidate, so a default answer can't pass for this one. Only Dauthi
        // Voidwalker adds a void counter.
        let picked = candidates[1].source_id;
        choose_source(&mut runner, picked);

        assert_eq!(zone(&runner, exiled), Zone::Exile, "{case}");
        assert_eq!(
            void_counters(&runner, exiled),
            u32::from(picked == dauthi),
            "{case}"
        );
        assert_eq!(zone(&runner, dies), Zone::Graveyard, "{case}");
        assert_eq!(aim_triggers(&mut runner, P1), [P0], "{case}");
        finish(&mut runner);
        assert_eq!((runner.life(P0), runner.life(P1)), (21, 19), "{case}");
    }
}

/// CR 608.2f + CR 603.10a: with nothing to choose, both creatures die at once and Blood Artist
/// sees both deaths.
#[test]
fn blood_artist_sees_itself_and_the_loyal_sentry_that_blocked_it_die() {
    let (mut runner, [artist, sentry], _) = loyal_sentry_blocks_blood_artist(None);

    assert_eq!(zone(&runner, artist), Zone::Graveyard);
    assert_eq!(zone(&runner, sentry), Zone::Graveyard);
    assert_eq!(aim_triggers(&mut runner, P1), [P0, P0]);
    finish(&mut runner);
    assert_eq!((runner.life(P0), runner.life(P1)), (22, 18));
}

/// CR 608.2f + CR 616.1: Hull Breach's third mode destroys both permanents at once, so their
/// controller makes both choices, in either order, before either permanent leaves.
#[test]
fn hull_breach_asks_both_choices_before_either_permanent_leaves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [leyline, dauthi] = add_two_exilers(&mut scenario, P0);
    let artifact = scenario
        .add_artifact_from_oracle(P1, "Jade Monolith", JADE_MONOLITH)
        .id();
    let enchantment = scenario
        .add_enchantment_from_oracle(P1, "Glorious Anthem", GLORIOUS_ANTHEM)
        .id();
    let breach = zero_cost_spell(&mut scenario, "Hull Breach", HULL_BREACH);
    let mut runner = scenario.build();

    runner
        .cast(breach)
        .modes(&[2])
        .target_objects(&[artifact, enchantment])
        .commit();
    pass_until_decision(&mut runner);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P1,
            objects: vec![artifact, enchantment],
        }
    );
    select_decision(&mut runner, enchantment);
    for (asked, source) in [(enchantment, dauthi), (artifact, leyline)] {
        assert_eq!(asked_choice(&runner), (P1, asked));
        assert_eq!(zone(&runner, artifact), Zone::Battlefield);
        assert_eq!(zone(&runner, enchantment), Zone::Battlefield);
        round_trip(&mut runner);
        choose_source(&mut runner, source);
    }
    finish(&mut runner);

    assert_eq!(zone(&runner, artifact), Zone::Exile);
    assert_eq!(void_counters(&runner, artifact), 0);
    assert_eq!(zone(&runner, enchantment), Zone::Exile);
    assert_eq!(void_counters(&runner, enchantment), 1);
    assert_eq!(zone(&runner, breach), Zone::Graveyard);
}

/// CR 115.3 + CR 608.2f + CR 701.19a: Whip of Erebos is both the target artifact and the
/// target enchantment. It is destroyed once, so one regeneration saves it.
#[test]
fn hull_breach_destroys_a_permanent_that_fills_both_slots_once() {
    for regenerate in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let whip = scenario
            .add_enchantment_from_oracle(P1, "Whip of Erebos", WHIP_OF_EREBOS)
            .as_legendary()
            .as_artifact()
            .id();
        let jar = scenario
            .add_artifact_from_oracle(P1, "Welding Jar", WELDING_JAR)
            .id();
        let breach = zero_cost_spell(&mut scenario, "Hull Breach", HULL_BREACH);
        let mut runner = scenario.build();

        runner
            .cast(breach)
            .modes(&[2])
            .target_objects(&[whip, whip])
            .commit();
        assert!(!runner.state().objects[&whip].tapped);
        if regenerate {
            runner
                .act(GameAction::PassPriority)
                .expect("P0 passes priority");
            assert_eq!(zone(&runner, breach), Zone::Stack);
            // Resolves Welding Jar's ability, then the spell below it.
            runner.activate(jar, 0).target_object(whip).resolve();
            assert_eq!(zone(&runner, jar), Zone::Graveyard);
        }
        finish(&mut runner);

        assert_eq!(zone(&runner, breach), Zone::Graveyard);
        if regenerate {
            assert_eq!(zone(&runner, whip), Zone::Battlefield);
            assert!(runner.state().objects[&whip].tapped);
        } else {
            assert_eq!(zone(&runner, whip), Zone::Graveyard);
        }
    }
}

/// CR 608.2f + CR 603.10a: the target and "all other permanents with the same name" are
/// destroyed at once, so each Blood Artist sees both die.
#[test]
fn maelstrom_pulse_destroys_same_named_blood_artists_together() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let artists = [(); 2].map(|()| {
        scenario
            .add_creature_from_oracle(P1, "Blood Artist", 0, 1, BLOOD_ARTIST)
            .id()
    });
    let pulse = zero_cost_spell(&mut scenario, "Maelstrom Pulse", MAELSTROM_PULSE);
    let mut runner = scenario.build();

    runner.cast(pulse).target_object(artists[0]).commit();
    pass_until_decision(&mut runner);
    for artist in artists {
        assert_eq!(zone(&runner, artist), Zone::Graveyard);
    }
    assert_eq!(aim_triggers(&mut runner, P0), [P1; 4]);
    finish(&mut runner);
    assert_eq!((runner.life(P0), runner.life(P1)), (16, 24));
}

/// CR 608.2c + CR 608.2f + CR 616.1: Volcanic Offering's two lands wait for both choices, and
/// the damage that follows is dealt once, after the lands are gone.
#[test]
fn volcanic_offering_deals_its_damage_once_after_both_land_choices() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [leyline, dauthi] = add_two_exilers(&mut scenario, P0);
    let lands = ["Wasteland", "Strip Mine"].map(|name| scenario.add_land(P1, name).id());
    let creatures = ["Creature A", "Creature B"].map(|name| {
        // Toughness 8 survives the damage.
        scenario.add_creature(P1, name, 8, 8).id()
    });
    let offering = scenario
        .add_spell_to_hand_from_oracle(P0, "Volcanic Offering", true, VOLCANIC_OFFERING)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&offering].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: offering,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Volcanic Offering can be cast");
    for (announcer, target) in [
        (P0, lands[0]),
        (P1, lands[1]),
        (P0, creatures[0]),
        (P1, creatures[1]),
    ] {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player, .. } if player == announcer
        ));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("the target is legal");
    }
    pass_until_decision(&mut runner);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P1,
            objects: lands.to_vec(),
        }
    );
    select_decision(&mut runner, lands[0]);

    let mut events = Vec::new();
    for (asked, source) in [(lands[0], dauthi), (lands[1], leyline)] {
        assert_eq!(asked_choice(&runner), (P1, asked));
        for land in lands {
            assert_eq!(zone(&runner, land), Zone::Battlefield);
        }
        round_trip(&mut runner);
        let index = candidate_index(&runner, source);
        let answer = runner
            .act(GameAction::ChooseReplacement { index })
            .expect("the chooser answers");
        events.extend(answer.events);
    }
    events.extend(advance_until_stack_empty_and_collect_events(&mut runner));
    finish(&mut runner);

    for land in lands {
        assert_eq!(zone(&runner, land), Zone::Exile);
    }
    for creature in creatures {
        assert_damage_dealt(&events, offering, TargetRef::Object(creature), 7, false);
        let marked = runner.state().objects[&creature].damage_marked(Reader::Outside);
        assert_eq!(marked, 7);
    }
    assert_eq!(zone(&runner, offering), Zone::Graveyard);
}

/// CR 608.2f + CR 702.12b: Decimate destroys all four targets at once. Terra Eternal is still
/// on the battlefield when the land is checked, so the land is indestructible.
#[test]
fn decimate_checks_indestructible_for_the_whole_list_at_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let artifact = scenario
        .add_artifact_from_oracle(P1, "Jade Monolith", JADE_MONOLITH)
        .id();
    let creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let terra = scenario
        .add_enchantment_from_oracle(P1, "Terra Eternal", TERRA_ETERNAL)
        .id();
    let land = scenario.add_basic_land(P1, ManaColor::Green);
    let decimate = zero_cost_spell(&mut scenario, "Decimate", DECIMATE);
    let mut runner = scenario.build();
    engine::game::layers::flush_layers(runner.state_mut());
    assert!(runner.state().objects[&land].has_keyword(&Keyword::Indestructible));

    runner
        .cast(decimate)
        .target_objects(&[artifact, creature, terra, land])
        .commit();
    finish(&mut runner);

    for destroyed in [artifact, creature, terra] {
        assert_eq!(zone(&runner, destroyed), Zone::Graveyard);
    }
    assert_eq!(zone(&runner, land), Zone::Battlefield);
    assert_eq!(zone(&runner, decimate), Zone::Graveyard);
}
