//! "As an additional cost to cast this spell, waterbend {X}" with a number of
//! targets that depends on X (phase-rs/phase#12864).
//!
//! CR 107.3a + CR 601.2b: X is announced while casting, then CR 601.2c chooses
//! that many targets, then CR 601.2f totals the cost and CR 601.2h pays it.
//! CR 701.67a: each generic mana of a waterbend cost may be paid by tapping an
//! untapped artifact or creature its controller controls.
//!
//! Verbatim Oracle text (MTGJSON 5.3.0+20261004), reminder text left out.

use engine::ai_support::legal_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, ConvokeMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::TargetRef;

const RESTORATION: &str = "As an additional cost to cast this spell, waterbend {X}.\nExile X target creatures you control. Return those cards to the battlefield under their owner's control at the beginning of the next end step.";
const VISIONS: &str = "As an additional cost to cast this spell, waterbend {X}.\nExile X target creature cards from graveyards. For each creature card exiled this way, create a token that's a copy of it. At the beginning of your next end step, sacrifice those tokens.";
const WAVE: &str = "As an additional cost to cast this spell, waterbend {X}.\nTap up to X target creatures, then distribute three stun counters among any number of tapped creatures your opponents control.";
const WAND: &str = "This artifact enters tapped.\n{T}: Add {W}.\n{T}: The next spell you cast this turn has convoke.";
const P2: PlayerId = PlayerId(2);

fn mana_cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

/// {U}{U} plus `generic`, Restoration's and Crashing Wave's total for X = `generic`.
fn blue_total(generic: u32) -> ManaCost {
    mana_cost(&[ManaCostShard::Blue, ManaCostShard::Blue], generic)
}

fn spell(
    scenario: &mut GameScenario,
    name: &str,
    is_instant: bool,
    cost: ManaCost,
    oracle: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand(P0, name, is_instant)
        .with_mana_cost(cost)
        .from_oracle_text_with_keywords(&["Waterbend"], oracle)
        .id()
}

fn restoration(scenario: &mut GameScenario) -> ObjectId {
    spell(
        scenario,
        "Waterbender's Restoration",
        true,
        blue_total(0),
        RESTORATION,
    )
}

fn main_phase(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn lands(scenario: &mut GameScenario, color: ManaColor, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|_| scenario.add_basic_land(P0, color))
        .collect()
}

fn bears(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.add_creature(player, "Grizzly Bears", 2, 2).id()
}

