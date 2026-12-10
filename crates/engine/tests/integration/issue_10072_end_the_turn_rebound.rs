//! Issue #10072: rebound must not be armed for an "end the turn" spell that its
//! own end procedure already exiled (Taigam, Ojutai Master + Time Stop).
//!
//! Taigam, Ojutai Master: "Whenever you cast an instant or sorcery spell from
//! your hand, if Taigam attacked this turn, that spell gains rebound."
//! Time Stop: "End the turn. (Exile all spells and abilities, including this
//! spell. ...)"
//!
//! CR 724.1b: ending the turn exiles every object on the stack, including the
//! object that's resolving. CR 702.88a: rebound replaces only "putting it into
//! your graveyard as it resolves". Time Stop never reaches that event, so no
//! rebound delayed trigger (the next-upkeep cast from exile) may be created.
//!
//! The sibling test casts an ordinary instant through the same Taigam setup and
//! proves the rebound pipeline does arm there, so the Time Stop negative is not
//! vacuous.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::DelayedTriggerCondition;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const SHOCK: &str = "Shock deals 2 damage to any target.";
const LIBRARY: [&str; 4] = ["L1", "L2", "L3", "L4"];

fn db() -> &'static engine::database::card_db::CardDatabase {
    shared_card_db().expect("the committed integration card fixture loads")
}

/// Taigam on the battlefield, six Islands, `spell` in hand; Taigam attacks P1
/// and the game reaches P0's postcombat main phase with priority.
fn taigam_attacked_then_postcombat(
    add_spell: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    scenario.with_library_top(P1, &LIBRARY);
    let taigam = scenario.add_real_card(P0, "Taigam, Ojutai Master", Zone::Battlefield, db());
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let spell = add_spell(&mut scenario);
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
    (runner, taigam, spell)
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

/// Positive control: an ordinary instant cast from hand after Taigam attacked
/// gains rebound (CR 702.88a) — exiled on resolution with its next-upkeep cast
/// set up.
#[test]
fn issue_10072_taigam_grants_rebound_to_an_ordinary_instant() {
    let (mut runner, taigam, shock) = taigam_attacked_then_postcombat(|scenario| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK)
            .id()
    });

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
/// reaches the "put into your graveyard as it resolves" event rebound replaces;
/// no rebound delayed trigger exists.
#[test]
#[ignore = "issue #10072: Time Stop's end-the-turn exile still leaves arm_on_resolution_hooks arming a next-upkeep rebound delayed trigger (left: 1, right: 0)"]
fn issue_10072_time_stop_exiled_by_its_own_end_procedure_gets_no_rebound() {
    let (mut runner, taigam, stop) = taigam_attacked_then_postcombat(|scenario| {
        scenario.add_real_card(P0, "Time Stop", Zone::Hand, db())
    });

    let commit = runner.cast(stop).commit();
    assert_taigam_trigger_above(commit.state(), taigam, stop);
    let outcome = commit.resolve();

    let state = outcome.state();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution completes at Priority, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(state.stack.is_empty(), "reach: the stack was emptied");
    assert_ne!(
        (state.turn_number, state.phase),
        (1, Phase::PostCombatMain),
        "reach: Time Stop ended the turn"
    );
    assert_eq!(
        state.objects[&stop].zone,
        Zone::Exile,
        "CR 724.1b: Time Stop is exiled by its own end procedure"
    );
    assert_eq!(
        rebound_upkeep_triggers(state, stop),
        0,
        "CR 702.88a: rebound never applied, so no next-upkeep cast is set up"
    );
}
