//! Closes #7850; refs #10060.
//!
//! CR 608.2c + CR 115.10a: an "instead" clause whose subject is the parent
//! instruction's referent through a qualified filter ("return that card from
//! your graveyard …", "that player sacrifices …") declares no target of its
//! own. When its condition is met it replaces the earlier instruction and acts
//! on the target the spell already announced (CR 601.2c), re-checked at
//! resolution (CR 608.2b).
//!
//! To the Slaughter's delirium branch is asserted for the creature half only:
//! the compound "a creature and a planeswalker" sacrifice is a separate parser
//! gap, deferred to a later phase (the card stays unsupported).

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const STITCH_TOGETHER: &str = "Return target creature card from your graveyard to your hand.\n\
Threshold \u{2014} Return that card from your graveyard to the battlefield instead if there are \
seven or more cards in your graveyard.";

const DISPENSE_JUSTICE: &str = "Target player sacrifices an attacking creature of their choice.\n\
Metalcraft \u{2014} That player sacrifices two attacking creatures of their choice instead if you \
control three or more artifacts.";

const TO_THE_SLAUGHTER: &str =
    "Target player sacrifices a creature or planeswalker of their choice.\n\
Delirium \u{2014} If there are four or more card types among cards in your graveyard, instead that \
player sacrifices a creature and a planeswalker of their choice.";

const EPICENTER: &str = "Target player sacrifices a land of their choice.\n\
Threshold \u{2014} Each player sacrifices all lands they control instead if there are seven or \
more cards in your graveyard.";

const CREMATE: &str = "Exile target card from a graveyard.\nDraw a card.";

fn zone(state: &GameState, object: ObjectId) -> Zone {
    state.objects[&object].zone
}

/// How each resolution of the stack entry `entry` was reported.
fn stack_outcomes(events: &[GameEvent], entry: ObjectId) -> Vec<StackResolutionOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::StackResolved { object_id, outcome } if *object_id == entry => {
                Some(*outcome)
            }
            _ => None,
        })
        .collect()
}

/// Completion boundary: the stack is empty and a player holds priority.
fn assert_settled(state: &GameState) {
    assert!(
        state.stack.is_empty(),
        "stack must be empty: {:?}",
        state.stack
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "resolution must settle at priority, got {:?}",
        state.waiting_for
    );
}

/// P0 casts Stitch Together at a creature card in its graveyard. The graveyard
/// holds the target, `other_creatures` further creature cards, and
/// `filler` generic cards. Returns the runner, the spell, the target and the
/// other creature cards.
fn stitch_scenario(
    other_creatures: usize,
    filler: usize,
) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Stitch Together", false, STITCH_TOGETHER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let others: Vec<ObjectId> = (0..other_creatures)
        .map(|index| {
            scenario
                .add_creature_to_graveyard(P0, &format!("Other Corpse {index}"), 2, 2)
                .id()
        })
        .collect();
    let target = scenario
        .add_creature_to_graveyard(P0, "Target Corpse", 3, 3)
        .id();
    let names: Vec<String> = (0..filler).map(|index| format!("Filler {index}")).collect();
    let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
    scenario.with_graveyard(P0, &name_refs);
    (scenario.build(), spell, target, others)
}

/// A1: exactly seven cards in the graveyard (the target among them) meets
/// threshold, so the card returns to the battlefield instead of to hand.
#[test]
fn stitch_together_with_threshold_returns_target_to_battlefield() {
    let (mut runner, spell, target, _) = stitch_scenario(0, 6);
    assert_eq!(runner.state().players[0].graveyard.len(), 7);

    let outcome = runner.cast(spell).target_object(target).resolve();

    assert_eq!(
        outcome.zone_of(target),
        Zone::Battlefield,
        "threshold met: the targeted card returns to the battlefield instead"
    );
    assert!(
        !outcome.state().players[0].hand.contains(&target),
        "the replaced instruction must not also put the card into hand"
    );
    assert_settled(outcome.state());
}

