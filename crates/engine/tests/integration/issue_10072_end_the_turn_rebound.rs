//! Issue #10072: rebound must not be armed for a spell that already left the
//! stack during its own resolution.
//!
//! Taigam, Ojutai Master: "Whenever you cast an instant or sorcery spell from
//! your hand, if Taigam attacked this turn, that spell gains rebound."
//!
//! CR 702.88a: rebound replaces only "putting it into your graveyard as it
//! resolves", the final part of the resolution (CR 608.2n). Four spells leave
//! the stack before that part, so no rebound delayed trigger (the next-upkeep
//! cast from exile) may be created for them:
//!
//! - Time Stop: "End the turn. (Exile all spells and abilities, including this
//!   spell. ...)" (CR 724.1b)
//! - Ultima: "Destroy all artifacts and creatures. End the turn." (CR 724.1b)
//! - Mandate of Peace: "End the combat phase." (CR 724.2b)
//! - Treasured Find: "Return target card from your graveyard to your hand.
//!   Exile Treasured Find."
//!
//! The control casts an ordinary instant through the same Taigam setup and
//! proves the rebound pipeline does arm there, so the negatives are not
//! vacuous.

use engine::game::combat::AttackTarget;
use engine::game::keywords::has_keyword;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::DelayedTriggerCondition;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const SHOCK: &str = "Shock deals 2 damage to any target.";
const LIBRARY: [&str; 4] = ["L1", "L2", "L3", "L4"];

fn db() -> &'static engine::database::card_db::CardDatabase {
    shared_card_db().expect("the committed integration card fixture loads")
}

/// Taigam on the battlefield with lands that pay for every spell below, plus
/// whatever cards `add_spells` stages; Taigam attacks P1 and the game stops at
/// P0's priority in the declare attackers step.
fn taigam_attacks<T>(add_spells: impl FnOnce(&mut GameScenario) -> T) -> (GameRunner, ObjectId, T) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    scenario.with_library_top(P1, &LIBRARY);
    let taigam = scenario.add_real_card(P0, "Taigam, Ojutai Master", Zone::Battlefield, db());
    for (color, count) in [
        (ManaColor::Blue, 6),
        (ManaColor::White, 2),
        (ManaColor::Black, 1),
        (ManaColor::Green, 1),
    ] {
        for _ in 0..count {
            scenario.add_basic_land(P0, color);
        }
    }
    let spells = add_spells(&mut scenario);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "expected the declare-attackers prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .declare_attackers(&[(taigam, AttackTarget::Player(P1))])
        .expect("Taigam attacks");
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "expected P0's priority after the declaration, got {:?}",
        runner.state().waiting_for
    );
    (runner, taigam, spells)
}

/// Finishes the combat Taigam attacked in, unblocked, and stops in P0's
/// postcombat main phase.
fn to_postcombat(runner: &mut GameRunner) {
    for _ in 0..24 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            runner.declare_blockers(&[]).expect("no blocks");
        } else {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "unexpected window during combat: {:?}",
                runner.state().waiting_for
            );
            runner.pass_both_players();
        }
    }
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert_eq!(runner.state().players[1].life, 17, "reach: Taigam attacked");
}

fn rebound_upkeep_triggers(state: &GameState, spell: ObjectId) -> usize {
    state
        .delayed_triggers
        .iter()
        .filter(|trigger| {
            trigger.source_id == spell
                && matches!(
                    trigger.condition,
                    DelayedTriggerCondition::AtNextPhaseForPlayer {
                        phase: Phase::Upkeep,
                        player: P0,
                        ..
                    }
                )
        })
        .count()
}

/// Asserts Taigam's cast trigger is on the stack above the committed spell.
fn assert_taigam_trigger_above(state: &GameState, taigam: ObjectId, spell: ObjectId) {
    assert_eq!(state.stack.len(), 2, "spell plus Taigam's cast trigger");
    assert_eq!(state.stack[0].id, spell);
    let top = &state.stack[1];
    assert_eq!(top.source_id, taigam, "Taigam's trigger is on top");
    assert!(
        matches!(top.kind, StackEntryKind::TriggeredAbility { .. }),
        "top of stack is a triggered ability, got {:?}",
        top.kind
    );
}

/// Casts `spell` from hand, targeting `targets`, and resolves Taigam's trigger
/// and then the spell. Between the two it asserts the spell is on the stack
/// with rebound, so a later zero trigger count is about the spell's own
/// resolution, not a grant that never happened.
fn cast_with_rebound_and_resolve(
    runner: &mut GameRunner,
    taigam: ObjectId,
    spell: ObjectId,
    targets: &[ObjectId],
) {
    let commit = runner.cast(spell).target_objects(targets).commit();
    assert_taigam_trigger_above(commit.state(), taigam, spell);

    runner.resolve_top();
    let on_stack = &runner.state().objects[&spell];
    assert_eq!(on_stack.zone, Zone::Stack, "reach: the spell is unresolved");
    assert!(
        has_keyword(on_stack, &Keyword::Rebound),
        "reach: Taigam's trigger granted rebound"
    );

    runner.resolve_top();
    let state = runner.state();
    assert!(state.stack.is_empty(), "reach: the stack was emptied");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "resolution completes at Priority, got {:?}",
        state.waiting_for
    );
}