fn cast_action(runner: &GameRunner, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn offers_cast(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

/// The offered X range and cost previews of the live X announcement.
fn x_prompt(runner: &GameRunner) -> (u32, u32, Vec<(u32, ManaCost)>) {
    match &runner.state().waiting_for {
        WaitingFor::ChooseXValue {
            min,
            max,
            x_cost_previews,
            ..
        } => (*min, *max, x_cost_previews.clone()),
        other => panic!("the cast must announce X, got {other:?}"),
    }
}

/// Starts casting `spell` and announces `x`.
fn cast_with_x(runner: &mut GameRunner, spell: ObjectId, x: u32) {
    let action = cast_action(runner, spell);
    runner.act(action).expect("begin the cast");
    x_prompt(runner);
    runner
        .act(GameAction::ChooseX { value: x })
        .expect("announce X");
}

fn target_slot_count(runner: &GameRunner) -> usize {
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => target_slots.len(),
        other => panic!("targets must be chosen after X, got {other:?}"),
    }
}

fn choose_targets(runner: &mut GameRunner, targets: &[ObjectId]) {
    runner
        .act(GameAction::SelectTargets {
            targets: targets.iter().map(|&id| TargetRef::Object(id)).collect(),
        })
        .expect("choose the targets");
}

fn assert_waterbend_payment(runner: &GameRunner) {
    match &runner.state().waiting_for {
        WaitingFor::ManaPayment { convoke_mode, .. } => {
            assert_eq!(*convoke_mode, Some(ConvokeMode::Waterbend));
        }
        other => panic!("payment must open in Waterbend mode, got {other:?}"),
    }
}

fn waterbend_tap(runner: &mut GameRunner, permanent: ObjectId) {
    runner
        .act(GameAction::TapForConvoke {
            object_id: permanent,
            mana_type: ManaType::Colorless,
        })
        .expect("the waterbend tap must be accepted");
}

/// Pays the rest with mana, if the payment window is still open.
fn finish_payment(runner: &mut GameRunner) {
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("finish the payment");
    }
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

struct RestorationBoard {
    runner: GameRunner,
    spell: ObjectId,
    islands: Vec<ObjectId>,
    bears: ObjectId,
    giant: ObjectId,
    bystander: ObjectId,
}

/// Three players. P0 controls Grizzly Bears and a Hill Giant that P1 owns.
fn restoration_board() -> RestorationBoard {
    let mut scenario = main_phase(3);
    let spell = restoration(&mut scenario);
    let islands = lands(&mut scenario, ManaColor::Blue, 2);
    let bears = bears(&mut scenario, P0);
    let giant = scenario
        .add_creature(P1, "Hill Giant", 3, 3)
        .controlled_by(P0)
        .id();
    let bystander = scenario.add_vanilla(P2, 1, 1);
    RestorationBoard {
        runner: scenario.build(),
        spell,
        islands,
        bears,
        giant,
        bystander,
    }
}

#[test]
fn restoration_announces_x_then_targets_then_waterbends() {
    let RestorationBoard {
        mut runner,
        spell,
        islands,
        bears,
        giant,
        bystander,
    } = restoration_board();
    assert!(offers_cast(&runner, spell));

    cast_with_x(&mut runner, spell, 2);
    assert_eq!(target_slot_count(&runner), 2);
    choose_targets(&mut runner, &[bears, giant]);
    assert_waterbend_payment(&runner);
    waterbend_tap(&mut runner, bears);
    waterbend_tap(&mut runner, giant);
    finish_payment(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(islands.iter().all(|&id| tapped(&runner, id)));

    runner.advance_until_stack_empty();
    assert_eq!(zone(&runner, bears), Zone::Exile);
    assert_eq!(zone(&runner, giant), Zone::Exile);
    assert_eq!(zone(&runner, bystander), Zone::Battlefield);

    runner.advance_to_end_step();
    runner.advance_until_stack_empty();
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
    assert_eq!(runner.state().objects[&bears].controller, P0);
    assert_eq!(zone(&runner, giant), Zone::Battlefield);
    assert_eq!(runner.state().objects[&giant].controller, P1);
    assert_eq!(runner.state().objects[&bystander].controller, P2);
}

#[test]
fn restoration_with_x_zero_has_no_targets() {
    let mut scenario = main_phase(2);
    let spell = restoration(&mut scenario);
    let islands = lands(&mut scenario, ManaColor::Blue, 2);
    let bears = bears(&mut scenario, P0);
    let mut runner = scenario.build();

    cast_with_x(&mut runner, spell, 0);
    finish_payment(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);
    let ability = runner.state().stack[0].ability().expect("a spell ability");
    assert!(ability.targets.is_empty());
    assert!(islands.iter().all(|&id| tapped(&runner, id)));
    assert!(!tapped(&runner, bears));

    runner.advance_until_stack_empty();
    assert_eq!(zone(&runner, spell), Zone::Graveyard);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
}

#[test]
fn restoration_x_cap_counts_mana_abilities_and_waterbend_taps_once() {
    let mut scenario = main_phase(2);
    let spell = restoration(&mut scenario);
    lands(&mut scenario, ManaColor::Blue, 2);
    scenario.add_artifact_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.");
    scenario.add_creature_from_oracle(P0, "Llanowar Elves", 1, 1, "{T}: Add {G}.");
    bears(&mut scenario, P0);
    let mut runner = scenario.build();

    let action = cast_action(&runner, spell);
    runner.act(action).expect("begin the cast");
    let (min, max, previews) = x_prompt(&runner);
    assert_eq!((min, max), (0, 4));
    assert_eq!(previews.first(), Some(&(0, blue_total(0))));
    assert_eq!(previews.last(), Some(&(4, blue_total(4))));

    assert!(runner.act(GameAction::ChooseX { value: 5 }).is_err());
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("X = 1 at the same prompt");
    assert_eq!(target_slot_count(&runner), 1);
}

#[test]
fn restoration_x_cap_uses_waterbend_over_a_granted_convoke() {
    let mut scenario = main_phase(2);
    let spell = restoration(&mut scenario);
    lands(&mut scenario, ManaColor::Blue, 2);
    let bears = bears(&mut scenario, P0);
    let relic = scenario
        .add_artifact_from_oracle(
            P0,
            "Darksteel Relic",
            "Indestructible (Effects that say \"destroy\" don't destroy this artifact.)",
        )
        .id();
    let wand = scenario
        .add_artifact_from_oracle(P0, "Wand of the Worldsoul", WAND)
        .id();
    let mut runner = scenario.build();
    runner.activate(wand, 1).resolve();
    assert!(tapped(&runner, wand), "reach: the Wand was activated");

    let action = cast_action(&runner, spell);
    runner.act(action).expect("begin the cast");
    assert_eq!(x_prompt(&runner).1, 2);
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("announce X");
    // One legal target, so it is chosen without a prompt.
    assert_waterbend_payment(&runner);
    waterbend_tap(&mut runner, relic);
    finish_payment(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(tapped(&runner, relic));
    assert!(!tapped(&runner, bears));
}

#[test]
fn restoration_x_cap_and_previews_include_a_cost_reduction() {
    let mut scenario = main_phase(2);
    let spell = restoration(&mut scenario);
    lands(&mut scenario, ManaColor::Blue, 2);
    scenario.add_creature_from_oracle(
        P0,
        "Goblin Electromancer",
        2,
        2,
        "Instant and sorcery spells you cast cost {1} less to cast.",
    );
    let mut runner = scenario.build();

    let action = cast_action(&runner, spell);
    runner.act(action).expect("begin the cast");
    let (_, max, previews) = x_prompt(&runner);
    assert_eq!(max, 2);
    assert_eq!(previews.last(), Some(&(2, blue_total(1))));
}

/// Casts Crashing Wave with X = 2 on the opponents' creatures named by `targets`.
fn cast_wave(target_count: usize) {
    let mut scenario = main_phase(3);
    let spell = spell(&mut scenario, "Crashing Wave", false, blue_total(0), WAVE);
    lands(&mut scenario, ManaColor::Blue, 2);
    let helpers = [bears(&mut scenario, P0), bears(&mut scenario, P0)];
    let opposing = [bears(&mut scenario, P1), bears(&mut scenario, P2)];
    let mut runner = scenario.build();

    cast_with_x(&mut runner, spell, 2);
    assert_eq!(target_slot_count(&runner), 2);
    // An "up to" slot left empty is declined by naming fewer targets.
    choose_targets(&mut runner, &opposing[..target_count]);
    assert_waterbend_payment(&runner);
    for helper in helpers {
        waterbend_tap(&mut runner, helper);
    }
    finish_payment(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);

    runner.advance_until_stack_empty();
    assert_eq!(zone(&runner, spell), Zone::Graveyard);
    for (index, &creature) in opposing.iter().enumerate() {
        assert_eq!(tapped(&runner, creature), index < target_count);
    }
}

#[test]
fn crashing_wave_taps_up_to_x_targets() {
    cast_wave(2);
    cast_wave(1);
}

#[test]
fn foggy_swamp_visions_charges_x_once() {
    let mut scenario = main_phase(3);
    let spell = spell(
        &mut scenario,
        "Foggy Swamp Visions",
        false,
        mana_cost(&[ManaCostShard::Black, ManaCostShard::Black], 1),
        VISIONS,
    );
    let swamps = lands(&mut scenario, ManaColor::Black, 3);
    let bears = bears(&mut scenario, P0);
    let giants = [P1, P2].map(|player| {
        scenario
            .add_creature_to_graveyard(player, "Hill Giant", 3, 3)
            .id()
    });
    let mut runner = scenario.build();

    cast_with_x(&mut runner, spell, 1);
    assert_eq!(target_slot_count(&runner), 1);
    choose_targets(&mut runner, &[giants[1]]);
    assert_waterbend_payment(&runner);
    waterbend_tap(&mut runner, bears);
    finish_payment(&mut runner);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(swamps.iter().all(|&id| tapped(&runner, id)));

    runner.advance_until_stack_empty();
    assert_eq!(zone(&runner, giants[0]), Zone::Graveyard);
    assert_eq!(zone(&runner, giants[1]), Zone::Exile);
    let tokens = runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|object| object.is_token && object.name == "Hill Giant")
        .filter(|object| object.controller == P0)
        .count();
    assert_eq!(tokens, 1);
}

#[test]
fn cancelling_at_payment_returns_the_spell_and_the_waterbend_tap() {
    let RestorationBoard {
        mut runner,
        spell,
        islands,
        bears,
        giant,
        ..
    } = restoration_board();

    cast_with_x(&mut runner, spell, 2);
    choose_targets(&mut runner, &[bears, giant]);
    assert_waterbend_payment(&runner);
    waterbend_tap(&mut runner, bears);
    assert!(tapped(&runner, bears));

    runner.act(GameAction::CancelCast).expect("cancel the cast");
    assert_eq!(zone(&runner, spell), Zone::Hand);
    assert!(!tapped(&runner, bears));
    assert!(islands.iter().all(|&id| !tapped(&runner, id)));
    assert!(runner.state().pending_cast.is_none());
    assert!(runner.state().stack.is_empty());
}