/// A2: with a second creature card in the graveyard, only the announced target
/// moves; the override makes no fresh resolution-time pick.
#[test]
fn stitch_together_with_threshold_moves_only_the_announced_target() {
    let (mut runner, spell, target, others) = stitch_scenario(1, 6);
    assert_eq!(runner.state().players[0].graveyard.len(), 8);
    let other = others[0];

    let outcome = runner.cast(spell).target_object(target).resolve();

    assert_eq!(outcome.zone_of(target), Zone::Battlefield);
    assert_eq!(
        outcome.zone_of(other),
        Zone::Graveyard,
        "the untargeted creature card must stay in the graveyard"
    );
    assert_settled(outcome.state());
}

/// A3: six cards (target included) is one short of threshold, so the base
/// instruction returns the card to hand.
#[test]
fn stitch_together_with_six_cards_returns_target_to_hand() {
    let (mut runner, spell, target, _) = stitch_scenario(0, 5);
    assert_eq!(runner.state().players[0].graveyard.len(), 6);

    let outcome = runner.cast(spell).target_object(target).resolve();

    assert_eq!(outcome.zone_of(target), Zone::Hand);
    assert_settled(outcome.state());
}

/// A4: without threshold (only the target in the graveyard) the card goes to hand.
#[test]
fn stitch_together_without_threshold_returns_target_to_hand() {
    let (mut runner, spell, target, _) = stitch_scenario(0, 0);
    assert_eq!(runner.state().players[0].graveyard.len(), 1);

    let outcome = runner.cast(spell).target_object(target).resolve();

    assert_eq!(outcome.zone_of(target), Zone::Hand);
    assert_settled(outcome.state());
}

/// A5: with delirium, the swapped-in sacrifice reaches the targeted player
/// (CR 701.21a), who sacrifices a creature. The caster's own creature is
/// untouched. P1 also controls a planeswalker, so the base "creature or
/// planeswalker" instruction would stop at a choice prompt: settling with no
/// prompt proves the delirium branch replaced it. The planeswalker half of
/// the upgraded sacrifice is deferred, so its zone is not asserted.
#[test]
fn to_the_slaughter_with_delirium_targeted_player_sacrifices_a_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "To the Slaughter", true, TO_THE_SLAUGHTER)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.add_artifact_to_graveyard(P0, "Spent Relic");
    scenario.add_creature_to_graveyard(P0, "Old Corpse", 1, 1);
    scenario.add_spell_to_graveyard(P0, "Spent Instant", true);
    scenario.add_land_to_graveyard(P0, "Razed Land");
    let victim = scenario.add_vanilla(P1, 2, 2);
    scenario.add_planeswalker_from_oracle(P1, "Idle Walker", "Idle", 3, "");
    let bystander = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).target_player(P1).resolve();

    assert_eq!(
        outcome.zone_of(victim),
        Zone::Graveyard,
        "delirium: the targeted player sacrifices a creature"
    );
    assert_eq!(
        outcome.zone_of(bystander),
        Zone::Battlefield,
        "the caster must not sacrifice in the targeted player's place"
    );
    assert_settled(outcome.state());
}

/// P0 controls four creatures and attacks P1 with the first three; P1 controls
/// `p1_artifacts` artifacts and holds priority with Dispense Justice in hand.
/// Three attackers are one more than the metalcraft branch takes, so both
/// branches leave the targeted player a real choice.
fn dispense_justice_scenario(p1_artifacts: usize) -> (GameRunner, ObjectId, [ObjectId; 4]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_vanilla(P0, 2, 2);
    let attacker_b = scenario.add_vanilla(P0, 3, 3);
    let attacker_c = scenario.add_vanilla(P0, 4, 4);
    let home = scenario.add_vanilla(P0, 5, 5);
    for index in 0..p1_artifacts {
        scenario.add_artifact_from_oracle(P1, &format!("Trinket {index}"), "");
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P1, "Dispense Justice", true, DISPENSE_JUSTICE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P0, .. }
        ),
        "expected P0's declare-attackers prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .declare_attackers(&[
            (attacker_a, AttackTarget::Player(P1)),
            (attacker_b, AttackTarget::Player(P1)),
            (attacker_c, AttackTarget::Player(P1)),
        ])
        .expect("declaring the attackers must succeed");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    // CR 117.3d: P0 passes, so priority goes to P1.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    (runner, spell, [attacker_a, attacker_b, attacker_c, home])
}