/// Asserts the departed spell is in exile with no next-upkeep cast set up.
fn assert_exiled_without_rebound(state: &GameState, spell: ObjectId) {
    assert_eq!(
        state.objects[&spell].zone,
        Zone::Exile,
        "the spell was exiled during its own resolution"
    );
    assert_eq!(
        rebound_upkeep_triggers(state, spell),
        0,
        "CR 702.88a: rebound never applied, so no next-upkeep cast is set up"
    );
}

/// `cast_turn` is the turn the spell was cast in, read before the cast.
fn assert_turn_ended(state: &GameState, cast_turn: u32) {
    assert_ne!(
        (state.turn_number, state.phase),
        (cast_turn, Phase::PostCombatMain),
        "reach: the spell ended the turn"
    );
}

/// Positive control: an ordinary instant cast from hand after Taigam attacked
/// gains rebound (CR 702.88a) and is exiled on resolution with its next-upkeep
/// cast set up.
#[test]
fn issue_10072_taigam_grants_rebound_to_an_ordinary_instant() {
    let (mut runner, taigam, shock) = taigam_attacks(|scenario| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK)
            .id()
    });
    to_postcombat(&mut runner);

    let commit = runner.cast(shock).target_player(P1).commit();
    assert_taigam_trigger_above(commit.state(), taigam, shock);
    let outcome = commit.resolve();

    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution completes, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty());
    outcome.assert_life_delta(P1, -2);
    outcome.assert_zone(&[shock], Zone::Exile);
    assert_eq!(
        rebound_upkeep_triggers(outcome.state(), shock),
        1,
        "CR 702.88a: rebound sets up the next-upkeep cast from exile"
    );
}

/// CR 724.1b + CR 702.88a: Time Stop's own end procedure exiles it, so it never
/// reaches the "putting it into your graveyard as it resolves" event rebound
/// replaces.
#[test]
fn issue_10072_time_stop_exiled_by_its_own_end_procedure_gets_no_rebound() {
    let (mut runner, taigam, stop) =
        taigam_attacks(|scenario| scenario.add_real_card(P0, "Time Stop", Zone::Hand, db()));
    to_postcombat(&mut runner);

    let cast_turn = runner.state().turn_number;
    cast_with_rebound_and_resolve(&mut runner, taigam, stop, &[]);

    assert_turn_ended(runner.state(), cast_turn);
    assert_exiled_without_rebound(runner.state(), stop);
}

/// CR 724.1b + CR 702.88a: the same end procedure after an earlier instruction
/// of the same spell.
#[test]
fn issue_10072_ultima_gets_no_rebound() {
    let (mut runner, taigam, ultima) =
        taigam_attacks(|scenario| scenario.add_real_card(P0, "Ultima", Zone::Hand, db()));
    to_postcombat(&mut runner);

    let cast_turn = runner.state().turn_number;
    cast_with_rebound_and_resolve(&mut runner, taigam, ultima, &[]);

    assert_eq!(
        runner.state().objects[&taigam].zone,
        Zone::Graveyard,
        "reach: Ultima's first instruction destroyed Taigam"
    );
    assert_turn_ended(runner.state(), cast_turn);
    assert_exiled_without_rebound(runner.state(), ultima);
}

/// CR 724.2b + CR 702.88a: ending the combat phase also exiles the resolving
/// spell.
#[test]
fn issue_10072_mandate_of_peace_gets_no_rebound() {
    let (mut runner, taigam, mandate) =
        taigam_attacks(|scenario| scenario.add_real_card(P0, "Mandate of Peace", Zone::Hand, db()));

    let cast_turn = runner.state().turn_number;
    cast_with_rebound_and_resolve(&mut runner, taigam, mandate, &[]);

    let state = runner.state();
    assert_eq!(
        (state.turn_number, state.phase),
        (cast_turn, Phase::PostCombatMain),
        "reach: Mandate of Peace ended the combat phase"
    );
    assert_eq!(
        state.players[1].life, 20,
        "reach: combat ended before Taigam dealt damage"
    );
    assert_exiled_without_rebound(state, mandate);
}

/// CR 608.2n + CR 702.88a: a spell that exiles itself by its own instruction,
/// with no end procedure, has no graveyard move left for rebound to replace.
#[test]
fn issue_10072_treasured_find_gets_no_rebound() {
    let (mut runner, taigam, (find, shock)) = taigam_attacks(|scenario| {
        (
            scenario.add_real_card(P0, "Treasured Find", Zone::Hand, db()),
            scenario.add_real_card(P0, "Shock", Zone::Graveyard, db()),
        )
    });
    to_postcombat(&mut runner);

    let cast_turn = runner.state().turn_number;
    cast_with_rebound_and_resolve(&mut runner, taigam, find, &[shock]);

    let state = runner.state();
    assert_eq!(
        state.objects[&shock].zone,
        Zone::Hand,
        "reach: Treasured Find's first instruction returned the target"
    );
    assert_eq!(
        (state.turn_number, state.phase),
        (cast_turn, Phase::PostCombatMain),
        "reach: no end procedure ran"
    );
    assert_exiled_without_rebound(state, find);
}