/// Asserts the targeted player P0 is asked to sacrifice exactly `expected_count`
/// of `attackers`, and nothing else is offered.
fn assert_attacker_sacrifice_choice(
    waiting_for: &WaitingFor,
    expected_count: usize,
    attackers: [ObjectId; 3],
) {
    match waiting_for {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            count,
            ..
        } => {
            assert_eq!(*player, P0, "the targeted player chooses");
            assert_eq!(*count, expected_count);
            let mut offered = cards.clone();
            offered.sort();
            let mut expected = attackers.to_vec();
            expected.sort();
            assert_eq!(offered, expected, "only attacking creatures are offered");
        }
        other => panic!("expected the sacrifice choice, got {other:?}"),
    }
}

/// A6: with metalcraft, the targeted player chooses and sacrifices two of their
/// three attacking creatures. The caster controls no attacker, so a caster
/// fallback cannot mask a miss.
#[test]
fn dispense_justice_with_metalcraft_targeted_player_chooses_two_attackers() {
    let (mut runner, spell, [attacker_a, attacker_b, attacker_c, home]) =
        dispense_justice_scenario(3);

    let outcome = runner.cast(spell).target_player(P0).resolve();

    assert_attacker_sacrifice_choice(
        outcome.final_waiting_for(),
        2,
        [attacker_a, attacker_b, attacker_c],
    );

    runner
        .act(GameAction::SelectCards {
            cards: vec![attacker_a, attacker_c],
        })
        .expect("the sacrifice choice is accepted");

    let state = runner.state();
    assert_eq!(zone(state, attacker_a), Zone::Graveyard);
    assert_eq!(zone(state, attacker_c), Zone::Graveyard);
    assert_eq!(
        zone(state, attacker_b),
        Zone::Battlefield,
        "the attacker the player kept is not sacrificed"
    );
    assert_eq!(
        zone(state, home),
        Zone::Battlefield,
        "only attacking creatures are sacrificed"
    );
    assert_settled(state);
}

/// A6 sibling: without metalcraft the targeted player chooses one attacking
/// creature to sacrifice.
#[test]
fn dispense_justice_without_metalcraft_targeted_player_chooses_one_attacker() {
    let (mut runner, spell, [attacker_a, attacker_b, attacker_c, home]) =
        dispense_justice_scenario(2);

    let outcome = runner.cast(spell).target_player(P0).resolve();

    assert_attacker_sacrifice_choice(
        outcome.final_waiting_for(),
        1,
        [attacker_a, attacker_b, attacker_c],
    );

    runner
        .act(GameAction::SelectCards {
            cards: vec![attacker_b],
        })
        .expect("the sacrifice choice is accepted");

    let state = runner.state();
    assert_eq!(zone(state, attacker_b), Zone::Graveyard);
    assert_eq!(zone(state, attacker_a), Zone::Battlefield);
    assert_eq!(zone(state, attacker_c), Zone::Battlefield);
    assert_eq!(zone(state, home), Zone::Battlefield);
    assert_settled(state);
}

/// P0 casts Epicenter at P1; each player controls two lands. P0's graveyard
/// holds `graveyard` generic cards.
fn epicenter_scenario(graveyard: usize) -> (GameRunner, ObjectId, [ObjectId; 4]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Epicenter", false, EPICENTER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let names: Vec<String> = (0..graveyard)
        .map(|index| format!("Filler {index}"))
        .collect();
    let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
    scenario.with_graveyard(P0, &name_refs);
    let lands = [
        scenario.add_basic_land(P0, ManaColor::Red),
        scenario.add_basic_land(P0, ManaColor::Red),
        scenario.add_basic_land(P1, ManaColor::Green),
        scenario.add_basic_land(P1, ManaColor::Green),
    ];
    (scenario.build(), spell, lands)
}

/// A7 (preservation): with threshold, each player sacrifices all lands they control.
#[test]
fn epicenter_with_threshold_each_player_sacrifices_all_lands() {
    let (mut runner, spell, lands) = epicenter_scenario(7);

    let outcome = runner.cast(spell).target_player(P1).resolve();

    for land in lands {
        assert_eq!(outcome.zone_of(land), Zone::Graveyard);
    }
    assert_settled(outcome.state());
}

/// A7 sibling: without threshold only the targeted player sacrifices one land
/// of their choice.
#[test]
fn epicenter_without_threshold_targeted_player_sacrifices_one_land() {
    let (mut runner, spell, [p0_a, p0_b, p1_a, p1_b]) = epicenter_scenario(0);

    let outcome = runner.cast(spell).target_player(P1).resolve();

    match outcome.final_waiting_for() {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            count,
            ..
        } => {
            assert_eq!(*player, P1, "the targeted player chooses");
            assert_eq!(*count, 1);
            assert!(cards.contains(&p1_a) && cards.contains(&p1_b));
        }
        other => panic!("expected the land sacrifice choice, got {other:?}"),
    }

    runner
        .act(GameAction::SelectCards { cards: vec![p1_a] })
        .expect("the sacrifice choice is accepted");

    let state = runner.state();
    assert_eq!(zone(state, p1_a), Zone::Graveyard);
    assert_eq!(zone(state, p1_b), Zone::Battlefield);
    assert_eq!(zone(state, p0_a), Zone::Battlefield);
    assert_eq!(zone(state, p0_b), Zone::Battlefield);
    assert_settled(state);
}

/// A8 (preservation): when Stitch Together's only target leaves the graveyard
/// in response, the spell does not resolve (CR 608.2b) and no other card moves.
/// Seven cards stay in the graveyard, so threshold is still met and the
/// battlefield override would apply if the spell did resolve.
#[test]
fn stitch_together_with_exiled_target_does_not_resolve() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Stitch Together", false, STITCH_TOGETHER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let target = scenario
        .add_creature_to_graveyard(P0, "Target Corpse", 3, 3)
        .id();
    scenario.with_graveyard(P0, &["F0", "F1", "F2", "F3", "F4", "F5", "F6"]);
    let cremate = scenario
        .add_spell_to_hand_from_oracle(P1, "Cremate", true, CREMATE)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.with_library_top(P1, &["Next Card"]);
    let mut runner = scenario.build();
    let graveyard_before: Vec<ObjectId> = runner.state().players[0]
        .graveyard
        .iter()
        .copied()
        .collect();
    assert_eq!(graveyard_before.len(), 8);

    let mut commit = runner.cast(spell).target_object(target).commit();
    commit
        .act(GameAction::PassPriority)
        .expect("P0 passes priority with Stitch Together on the stack");
    let outcome = commit.cast(cremate).target_object(target).resolve();

    assert_eq!(outcome.zone_of(target), Zone::Exile);
    assert_eq!(
        stack_outcomes(outcome.events(), spell),
        [StackResolutionOutcome::AllTargetsIllegal],
        "CR 608.2b: the only target is illegal, so the spell does not resolve"
    );
    assert_eq!(
        outcome.zone_of(spell),
        Zone::Graveyard,
        "Stitch Together goes to its owner's graveyard without resolving"
    );
    let survivors: Vec<ObjectId> = graveyard_before
        .into_iter()
        .filter(|&card| card != target)
        .collect();
    assert_eq!(
        survivors.len(),
        7,
        "threshold is still met without the target"
    );
    for card in survivors {
        assert_eq!(outcome.zone_of(card), Zone::Graveyard);
    }
    assert_settled(outcome.state());
}
