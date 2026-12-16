//! CR 117.3d + CR 117.4 + CR 723.5 + CR 805.5a/b: a "Pass turn" request armed
//! with `FirstPass::UnlessResponse` holds the window only when the seat can
//! respond to what is on the stack.
//!
//! Cards (printed text, from the integration fixture): Lightning Bolt
//! ("Lightning Bolt deals 3 damage to any target."), Counterspell ("Counter
//! target spell."), Mindslaver ("{4}, {T}, Sacrifice Mindslaver: You control
//! target player during that player's next turn. (You see all cards that player
//! could see and make all decisions for them.)"), Soul Warden ("Whenever
//! another creature enters, you gain 1 life."), Tendershoot Dryad ("Ascend (If
//! you control ten or more permanents, you get the city's blessing for the rest
//! of the game.)\nAt the beginning of each upkeep, create a 1/1 green Saproling
//! creature token.\nSaprolings you control get +2/+2 as long as you have the
//! city's blessing.") and Verdant Force ("At the beginning of each upkeep,
//! create a 1/1 green Saproling creature token."). The client arms
//! UnlessResponse only from "Fewer stops"; the request's meaning is its own,
//! latched at install, so a later priority-passing mode write does not
//! downgrade it. A plain request still stops at opposing objects; standing
//! Auto-pass passes them (and recurring-trigger hand-backs) even with an armed
//! request, and Full Control takes every window.
//!
//! On a Mindslaver turn the request, its record, the yields and the published
//! hand-back all belong to the player who answers for the controlled seat (CR
//! 723.5): the tests in the "Pass turn on a Mindslaver turn" section drive that
//! through the public actions only.

use super::support::shared_card_db;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::derived_views::derive_filtered_views;
use engine::game::engine::{apply, EngineError};
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction,
};
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::authorized_submitter_for_player;
use engine::game::turns::start_next_turn;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::{GameAction, PriorityYieldOp};
use engine::types::card_type::CoreType;
use engine::types::game_state::{
    AutoPassMode, AutoPassRequest, CastPaymentMode, FirstPass, GameState, ManaChoice,
    ManaChoicePrompt, PassTurnShortcut, PayCostKind, PendingTriggerSummary, PriorityPassingMode,
    StackEntryKind, TurnBoundary, WaitingFor, YieldScope,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{InteractionSessionId, InteractionSubmission, ViewerInteraction};
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::{Phase, PhaseStop, PhaseStopScope};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

fn request(first_pass: FirstPass) -> GameAction {
    GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass,
        },
    }
}

fn armed() -> GameAction {
    request(FirstPass::UnlessResponse)
}

fn plain() -> GameAction {
    request(FirstPass::Unconditional)
}

fn set_mode(runner: &mut GameRunner, seat: PlayerId, mode: PriorityPassingMode) {
    runner.state_mut().priority_passing_modes.insert(seat, mode);
}

/// Two seats. P0 (active, precombat main) holds two Islands and, when asked,
/// Counterspell; P1 holds a Mountain and Lightning Bolt.
fn board(db: &CardDatabase, p0_counterspell: bool) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Blue);
    if p0_counterspell {
        scenario.add_real_card(P0, "Counterspell", Zone::Hand, db);
    }
    scenario.add_basic_land(P1, ManaColor::Red);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    fill_libraries(&mut scenario, db, &[P0, P1]);
    (scenario.build(), bolt)
}

/// Six Plains in each seat's library so that a turn can be played through.
fn fill_libraries(scenario: &mut GameScenario, db: &CardDatabase, seats: &[PlayerId]) {
    for &seat in seats {
        for _ in 0..6 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }
}

fn waiting_player(runner: &GameRunner) -> PlayerId {
    match runner.state().waiting_for {
        WaitingFor::Priority { player } => player,
        ref other => panic!("expected a priority window, got {other:?}"),
    }
}

/// `caster` casts Lightning Bolt at `target` and keeps priority.
fn cast_bolt(runner: &mut GameRunner, bolt: ObjectId, target: PlayerId) {
    let commit = runner.cast(bolt).target_player(target).commit();
    drop(commit);
}

/// P0 installs `action` at its own empty-stack window (which passes the first
/// window), then P1 casts Bolt at P0 and passes, handing P0 the window with
/// Bolt on top.
fn install_then_opposing_bolt(runner: &mut GameRunner, bolt: ObjectId, action: GameAction) {
    runner.act(action).expect("P0 installs the request");
    assert_eq!(
        waiting_player(runner),
        P1,
        "reach guard: the empty-stack first window was passed to P1"
    );
    cast_bolt(runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");
}

fn record(runner: &GameRunner, seat: PlayerId) -> Option<&PassTurnShortcut> {
    runner.state().pass_turn_shortcuts.get(&seat)
}

fn fewer_stops_p0(runner: &mut GameRunner) {
    set_mode(runner, P0, PriorityPassingMode::SkipLowUseWindows);
}

/// New behaviour: a "Fewer stops" seat that can respond keeps the window at an
/// opposing Bolt, with its request and record intact.
#[test]
fn pass_turn_reaction_holds_the_window_when_a_response_exists() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, true);
    fewer_stops_p0(&mut runner);

    install_then_opposing_bolt(&mut runner, bolt, armed());

    // Reach guards: the record exists, names the live request, and the seat is
    // on "Fewer stops"; the top is an object P0 does not control.
    let rec = record(&runner, P0).expect("the armed request left a record");
    assert_eq!(runner.state().auto_pass.get(&P0), Some(&rec.mode));
    assert_eq!(
        runner.state().priority_passing_mode(P0),
        PriorityPassingMode::SkipLowUseWindows
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert_ne!(runner.state().stack[0].controller, P0);

    assert_eq!(
        waiting_player(&runner),
        P0,
        "the run stops for the response"
    );
    assert_eq!(runner.state().stack.len(), 1, "Bolt has not resolved");
    assert_eq!(runner.life(P0), 20);
    assert!(
        runner.state().auto_pass.contains_key(&P0),
        "the request stays armed for the rest of the turn"
    );
}

/// New behaviour: the same seat with nothing to respond with passes through
/// Bolt, and the request stays armed.
#[test]
fn pass_turn_reaction_passes_through_when_there_is_no_response() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, false);
    fewer_stops_p0(&mut runner);

    install_then_opposing_bolt(&mut runner, bolt, armed());

    assert!(
        record(&runner, P0).is_some(),
        "reach guard: the record exists"
    );
    assert_eq!(runner.life(P0), 17, "Bolt resolved: the window was passed");
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().auto_pass.contains_key(&P0));
}

/// Parity: a Standard seat's plain request (what a Standard press sends) gets
/// the base behaviour: the run stops at the opposing object even with nothing
/// to respond with.
#[test]
fn pass_turn_standard_seat_still_stops_at_an_opposing_object() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, false);

    install_then_opposing_bolt(&mut runner, bolt, plain());

    assert!(record(&runner, P0).is_none());
    assert_eq!(
        waiting_player(&runner),
        P0,
        "base: an opposing top ends the run"
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.life(P0), 20);
}

/// The armed request is its own intent: installed by a seat on Standard, it is
/// still reaction-aware, so with nothing to respond with Bolt is passed.
#[test]
fn pass_turn_armed_request_from_a_standard_seat_is_reaction_aware() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, false);
    assert_eq!(
        runner.state().priority_passing_mode(P0),
        PriorityPassingMode::Standard,
        "reach guard: the seat is on Standard"
    );

    install_then_opposing_bolt(&mut runner, bolt, armed());

    assert!(
        record(&runner, P0).is_some(),
        "the armed request has a record"
    );
    assert_eq!(runner.life(P0), 17, "Bolt resolved: the window was passed");
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().auto_pass.contains_key(&P0));
}

/// New behaviour at install: with an opposing Bolt already on the stack, an
/// armed request from a seat that can respond keeps the first window.
#[test]
fn pass_turn_install_holds_the_first_window_when_a_response_exists() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, true);
    fewer_stops_p0(&mut runner);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: P0 holds with Bolt on top"
    );
    assert_eq!(runner.state().stack.len(), 1);

    runner.act(armed()).expect("P0 installs the request");

    assert!(record(&runner, P0).is_some());
    assert_eq!(waiting_player(&runner), P0, "the first window is kept");
    assert_eq!(runner.state().stack.len(), 1, "Bolt has not resolved");
    assert_eq!(runner.life(P0), 20);
    assert!(runner.state().auto_pass.contains_key(&P0));
}

/// New behaviour at install: the same request without a response passes the
/// first window, so Bolt resolves.
#[test]
fn pass_turn_install_passes_the_first_window_when_there_is_no_response() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, false);
    fewer_stops_p0(&mut runner);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(waiting_player(&runner), P0);

    runner.act(armed()).expect("P0 installs the request");

    assert!(record(&runner, P0).is_some());
    assert_eq!(
        runner.life(P0),
        17,
        "the first window was passed, Bolt resolved"
    );
}

/// The armed request keeps its meaning in every mode, and each mode keeps its
/// own precedence over automation at the first window (Counterspell castable
/// over Bolt): Standard keeps the window for the response, Full Control keeps
/// every window, and a standing Auto-pass passes it.
#[test]
fn pass_turn_armed_first_window_in_every_other_mode() {
    let Some(db) = shared_card_db() else { return };
    for (mode, kept) in [
        (PriorityPassingMode::Standard, true),
        (PriorityPassingMode::FullControl, true),
        (PriorityPassingMode::AutoPass, false),
    ] {
        let (mut runner, bolt) = board(db, true);
        runner.act(GameAction::PassPriority).expect("P0 passes");
        cast_bolt(&mut runner, bolt, P0);
        runner.act(GameAction::PassPriority).expect("P1 passes");
        assert_eq!(waiting_player(&runner), P0, "{mode:?}: reach guard");
        // Select at installation: standing Auto-pass would otherwise consume
        // this response window before the request could be installed.
        set_mode(&mut runner, P0, mode);

        runner.act(armed()).expect("P0 installs the request");

        if kept {
            assert_eq!(waiting_player(&runner), P0, "{mode:?}: the window is kept");
            assert_eq!(runner.state().stack.len(), 1, "{mode:?}: Bolt waits");
            assert_eq!(runner.life(P0), 20, "{mode:?}: Bolt has not resolved");
        } else {
            assert_eq!(
                runner.life(P0),
                17,
                "{mode:?}: the standing pass passed the window although Counterspell was castable"
            );
        }
    }
}

/// The same press from Standard records the request (Counterspell castable),
/// publishes the held Bolt, and the seat's own pass then resolves it.
#[test]
fn pass_turn_armed_install_from_standard_holds_and_publishes() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, true);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(waiting_player(&runner), P0, "reach guard: Bolt on top");

    runner.act(armed()).expect("P0 installs the request");

    assert!(record(&runner, P0).is_some_and(|rec| rec.installer == P0));
    assert_eq!(runner.life(P0), 20);
    assert_eq!(view_of(&mut runner, P0).pass_turn_response_to, Some(bolt.0));
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes Bolt");
    assert_eq!(runner.life(P0), 17);
}

/// Parity: a plain request from a "Fewer stops" seat is the base request.
#[test]
fn pass_turn_fewer_stops_without_unless_response_is_unchanged() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, true);
    fewer_stops_p0(&mut runner);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(waiting_player(&runner), P0);

    runner.act(plain()).expect("P0 installs the plain request");

    assert!(record(&runner, P0).is_none());
    assert_eq!(runner.life(P0), 17, "the first window was passed");
}

/// A stop that held when the request was installed is not hit a second time in
/// the same step: with a stop on the main phase, Bolt (no response) is passed
/// through and the request survives. Without the consumed stop the request
/// would end at the stop.
#[test]
fn pass_turn_consumed_stop_is_not_hit_twice_in_a_step() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, false);
    fewer_stops_p0(&mut runner);
    runner
        .act(GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase: Phase::PreCombatMain,
                scope: PhaseStopScope::AllTurns,
            }],
        })
        .expect("P0 sets a stop");
    assert!(
        runner.state().phase_stop_hit(P0),
        "reach guard: the stop is live"
    );

    runner.act(armed()).expect("P0 installs the request");
    assert_eq!(
        record(&runner, P0).and_then(|rec| rec.consumed_step),
        Some(Phase::PreCombatMain),
        "the stop the request passed from is consumed"
    );
    assert_eq!(waiting_player(&runner), P1);
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(runner.life(P0), 17, "Bolt was passed through");
    assert!(
        runner.state().auto_pass.contains_key(&P0),
        "the consumed stop did not end the request"
    );
}

/// The consumed stop is cleared when the step changes, and when the stops are
/// edited.
#[test]
fn pass_turn_consumed_stop_clears_on_step_change_and_on_stop_edit() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt) = board(db, false);
    fewer_stops_p0(&mut runner);
    let stop = PhaseStop {
        phase: Phase::PreCombatMain,
        scope: PhaseStopScope::AllTurns,
    };
    runner
        .act(GameAction::SetPhaseStops { stops: vec![stop] })
        .expect("P0 sets a stop");
    runner.act(armed()).expect("P0 installs the request");
    assert!(
        record(&runner, P0).is_some_and(|rec| rec.consumed_step.is_some()),
        "reach guard: the stop is consumed"
    );

    // Editing the stops makes the stop eligible again.
    // P1 holds priority, so P0's preference edit goes in as P0's own action.
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPhaseStops {
            stops: vec![
                stop,
                PhaseStop {
                    phase: Phase::End,
                    scope: PhaseStopScope::AllTurns,
                },
            ],
        },
    )
    .expect("P0 edits the stops");
    assert!(
        record(&runner, P0).is_some_and(|rec| runner.state().auto_pass.get(&P0) == Some(&rec.mode)),
        "the request and its record are still live"
    );
    assert_eq!(record(&runner, P0).and_then(|rec| rec.consumed_step), None);

    // Re-consume, then change the step.
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPhaseStops { stops: vec![stop] },
    )
    .expect("P0 resets the stops");
    runner
        .state_mut()
        .pass_turn_shortcuts
        .get_mut(&P0)
        .unwrap()
        .consumed_step = Some(Phase::PreCombatMain);
    assert_eq!(waiting_player(&runner), P1);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes: the step ends");
    assert_ne!(
        runner.state().phase,
        Phase::PreCombatMain,
        "reach guard: the step changed"
    );
    assert!(
        record(&runner, P0).is_some_and(|rec| runner.state().auto_pass.get(&P0) == Some(&rec.mode)),
        "the request and its record are still live"
    );
    assert_eq!(
        record(&runner, P0).and_then(|rec| rec.consumed_step),
        None,
        "a new step starts with no consumed stop"
    );
}

/// A record whose live request was replaced by a different one never revives:
/// with `MyNextTurnStart` live and a stale end-of-turn record, the base run
/// still stops at an opposing object even though the seat could pass.
#[test]
fn pass_turn_stale_record_reads_as_base_behaviour() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, false);
    fewer_stops_p0(&mut runner);
    runner.act(armed()).expect("P0 installs the request");
    // The seat replaces its live request; the old record is left behind.
    runner.state_mut().auto_pass.insert(
        P0,
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::MyNextTurnStart,
        },
    );
    assert!(
        record(&runner, P0).is_some(),
        "reach guard: the stale record exists"
    );
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(
        waiting_player(&runner),
        P0,
        "base: the opposing top ends the run"
    );
    assert_eq!(runner.life(P0), 20);
}

/// The request's meaning is latched: a Standard write after installing (the
/// preference sync) does not downgrade it. With nothing to respond with, the
/// next opposing Bolt is still passed.
#[test]
fn pass_turn_standard_write_after_install_keeps_the_request_reaction_aware() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, false);
    fewer_stops_p0(&mut runner);
    runner.act(armed()).expect("P0 installs the request");
    assert!(record(&runner, P0).is_some());
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::Standard,
            boundary: None,
        },
    )
    .expect("P0 selects Standard while P1 holds priority");
    assert_eq!(
        runner.state().priority_passing_mode(P0),
        PriorityPassingMode::Standard,
        "reach guard: the write reached the engine"
    );
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert!(
        record(&runner, P0).is_some(),
        "the record survived the write"
    );
    assert_eq!(runner.life(P0), 17, "Bolt was passed: no response was held");
    assert!(runner.state().auto_pass.contains_key(&P0));
}

/// The same Standard write with a castable Counterspell: the latched request
/// still keeps the window for the response, so Bolt waits at 20 life.
///
/// A companion, not a discriminator of the record lookup: a plain Standard
/// seat also keeps this window and Bolt also waits at 20, so the test passes
/// with or without the latched record. What the record changes is the
/// no-response case, which the sibling above and the queued Standard write
/// tests cover.
#[test]
fn pass_turn_standard_write_after_install_still_holds_for_a_response() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, true);
    fewer_stops_p0(&mut runner);
    runner.act(armed()).expect("P0 installs the request");
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::Standard,
            boundary: None,
        },
    )
    .expect("P0 selects Standard while P1 holds priority");
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(waiting_player(&runner), P0, "the window is kept");
    assert_eq!(runner.life(P0), 20);
    assert!(runner.state().stack.len() == 1 && record(&runner, P0).is_some());
}

/// Full Control after installing takes the next window and scrubs the request;
/// selecting "Fewer stops" again does not bring it back.
#[test]
fn pass_turn_full_control_write_scrubs_the_request_for_good() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P1, ManaColor::Red);
    scenario.add_basic_land(P1, ManaColor::Red);
    let first = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let second = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    fewer_stops_p0(&mut runner);
    runner.act(armed()).expect("P0 installs the request");
    assert!(record(&runner, P0).is_some(), "reach guard: armed");
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("P0 selects Full Control while P1 holds priority");

    cast_bolt(&mut runner, first, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(waiting_player(&runner), P0, "Full Control takes the window");
    assert_eq!(runner.life(P0), 20, "nothing passed it for P0");
    assert!(
        !runner.state().auto_pass.contains_key(&P0),
        "the request ended"
    );
    assert!(record(&runner, P0).is_none(), "and its record with it");

    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::SkipLowUseWindows,
            boundary: None,
        },
    )
    .expect("P0 returns to Fewer stops");
    assert!(record(&runner, P0).is_none(), "no record is revived");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes Bolt");
    assert_eq!(runner.life(P0), 17);
    assert_eq!(waiting_player(&runner), P0, "reach guard: the active seat");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes the empty stack");
    assert_eq!(waiting_player(&runner), P1, "reach guard: P1 may act");
    cast_bolt(&mut runner, second, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "no request runs: the opposing Bolt is P0's to answer"
    );
    assert_eq!(runner.life(P0), 17);
}

/// CR 117.1 + CR 117.3d: an armed request can be saved under Resolve All's
/// overlay. Full Control pauses that run, publishing Resolve; cancelling the
/// run restores the request and the same boundary scrubs it without passing.
/// Returning to Fewer stops cannot revive either the request or its record.
#[test]
fn pass_turn_full_control_scrubs_the_request_restored_from_resolve_all() {
    use engine::game::derived_views::{PassDestination, StackRunPause};
    use engine::types::actions::ResolveAllScope;

    let db = shared_card_db().expect("the committed integration fixture");
    let (mut runner, bolt) = board(db, true);
    fewer_stops_p0(&mut runner);
    install_then_opposing_bolt(&mut runner, bolt, armed());
    assert_eq!(waiting_player(&runner), P0);
    assert!(record(&runner, P0).is_some(), "reach guard: armed and held");
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);

    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("the preference write does not itself drive the request");
    assert!(record(&runner, P0).is_some());
    apply(
        runner.state_mut(),
        P0,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        },
    )
    .expect("P0 starts its own run over the held Bolt");
    let session = runner
        .state()
        .stack_resolution_session
        .as_ref()
        .expect("reach guard: the committed run is parked");
    assert!(matches!(
        session.auto_pass_overlay.baseline.get(&P0),
        Some(AutoPassMode::UntilTurnBoundary { .. })
    ));
    let filtered = filter_state_for_viewer(runner.state(), P0);
    let views = derive_filtered_views(runner.state(), &filtered, Some(P0));
    assert_eq!(views.stack_run_pause, Some(StackRunPause::FullControl));
    assert_eq!(views.pass_destination, Some(PassDestination::Resolve));
    assert_eq!(runner.life(P0), 20);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);

    runner
        .act(GameAction::CancelAutoPass)
        .expect("the run's cancel restores then retires the armed request");
    assert!(runner.state().stack_resolution_session.is_none());
    assert!(!runner.state().auto_pass.contains_key(&P0));
    assert!(record(&runner, P0).is_none());
    assert_eq!(waiting_player(&runner), P0);
    assert_eq!(runner.life(P0), 20);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    let filtered = filter_state_for_viewer(runner.state(), P0);
    assert_eq!(
        derive_filtered_views(runner.state(), &filtered, Some(P0)).stack_run_pause,
        None
    );

    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::SkipLowUseWindows,
            boundary: None,
        },
    )
    .expect("P0 returns to Fewer stops");
    assert!(!runner.state().auto_pass.contains_key(&P0));
    assert!(record(&runner, P0).is_none());
    assert_eq!(waiting_player(&runner), P0);
    assert_eq!(runner.life(P0), 20);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
}

/// CR 117.3d + CR 117.4: cancelling while the other seat answers the run does
/// not prematurely retire the restored request. Full Control takes its next
/// window over the Bolt and then scrubs the request and record.
#[test]
fn pass_turn_full_control_teardown_awaits_its_own_pending_window() {
    use engine::types::actions::ResolveAllScope;

    let db = shared_card_db().expect("the committed integration fixture");
    let (mut runner, bolt) = board(db, true);
    fewer_stops_p0(&mut runner);
    runner
        .act(armed())
        .expect("P0 arms and passes the empty stack");
    assert_eq!(waiting_player(&runner), P1);
    cast_bolt(&mut runner, bolt, P0);
    assert!(runner.state().priority_passes.is_empty());
    assert!(record(&runner, P0).is_some());
    apply(
        runner.state_mut(),
        P1,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("P1 keeps its next window");
    apply(
        runner.state_mut(),
        P1,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        },
    )
    .expect("P1 starts its own run and keeps its window");
    assert_eq!(waiting_player(&runner), P1);
    assert!(runner.state().stack_resolution_session.is_some());
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("P0 selects Full Control while P1 answers");

    apply(runner.state_mut(), P1, GameAction::CancelAutoPass)
        .expect("P1 cancels its run while P0 awaits its own window");
    assert!(runner.state().stack_resolution_session.is_none());
    assert!(runner.state().auto_pass.contains_key(&P0));
    assert!(record(&runner, P0).is_some());
    assert_eq!(waiting_player(&runner), P1);
    assert_eq!(runner.life(P0), 20);

    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(waiting_player(&runner), P0);
    assert_eq!(runner.life(P0), 20);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(!runner.state().auto_pass.contains_key(&P0));
    assert!(record(&runner, P0).is_none());
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes the Bolt");
    assert_eq!(runner.life(P0), 17);
    assert!(runner.state().stack.is_empty());
    assert!(!runner.state().auto_pass.contains_key(&P0));
    assert!(record(&runner, P0).is_none());
}

/// Switching to Auto-pass restores its ordinary phase-stop semantics: a stop
/// consumed under Fewer stops ends the request and retires its record.
#[test]
fn pass_turn_switch_to_auto_pass_retires_the_consumed_record_at_a_stop() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, true);
    fewer_stops_p0(&mut runner);
    runner
        .act(GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase: Phase::PreCombatMain,
                scope: PhaseStopScope::AllTurns,
            }],
        })
        .expect("P0 sets a stop");
    runner.act(armed()).expect("P0 arms at the stop");
    assert_eq!(
        record(&runner, P0).and_then(|rec| rec.consumed_step),
        Some(Phase::PreCombatMain),
        "reach guard: Fewer stops consumed this stop"
    );
    engine::game::engine::select_priority_passing_mode(
        runner.state_mut(),
        P0,
        PriorityPassingMode::AutoPass,
    )
    .expect("P0 selects Auto-pass while P1 holds priority");
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(waiting_player(&runner), P0);
    assert_eq!(runner.life(P0), 20, "finishing the request stops this run");
    assert!(!runner.state().auto_pass.contains_key(&P0));
    assert!(record(&runner, P0).is_none(), "the record retires too");
    // CR 117.3d + CR 117.4: the standing mode still authorizes the response
    // window, despite Counterspell, and its ordinary pass resolves Bolt.
    let actions = engine::ai_support::legal_actions(runner.state());
    assert!(engine::ai_support::auto_pass_recommended_for_viewer(
        runner.state(),
        P0,
        &actions,
    ));
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes Bolt");
    assert_eq!(runner.life(P0), 17);
}

/// Sync lag: an armed request that arrives before the seat's mode does is
/// already reaction-aware, and the mode arriving later changes nothing.
#[test]
fn pass_turn_request_before_the_mode_is_reaction_aware_from_install() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, false);
    runner
        .act(armed())
        .expect("P0 installs the request under Standard");
    assert!(record(&runner, P0).is_some(), "the request is recorded");
    fewer_stops_p0(&mut runner);
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(runner.life(P0), 17, "no response: Bolt was passed");
    assert!(runner.state().auto_pass.contains_key(&P0));
}

/// What each seat's Pass turn press sends: "Fewer stops" arms the request, any
/// other mode sends the plain request.
fn press_for(mode: PriorityPassingMode) -> GameAction {
    match mode {
        PriorityPassingMode::SkipLowUseWindows => armed(),
        PriorityPassingMode::Standard
        | PriorityPassingMode::FullControl
        | PriorityPassingMode::AutoPass => plain(),
    }
}

/// Three seats, one on "Fewer stops": only that seat gets the new behaviour.
/// P2 casts Bolt at P0; P0 (Fewer stops, nothing to respond with) passes it
/// through, and P1 (Standard, its plain press) stops the run.
fn three_seat_run(modes: [PriorityPassingMode; 3]) -> GameRunner {
    let Some(db) = shared_card_db() else {
        panic!("integration card fixture is required")
    };
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P2, ManaColor::Red);
    let bolt = scenario.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    for (index, mode) in modes.into_iter().enumerate() {
        set_mode(&mut runner, PlayerId(index as u8), mode);
    }
    runner.act(press_for(modes[0])).expect("P0 installs");
    assert_eq!(waiting_player(&runner), P1);
    runner.act(press_for(modes[1])).expect("P1 installs");
    assert_eq!(
        waiting_player(&runner),
        P2,
        "reach guard: P2 holds priority"
    );
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P2 passes");
    runner
}

#[test]
fn pass_turn_three_seats_only_the_fewer_stops_seat_passes_through() {
    if shared_card_db().is_none() {
        return;
    }
    let runner = three_seat_run([
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
        PriorityPassingMode::Standard,
    ]);
    assert!(record(&runner, P0).is_some() && record(&runner, P1).is_none());
    assert_eq!(
        waiting_player(&runner),
        P1,
        "P0 passed the top through; P1 (Standard) stops the run"
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert!(runner.state().auto_pass.contains_key(&P0));
}

#[test]
fn pass_turn_three_seats_the_other_seat_on_fewer_stops_leaves_p0_at_base() {
    if shared_card_db().is_none() {
        return;
    }
    let runner = three_seat_run([
        PriorityPassingMode::Standard,
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
    ]);
    assert!(record(&runner, P0).is_none() && record(&runner, P1).is_some());
    assert_eq!(
        waiting_player(&runner),
        P0,
        "P0 (Standard) stops the run at the opposing Bolt"
    );
    assert_eq!(runner.state().stack.len(), 1);
}

/// P0 activates the mana ability of `source` the way the client does: a land
/// through `TapLandForMana`, any other source through `ActivateManaSource`.
fn tap_for_mana(runner: &mut GameRunner, source: ObjectId) {
    let selection =
        engine::game::mana_sources::activatable_mana_source_selections(runner.state(), P0)
            .into_iter()
            .find(|selection| selection.source.object_id == source)
            .expect("the source exposes its mana action");
    let is_land = runner.state().objects[&source]
        .card_types
        .core_types
        .contains(&CoreType::Land);
    let action = if is_land {
        GameAction::TapLandForMana {
            selection,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        }
    } else {
        GameAction::ActivateManaSource { selection }
    };
    runner.act(action).expect("P0 activates the mana ability");
}

/// P0 holds Counterspell with two Islands, plus Llanowar Elves and Prodigal
/// Pyromancer in play; P1 holds Lightning Bolt.
fn mana_board(db: &CardDatabase) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let island = scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_real_card(P0, "Counterspell", Zone::Hand, db);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let pyromancer = scenario.add_real_card(P0, "Prodigal Pyromancer", Zone::Battlefield, db);
    scenario.add_basic_land(P1, ManaColor::Red);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    (scenario.build(), bolt, elves, pyromancer, island)
}

/// P0 holds the window over an opposing Bolt with a stop consumed.
fn held_with_consumed_stop(runner: &mut GameRunner, bolt: ObjectId) {
    runner
        .act(GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase: Phase::PreCombatMain,
                scope: PhaseStopScope::AllTurns,
            }],
        })
        .expect("P0 sets a stop");
    install_then_opposing_bolt(runner, bolt, armed());
    assert_eq!(
        waiting_player(runner),
        P0,
        "reach guard: P0 holds for its response"
    );
    assert_eq!(
        record(runner, P0).and_then(|rec| rec.consumed_step),
        Some(Phase::PreCombatMain),
        "reach guard: the stop is consumed"
    );
}

/// CR 605.3a: preparing mana for the response keeps the Pass turn, its record
/// and the consumed stop.
#[test]
fn pass_turn_survives_a_mana_ability() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt, elves, _pyromancer, _island) = mana_board(db);
    fewer_stops_p0(&mut runner);
    held_with_consumed_stop(&mut runner, bolt);

    tap_for_mana(&mut runner, elves);

    assert!(
        runner.state().auto_pass.contains_key(&P0),
        "the request is kept"
    );
    assert_eq!(
        record(&runner, P0).and_then(|rec| rec.consumed_step),
        Some(Phase::PreCombatMain),
        "the record and its consumed stop are kept"
    );
    assert_eq!(waiting_player(&runner), P0);
}

/// An activation that is not a mana ability is a deliberate action and ends
/// the request, as it does at the base.
#[test]
fn pass_turn_ends_with_a_non_mana_activation() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt, _elves, pyromancer, _island) = mana_board(db);
    fewer_stops_p0(&mut runner);
    held_with_consumed_stop(&mut runner, bolt);
    assert!(runner.state().auto_pass.contains_key(&P0), "reach guard");

    runner
        .act(GameAction::ActivateAbility {
            source_id: pyromancer,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("P0 activates Prodigal Pyromancer");

    assert!(!runner.state().auto_pass.contains_key(&P0));
    assert!(record(&runner, P0).is_none());
}

/// Reversing a tap is not a mana ability, so it ends the request.
#[test]
fn pass_turn_ends_with_an_untap_of_a_land() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt, _elves, _pyromancer, island) = mana_board(db);
    fewer_stops_p0(&mut runner);
    held_with_consumed_stop(&mut runner, bolt);
    tap_for_mana(&mut runner, island);
    assert!(
        runner.state().auto_pass.contains_key(&P0),
        "reach guard: tapping kept the request"
    );

    runner
        .act(GameAction::UntapLandForMana { object_id: island })
        .expect("P0 reverses the tap");

    assert!(!runner.state().auto_pass.contains_key(&P0));
    assert!(record(&runner, P0).is_none());
}

/// Parity: a Standard seat's plain request is still ended by a mana ability.
#[test]
fn pass_turn_standard_seat_request_is_still_ended_by_a_mana_ability() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt, elves, _pyromancer, _island) = mana_board(db);
    install_then_opposing_bolt(&mut runner, bolt, plain());
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: the opposing top ends the run"
    );
    assert!(runner.state().auto_pass.contains_key(&P0), "reach guard");

    tap_for_mana(&mut runner, elves);

    assert!(!runner.state().auto_pass.contains_key(&P0));
}

/// A trigger seen for the first time is no loop, so two turn-boundary requests
/// pass it like any other object. P1 (active) casts Elvish Visionary; P0 (Fewer stops, nothing to
/// respond with) passes the creature spell; its "When this creature enters,
/// draw a card." trigger goes on the stack; P1 then installs a request of its
/// own. P0, with nothing to respond with, passes the trigger and it resolves.
#[test]
fn pass_turn_two_requests_pass_a_trigger_that_has_not_come_round() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P1, ManaColor::Green);
    scenario.add_basic_land(P1, ManaColor::Green);
    let visionary = scenario.add_real_card(P1, "Elvish Visionary", Zone::Hand, db);
    scenario.add_real_card(P1, "Plains", Zone::Library, db);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    fewer_stops_p0(&mut runner);
    let commit = runner.cast(visionary).commit();
    drop(commit);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes the creature spell");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: P0 answers the creature spell"
    );

    runner.act(armed()).expect("P0 installs the request");
    assert_eq!(
        waiting_player(&runner),
        P1,
        "reach guard: the trigger waits on P1"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the trigger is on the stack"
    );
    let hand_before = runner.state().players[1].hand.len();

    runner.act(plain()).expect("P1 installs a request");

    assert_eq!(
        runner.state().players[1].hand.len(),
        hand_before + 1,
        "the trigger resolved: nothing handed P0 the window"
    );
}

/// Two Soul Warden triggers put on the stack together are one event, not a
/// trigger come round: a Pass turn passes both. Soul Warden: "Whenever another
/// creature enters, you gain 1 life." Raise the Alarm: "Create two 1/1 white
/// Soldier creature tokens."
#[test]
fn pass_turn_passes_identical_triggers_that_went_on_the_stack_together() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P1, ManaColor::White);
    scenario.add_basic_land(P1, ManaColor::White);
    scenario.add_creature_from_oracle(
        P1,
        "Soul Warden",
        1,
        1,
        "Whenever another creature enters, you gain 1 life.",
    );
    let alarm = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Raise the Alarm",
            true,
            "Create two 1/1 white Soldier creature tokens.",
        )
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    fewer_stops_p0(&mut runner);
    let life_before = runner.state().players[1].life;
    drop(runner.cast(alarm).commit());
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner.act(armed()).expect("P0 installs the request");
    if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        let order = (0..triggers.len()).collect();
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("P1 orders its triggers");
    }
    assert_eq!(
        runner.state().stack.len(),
        2,
        "reach guard: both triggers are on the stack, got {:?}",
        runner.state().waiting_for
    );

    // P1 passes each by hand, so the record stays live to read.
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(
        runner.state().players[1].life,
        life_before + 2,
        "both triggers resolved: nothing handed P0 the window"
    );
    assert_eq!(
        rounds_of(&runner, "Soul Warden"),
        1,
        "triggers put on the stack together are one round"
    );
}

/// A creature spell cast after an earlier Soul Warden trigger starts something
/// new: the next trigger is not that one come round. Soul Warden: "Whenever
/// another creature enters, you gain 1 life."
#[test]
fn pass_turn_passes_the_same_trigger_from_a_later_creature_spell() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(
        P1,
        "Soul Warden",
        1,
        1,
        "Whenever another creature enters, you gain 1 life.",
    );
    // Non-card names: only their entering matters, and they cost nothing.
    let first = scenario
        .add_creature_to_hand(P1, "First Recruit", 1, 1)
        .id();
    let second = scenario
        .add_creature_to_hand(P1, "Second Recruit", 1, 1)
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    fewer_stops_p0(&mut runner);
    let life_before = runner.state().players[1].life;
    drop(runner.cast(first).commit());
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner.act(armed()).expect("P0 installs the request");
    assert_eq!(runner.state().stack.len(), 1, "reach guard: the trigger");
    // P1 passes its trigger; P0's request passes it too and it resolves.
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(runner.state().players[1].life, life_before + 1);
    assert!(
        runner.state().auto_pass.contains_key(&P0),
        "reach guard: the request is still running"
    );

    drop(runner.cast(second).commit());
    // P1 passes the spell and then its trigger; P0's request passes both.
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the second trigger"
    );
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(
        runner.state().players[1].life,
        life_before + 2,
        "the second trigger resolved: nothing handed P0 the window"
    );
    assert_eq!(rounds_of(&runner, "Soul Warden"), 1, "a new chain");
}

/// Raise the Alarm cast over a creature spell, against Soul Warden: the token
/// triggers are passed first, and the creature's own trigger afterwards is not
/// theirs come round, because the seat passed a spell in between. Soul Warden:
/// "Whenever another creature enters, you gain 1 life." Raise the Alarm:
/// "Create two 1/1 white Soldier creature tokens."
#[test]
fn pass_turn_passes_the_trigger_of_a_spell_that_was_under_the_tokens() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(
        P1,
        "Soul Warden",
        1,
        1,
        "Whenever another creature enters, you gain 1 life.",
    );
    let recruit = scenario
        .add_creature_to_hand(P1, "First Recruit", 1, 1)
        .id();
    let alarm = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Raise the Alarm",
            true,
            "Create two 1/1 white Soldier creature tokens.",
        )
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    fewer_stops_p0(&mut runner);
    let life_before = runner.state().players[1].life;
    drop(runner.cast(recruit).commit());
    drop(runner.cast(alarm).commit());
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner.act(armed()).expect("P0 installs the request");
    // P1 passes everything by hand; P0's request passes what is not held.
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { player } if player == P1 => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("P1 passes");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("P1 orders its triggers");
            }
            _ => break,
        }
    }

    assert!(
        runner.state().stack.is_empty(),
        "nothing handed P0 a window, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().players[1].life, life_before + 3);
    assert_eq!(
        rounds_of(&runner, "Soul Warden"),
        1,
        "the creature's trigger started a new chain"
    );
}

/// A second instant cast while the first is still on the stack starts something
/// new: its magecraft trigger is not the first one come round, although the seat
/// never passed a spell in between. Witherbloom Apprentice: "Magecraft —
/// Whenever you cast or copy an instant or sorcery spell, each opponent loses 1
/// life and you gain 1 life."
#[test]
fn pass_turn_passes_the_trigger_of_a_second_spell_cast_over_the_first() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(
        P1,
        "Witherbloom Apprentice",
        2,
        2,
        "Magecraft — Whenever you cast or copy an instant or sorcery spell, each opponent loses 1 life and you gain 1 life.",
    );
    // Non-card names: only their being cast matters, and they cost nothing.
    let first = scenario
        .add_spell_to_hand_from_oracle(P1, "First Whim", true, "You gain 1 life.")
        .id();
    let second = scenario
        .add_spell_to_hand_from_oracle(P1, "Second Whim", true, "You gain 1 life.")
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    fewer_stops_p0(&mut runner);
    let life_before = runner.state().players[0].life;
    drop(runner.cast(first).commit());
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner.act(armed()).expect("P0 installs the request");
    assert_eq!(
        runner.life(P0),
        life_before - 1,
        "reach guard: first trigger"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: first spell waits"
    );

    drop(runner.cast(second).commit());
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(
        runner.life(P0),
        life_before - 2,
        "the second trigger resolved: nothing handed P0 the window"
    );
    assert_eq!(
        rounds_of(&runner, "Witherbloom Apprentice"),
        1,
        "the second cast started a new chain"
    );
}

/// How many rounds P0's live record has counted for `source`'s trigger.
fn rounds_of(runner: &GameRunner, source: &str) -> u8 {
    rounds_for(runner, P0, source)
}

/// How many rounds `seat`'s live record has counted for `source`'s trigger.
fn rounds_for(runner: &GameRunner, seat: PlayerId, source: &str) -> u8 {
    record(runner, seat)
        .expect("the record is live")
        .passed_triggers
        .iter()
        .find(|passed| passed.source_name == source)
        .expect("the trigger was passed")
        .rounds
}

/// Two Tendershoot Dryads and one Soul Warden are a finite chain, not a loop:
/// each Dryad's token brings the Warden round again, twice. Tendershoot Dryad:
/// "At the beginning of each upkeep, create a 1/1 green Saproling creature
/// token." Soul Warden: "Whenever another creature enters, you gain 1 life."
#[test]
fn pass_turn_does_not_hold_a_finite_chain_from_two_dryads() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    for _ in 0..2 {
        scenario.add_creature_from_oracle(
            P1,
            "Tendershoot Dryad",
            2,
            2,
            "At the beginning of each upkeep, create a 1/1 green Saproling creature token.",
        );
    }
    scenario.add_creature_from_oracle(
        P1,
        "Soul Warden",
        1,
        1,
        "Whenever another creature enters, you gain 1 life.",
    );
    let mut runner = scenario.build();
    fewer_stops_p0(&mut runner);
    // Play P0's end step out to P1's upkeep, where both Dryads trigger.
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("P1 orders its triggers");
            }
            _ if runner.state().stack.len() == 2 => break,
            _ => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
        }
    }
    assert_eq!(
        runner.state().phase,
        Phase::Upkeep,
        "reach guard: P1's upkeep"
    );
    assert_eq!(runner.state().active_player, P1);
    let life_before = runner.state().players[1].life;
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner.act(armed()).expect("P0 installs the request");
    pass_p1_until_the_stack_empties(&mut runner);

    assert!(
        runner.state().stack.is_empty(),
        "nothing handed P0 a window, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().players[1].life, life_before + 2);
}

/// One spell that makes five tokens at once is one round, not five: no hold.
/// Secure the Wastes: "Create X 1/1 white Warrior creature tokens." Soul Warden:
/// "Whenever another creature enters, you gain 1 life."
#[test]
fn pass_turn_five_triggers_from_one_event_are_one_round() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(
        P1,
        "Soul Warden",
        1,
        1,
        "Whenever another creature enters, you gain 1 life.",
    );
    for _ in 0..6 {
        scenario.add_basic_land(P1, ManaColor::White);
    }
    let wastes = scenario.add_real_card(P1, "Secure the Wastes", Zone::Hand, db);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    fewer_stops_p0(&mut runner);
    let life_before = runner.state().players[1].life;
    drop(runner.cast(wastes).x(5).commit());
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner.act(armed()).expect("P0 installs the request");
    pass_p1_until_the_stack_empties(&mut runner);

    assert_eq!(
        runner.state().players[1].life,
        life_before + 5,
        "all five triggers resolved without a hold, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(rounds_of(&runner, "Soul Warden"), 1);
}

/// P1 passes by hand and orders its triggers; P0's request passes what is not
/// held.
fn pass_p1_until_the_stack_empties(runner: &mut GameRunner) {
    for _ in 0..24 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { player } if player == P1 => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("P1 passes");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("P1 orders its triggers");
            }
            _ => break,
        }
    }
}

/// Upkeep token makers on P1's side, from the integration fixture: Tendershoot
/// Dryad ("Ascend (If you control ten or more permanents, you get the city's
/// blessing for the rest of the game.)\nAt the beginning of each upkeep, create
/// a 1/1 green Saproling creature token.\nSaprolings you control get +2/+2 as
/// long as you have the city's blessing.") and Verdant Force ("At the beginning
/// of each upkeep, create a 1/1 green Saproling creature token.").
const DRYADS: usize = 4;

/// P1 controls four Tendershoot Dryads, `forces` Verdant Forces and two Soul
/// Wardens ("Whenever another creature enters, you gain 1 life."). P0, on
/// "Fewer stops" with nothing to respond with, is at its own end step. Returns
/// the runner and the Wardens.
fn recurring_upkeep_board(db: &CardDatabase, forces: usize) -> (GameRunner, [ObjectId; 2]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    for _ in 0..DRYADS {
        scenario.add_real_card(P1, "Tendershoot Dryad", Zone::Battlefield, db);
    }
    for _ in 0..forces {
        scenario.add_real_card(P1, "Verdant Force", Zone::Battlefield, db);
    }
    let wardens = [
        scenario.add_real_card(P1, "Soul Warden", Zone::Battlefield, db),
        scenario.add_real_card(P1, "Soul Warden", Zone::Battlefield, db),
    ];
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    fewer_stops_p0(&mut runner);
    (runner, wardens)
}

/// CR 603.3b: P1 answers an ordering prompt with the reverse of the presented
/// order, and the stack keeps that choice: the triggers just placed, bottom
/// first, come from the sources in the chosen order. Each entry id is
/// allocated as its trigger is placed, so the ids still rise bottom to top
/// under a non-identity order, which the Pass turn cutoff relies on.
fn order_reversed(runner: &mut GameRunner, triggers: &[PendingTriggerSummary]) {
    let order: Vec<usize> = (0..triggers.len()).rev().collect();
    let chosen: Vec<ObjectId> = order.iter().map(|&i| triggers[i].source_id).collect();
    let below = runner.state().stack.len();
    runner
        .act(GameAction::OrderTriggers { order })
        .expect("P1 orders its triggers");
    let (placed, ids): (Vec<ObjectId>, Vec<ObjectId>) = runner
        .state()
        .stack
        .iter()
        .skip(below)
        .map(|entry| (entry.source_id, entry.id))
        .unzip();
    assert_eq!(placed, chosen, "the stack keeps P1's chosen order");
    assert!(
        ids.windows(2).all(|pair| pair[0].0 < pair[1].0),
        "entry ids rise in stack order: {ids:?}"
    );
}

/// Plays P0's end step out to P1's upkeep through public passes, until each of
/// the `producers` has its upkeep trigger on the stack. CR 603.3b: an ordering
/// prompt is answered in reverse and checked on the stack; the engine places a
/// group whose triggers have the same effect without asking, so distinct
/// producers alone do not make a prompt. Returns how many triggers P1 was asked
/// to order, if it was asked.
fn reach_p1_upkeep(runner: &mut GameRunner, producers: usize) -> Option<usize> {
    let mut ordered = None;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers {
                player, triggers, ..
            } => {
                assert_eq!(player, P1, "P1 orders its own triggers");
                if ordered.is_none() {
                    let sources: std::collections::HashSet<ObjectId> =
                        triggers.iter().map(|trigger| trigger.source_id).collect();
                    assert_eq!(
                        sources.len(),
                        triggers.len(),
                        "reach guard: each upkeep trigger has its own producer"
                    );
                    ordered = Some(triggers.len());
                }
                order_reversed(runner, &triggers);
            }
            WaitingFor::Priority { .. } if runner.state().stack.len() == producers => break,
            _ => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
        }
    }
    assert_eq!(
        (runner.state().phase, runner.state().active_player),
        (Phase::Upkeep, P1),
        "reach guard: P1's upkeep"
    );
    assert_eq!(waiting_player(runner), P1, "reach guard: P1 holds priority");
    let sources: std::collections::HashSet<ObjectId> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(
        (runner.state().stack.len(), sources.len()),
        (producers, producers),
        "reach guard: one upkeep trigger from each producer"
    );
    if let Some(n) = ordered {
        assert_eq!(n, producers, "P1 ordered every upkeep trigger at once");
    }
    ordered
}

/// CR 603.3b: P1's Verdant Force ("At the beginning of each upkeep, create a
/// 1/1 green Saproling creature token.") and Fountain of Renewal ("At the
/// beginning of your upkeep, you gain 1 life.") trigger together with different
/// effects, so P1 is asked to order them. The reversed order is kept on the
/// stack, and both triggers then resolve.
#[test]
fn pass_turn_upkeep_triggers_with_different_effects_are_ordered_by_p1() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    scenario.add_creature_from_oracle(
        P1,
        "Verdant Force",
        7,
        7,
        "At the beginning of each upkeep, create a 1/1 green Saproling creature token.",
    );
    scenario.add_artifact_from_oracle(
        P1,
        "Fountain of Renewal",
        "At the beginning of your upkeep, you gain 1 life.\n{3}, Sacrifice this artifact: Draw a card.",
    );
    let mut runner = scenario.build();

    assert_eq!(reach_p1_upkeep(&mut runner, 2), Some(2));
    let life_before = runner.state().players[1].life;
    let battlefield_before = runner.state().battlefield.len();
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().players[1].life, life_before + 1);
    assert_eq!(runner.state().battlefield.len(), battlefield_before + 1);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// One window handed back to its seat: how many tokens had entered, how many Warden
/// triggers were stacked together on top, and the rounds the record counted.
#[derive(Debug, PartialEq, Eq)]
struct HandBack {
    tokens: usize,
    wardens_on_top: usize,
    rounds: u8,
}

/// P1 passes by hand and orders its triggers until the stack is empty. Every
/// window handed to P0 with the stack non-empty is recorded, then answered by
/// `answer` (P0's explicit pass, by default). Any ordering prompt is answered
/// in reverse and the chosen order checked on the stack. Tokens are counted
/// from `battlefield_before`, the battlefield size the caller took before P1's
/// first pass, so a batch that resolves while the request is installed counts.
fn run_upkeep(
    runner: &mut GameRunner,
    wardens: [ObjectId; 2],
    battlefield_before: usize,
    mut answer: impl FnMut(&mut GameRunner),
) -> Vec<HandBack> {
    let mut hand_backs = Vec::new();
    for _ in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => order_reversed(runner, &triggers),
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { player } if player == P1 => {
                runner.act(GameAction::PassPriority).expect("P1 passes");
            }
            WaitingFor::Priority { player } if player == P0 => {
                let state = runner.state();
                hand_backs.push(HandBack {
                    tokens: state.battlefield.len() - battlefield_before,
                    wardens_on_top: state
                        .stack
                        .iter()
                        .rev()
                        .take_while(|entry| wardens.contains(&entry.source_id))
                        .count(),
                    rounds: rounds_of(runner, "Soul Warden"),
                });
                answer(runner);
            }
            ref other => panic!("unexpected prompt {other:?}"),
        }
    }
    assert!(
        runner.state().stack.is_empty(),
        "reach guard: the upkeep stack emptied"
    );
    hand_backs
}

fn p0_passes(runner: &mut GameRunner) {
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes the window it was handed");
}

/// The window handed back for batch `tokens`: its two Warden triggers stacked
/// together, after four counted rounds.
fn spent_batch(tokens: usize) -> HandBack {
    HandBack {
        tokens,
        wardens_on_top: 2,
        rounds: 4,
    }
}

/// CR 117.3d + CR 603.3b: four Dryads and a Verdant Force make five token
/// batches; each puts two Soul Warden triggers on the stack together. The first
/// four Warden rounds are passed, the fifth is handed back once, and P0's
/// explicit pass of it also passes its sibling: the round is acknowledged.
#[test]
fn pass_turn_hands_back_the_fifth_batch_once() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, wardens) = recurring_upkeep_board(db, 1);
    let _ = reach_p1_upkeep(&mut runner, DRYADS + 1);
    let life_before = runner.state().players[1].life;
    let tokens_before = runner.state().battlefield.len();
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner
        .act(armed())
        .expect("P0 arms its Pass turn at P1's upkeep");

    let hand_backs = run_upkeep(&mut runner, wardens, tokens_before, p0_passes);

    assert_eq!(
        hand_backs,
        [spent_batch(5)],
        "only batch five comes back, and only once"
    );
    assert_eq!(runner.state().battlefield.len() - tokens_before, 5);
    assert_eq!(
        runner.state().players[1].life,
        life_before + 10,
        "both of batch five's triggers resolved"
    );
    assert!(
        runner.state().auto_pass.contains_key(&P0),
        "the request runs on"
    );
    assert_eq!(rounds_of(&runner, "Soul Warden"), 4);
}

/// A second Verdant Force makes a sixth batch, allocated after P0 acknowledged
/// the fifth: it is handed back once of its own, and its sibling is passed.
#[test]
fn pass_turn_hands_back_a_later_batch_once_of_its_own() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, wardens) = recurring_upkeep_board(db, 2);
    let _ = reach_p1_upkeep(&mut runner, DRYADS + 2);
    let life_before = runner.state().players[1].life;
    let tokens_before = runner.state().battlefield.len();
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner
        .act(armed())
        .expect("P0 arms its Pass turn at P1's upkeep");

    let hand_backs = run_upkeep(&mut runner, wardens, tokens_before, p0_passes);

    let of_batch = |tokens: usize| hand_backs.iter().filter(|hb| hb.tokens == tokens).count();
    assert_eq!(
        hand_backs.first(),
        Some(&spent_batch(5)),
        "batch five comes back first"
    );
    assert_eq!(of_batch(5), 1, "batch five comes back once");
    assert_eq!(
        of_batch(6),
        1,
        "batch six, allocated after the acknowledgement, comes back once"
    );
    assert_eq!(hand_backs, [spent_batch(5), spent_batch(6)]);
    assert_eq!(runner.state().battlefield.len() - tokens_before, 6);
    assert_eq!(runner.state().players[1].life, life_before + 12);
}

/// CR 117.3d + CR 723.5: a standing Auto-pass outranks the recurring-trigger
/// hand-back, both where the runner drives the seat and where the window's
/// recommendation is published.
#[test]
fn pass_turn_standing_auto_pass_overrides_a_spent_recurrence() {
    let Some(db) = shared_card_db() else { return };

    // The runner: Auto-pass selected right after arming; the record still
    // spends its rounds, and batch five is passed like the others.
    let (mut runner, wardens) = recurring_upkeep_board(db, 1);
    let _ = reach_p1_upkeep(&mut runner, DRYADS + 1);
    let life_before = runner.state().players[1].life;
    let battlefield_before = runner.state().battlefield.len();
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner
        .act(armed())
        .expect("P0 arms its Pass turn at P1's upkeep");
    engine::game::engine::select_priority_passing_mode(
        runner.state_mut(),
        P0,
        PriorityPassingMode::AutoPass,
    )
    .expect("P0 selects Auto-pass");
    let hand_backs = run_upkeep(&mut runner, wardens, battlefield_before, p0_passes);
    assert!(
        hand_backs.is_empty(),
        "the standing pass took every window, got {hand_backs:?}"
    );
    assert_eq!(runner.state().players[1].life, life_before + 10);
    assert_eq!(
        rounds_of(&runner, "Soul Warden"),
        4,
        "reach guard: the rounds were spent before batch five"
    );

    // The published recommendation: at batch five's hand-back under "Fewer
    // stops", selecting Auto-pass makes the held window one to pass.
    let (mut runner, wardens) = recurring_upkeep_board(db, 1);
    let _ = reach_p1_upkeep(&mut runner, DRYADS + 1);
    let battlefield_before = runner.state().battlefield.len();
    runner.act(GameAction::PassPriority).expect("P1 passes");
    runner
        .act(armed())
        .expect("P0 arms its Pass turn at P1's upkeep");
    let mut recommended = Vec::new();
    let hand_backs = run_upkeep(&mut runner, wardens, battlefield_before, |runner| {
        let recommended_in = |state: &engine::types::game_state::GameState| {
            let actions = engine::ai_support::legal_actions(state);
            engine::ai_support::auto_pass_recommended_for_viewer(state, P0, &actions)
        };
        // The same held window with P0's standing mode on Auto-pass.
        let mut on_auto_pass = runner.state().clone();
        on_auto_pass
            .priority_passing_modes
            .insert(P0, PriorityPassingMode::AutoPass);
        recommended.push((
            recommended_in(runner.state()),
            recommended_in(&on_auto_pass),
        ));
        p0_passes(runner);
    });
    assert_eq!(hand_backs, [spent_batch(5)], "reach guard: batch five held");
    assert_eq!(
        recommended,
        [(false, true)],
        "held under Fewer stops, recommended under Auto-pass"
    );
}

fn view_of(runner: &mut GameRunner, viewer: PlayerId) -> ViewerInteraction {
    // A second view of the same runner finds the authority already bound.
    let _ = bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("pass-turn".to_string()),
    );
    let state = runner.state();
    let filtered = filter_state_for_viewer(state, viewer);
    derive_viewer_interaction(state, &filtered, viewer)
}

/// The viewer's interaction names the object its armed Pass turn is held for,
/// and only that viewer's; a plain request publishes none. CR 117.3d.
#[test]
fn pass_turn_publishes_the_object_it_is_held_for() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, true);
    fewer_stops_p0(&mut runner);
    install_then_opposing_bolt(&mut runner, bolt, armed());
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: held for the response"
    );

    let view = view_of(&mut runner, P0);
    assert_eq!(view.pass_turn_response_to, Some(bolt.0));
    assert!(!view.auto_pass_recommended, "the window is the viewer's");

    let opponent = view_of_unbound_opponent(&runner);
    assert_eq!(
        opponent.pass_turn_response_to, None,
        "another viewer is told nothing"
    );
}

fn view_of_unbound_opponent(runner: &GameRunner) -> ViewerInteraction {
    let state = runner.state();
    let filtered = filter_state_for_viewer(state, P1);
    derive_viewer_interaction(state, &filtered, P1)
}

/// Parity: the same window after a Standard seat's plain press publishes no
/// reason.
#[test]
fn pass_turn_publishes_nothing_for_a_standard_seat() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, true);
    install_then_opposing_bolt(&mut runner, bolt, plain());
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: the base run stops"
    );
    assert!(record(&runner, P0).is_none());

    let view = view_of(&mut runner, P0);
    assert_eq!(view.pass_turn_response_to, None);
}

// ---------------------------------------------------------------------------
// Pass turn on a Mindslaver turn (CR 723.5), through the public actions only
// ---------------------------------------------------------------------------

/// Three seats: P0 is the controller, P1 the controlled seat (the active player
/// of the controlled turn), P2 the owner of the recurring trigger. P0 activates
/// Mindslaver ("{4}, {T}, Sacrifice Mindslaver: You control target player during
/// that player's next turn. (You see all cards that player could see and make
/// all decisions for them.)") on P1 and selects "Fewer stops". P2 controls four
/// Tendershoot Dryads ("Ascend (If you control ten or more permanents, you get
/// the city's blessing for the rest of the game.)\nAt the beginning of each
/// upkeep, create a 1/1 green Saproling creature token.\nSaprolings you control
/// get +2/+2 as long as you have the city's blessing."), one Verdant Force ("At
/// the beginning of each upkeep, create a 1/1 green Saproling creature token.")
/// and one Soul Warden ("Whenever another creature enters, you gain 1 life.").
///
/// The recurrence needs five rounds of one trigger with no spell, ability or
/// land of a player's between them (a spell or ability on the stack makes
/// `priority::note_pass` forget the chain, and so does any other action at the
/// action boundary, a land play included), so the chain is the upkeep token makers' triggers: each of the
/// five Saprolings fires the Warden once, one batch at a time. Plays public
/// passes from P0's main phase to P1's upkeep, where P2's five upkeep triggers
/// are on the stack and P1 holds priority, and returns the runner, the Warden
/// and the battlefield size at that point.
fn controlled_recurring_upkeep(db: &CardDatabase) -> (GameRunner, ObjectId, usize) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    for _ in 0..DRYADS {
        scenario.add_real_card(P2, "Tendershoot Dryad", Zone::Battlefield, db);
    }
    scenario.add_real_card(P2, "Verdant Force", Zone::Battlefield, db);
    let warden = scenario.add_real_card(P2, "Soul Warden", Zone::Battlefield, db);
    fill_libraries(&mut scenario, db, &[P0, P1, P2]);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    runner
        .activate(mindslaver, 0)
        .target_player(P1)
        .pay_with(&[mindslaver])
        .resolve();
    let scheduled = &runner.state().scheduled_turn_controls;
    assert_eq!(scheduled.len(), 1, "reach guard: the activation resolved");
    assert_eq!(scheduled[0].target_player, P1);
    assert_eq!(scheduled[0].controller, P0);

    // "Fewer stops" is the mode the client arms the reaction-aware request from.
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::SkipLowUseWindows,
            boundary: None,
        },
    )
    .expect("a seat may always set its own mode");

    // From P0's main phase to P1's upkeep: three seats pass in every step, so
    // the bound is generous. P2 orders its five triggers if it is asked to.
    for _ in 0..96 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => order_reversed(&mut runner, &triggers),
            WaitingFor::Priority { player }
                if player == P1
                    && runner.state().phase == Phase::Upkeep
                    && runner.state().active_player == P1
                    && runner.state().stack.len() == DRYADS + 1 =>
            {
                break
            }
            _ => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("the window passes");
            }
        }
    }
    let state = runner.state();
    assert_eq!(
        (state.phase, state.active_player),
        (Phase::Upkeep, P1),
        "reach guard: P1's upkeep"
    );
    assert_eq!(
        waiting_player(&runner),
        P1,
        "reach guard: P1 holds priority"
    );
    assert_eq!(state.turn_decision_controller, Some(P0));
    for (seat, answers) in [(P0, P0), (P1, P0), (P2, P2)] {
        assert_eq!(
            authorized_submitter_for_player(state, seat),
            answers,
            "reach guard: {seat:?} is answered for by {answers:?}"
        );
    }
    assert_eq!(state.stack.len(), DRYADS + 1);
    assert!(
        state.stack.iter().all(|entry| entry.controller == P2),
        "reach guard: the stack holds P2's upkeep triggers only"
    );
    let battlefield_before = state.battlefield.len();
    (runner, warden, battlefield_before)
}

/// CR 723.5: only the player who answers for the controlled seat arms its Pass
/// turn (P1 is the seat the controller answers for, and P2 is no authorized
/// submitter of P1's window). P1 and P2 are refused, and nothing was stored by the refusals; P0's
/// request lands on the controlled seat as a reaction-aware record installed by
/// P0, and P1, with no response of its own, has its first window passed.
fn arm_through_the_controller(runner: &mut GameRunner) {
    for seat in [P1, P2] {
        let refused = apply(runner.state_mut(), seat, armed());
        assert!(
            matches!(refused, Err(EngineError::WrongPlayer)),
            "{seat:?} does not answer for P1's window, so its request is refused"
        );
    }
    assert!(
        runner.state().auto_pass.is_empty() && runner.state().pass_turn_shortcuts.is_empty(),
        "the refusals stored nothing"
    );

    let result = runner
        .act(armed())
        .expect("P0 arms the Pass turn of the seat it controls");
    let installed = record(runner, P1).expect("the request left a record on the controlled seat");
    assert_eq!(installed.installer, P0, "the controller installed it");
    assert!(record(runner, P0).is_none() && record(runner, P2).is_none());
    assert_eq!(
        runner.state().auto_pass.keys().copied().collect::<Vec<_>>(),
        vec![P1],
        "the request is stored under the controlled seat"
    );
    assert_eq!(
        waiting_player(runner),
        P2,
        "reach guard: P1 has no response, so its first window was passed"
    );
    assert_eq!(result.waiting_for, runner.state().waiting_for);
}

/// `seat` pre-commits to pass Soul Warden's trigger: a public `SetPriorityYield`
/// stored under the submitting seat. The Warden's trigger is on the stack, as
/// the latch needs.
fn yield_to_the_warden(runner: &mut GameRunner, seat: PlayerId, warden: ObjectId) {
    apply(
        runner.state_mut(),
        seat,
        GameAction::SetPriorityYield {
            op: PriorityYieldOp::Add {
                source_id: warden,
                scope: YieldScope::AllCopies,
            },
        },
    )
    .expect("a seat may always set its own yield");
    // An `AllCopies` add silently does nothing without a latched card id.
    assert_eq!(
        runner
            .state()
            .priority_yields
            .iter()
            .filter(|pre_commitment| pre_commitment.player == seat)
            .count(),
        1,
        "reach guard: the yield is stored under {seat:?}"
    );
}

fn top_is_a_warden_trigger(runner: &GameRunner, warden: ObjectId) -> bool {
    runner.state().stack.back().is_some_and(|top| {
        top.source_id == warden && matches!(top.kind, StackEntryKind::TriggeredAbility { .. })
    })
}

/// `viewer`'s interaction, taken on a copy of the state: binding the interaction
/// authority writes to the state it binds, and the game goes on after this view.
fn view_in(state: &GameState, viewer: PlayerId) -> ViewerInteraction {
    let mut projected = state.clone();
    bind_interaction_authority(
        &mut projected,
        InteractionSessionId("pass-turn".to_string()),
    )
    .expect("a fresh session binds the live slots");
    let filtered = filter_state_for_viewer(&projected, viewer);
    derive_viewer_interaction(&projected, &filtered, viewer)
}

/// Plays the controlled upkeep out from the armed request, where P1's windows are
/// the runner's to pass and P2 and P0 pass by hand (`GameRunner::act` is the
/// controller's client for P1's window and each seat's own elsewhere).
/// `yielders` yield to the Warden at the first window of a seat other than P1
/// with the Warden's trigger on top. Each window handed back to P1, the
/// controlled seat, is recorded and then answered by `at_hold`, which must pass
/// it or leave the game where it is. An ordering prompt is answered in reverse.
/// The runner's own return for the action that handed the window back must be
/// that same window.
fn run_controlled_upkeep(
    runner: &mut GameRunner,
    warden: ObjectId,
    battlefield_before: usize,
    yielders: &[PlayerId],
    mut at_hold: impl FnMut(&mut GameRunner),
) -> Vec<HandBack> {
    let mut hand_backs = Vec::new();
    let mut returned = runner.state().waiting_for.clone();
    let mut yielded = false;
    for _ in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                order_reversed(runner, &triggers);
                returned = runner.state().waiting_for.clone();
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { player } if player == P1 => {
                assert_eq!(
                    returned,
                    WaitingFor::Priority { player: P1 },
                    "the runner returned the controlled seat's window"
                );
                let state = runner.state();
                hand_backs.push(HandBack {
                    tokens: state.battlefield.len() - battlefield_before,
                    wardens_on_top: state
                        .stack
                        .iter()
                        .rev()
                        .take_while(|entry| entry.source_id == warden)
                        .count(),
                    rounds: rounds_for(runner, P1, "Soul Warden"),
                });
                at_hold(runner);
                returned = runner.state().waiting_for.clone();
            }
            WaitingFor::Priority { .. } => {
                if !yielded && top_is_a_warden_trigger(runner, warden) {
                    for &seat in yielders {
                        yield_to_the_warden(runner, seat, warden);
                    }
                    yielded = true;
                }
                returned = runner
                    .act(GameAction::PassPriority)
                    .expect("the seat passes")
                    .waiting_for;
            }
            ref other => panic!("unexpected prompt {other:?}"),
        }
    }
    assert!(
        runner.state().stack.is_empty(),
        "reach guard: the upkeep stack emptied"
    );
    hand_backs
}

/// The window handed back for the fifth Warden batch: five tokens in, one
/// Warden trigger on top, four rounds counted.
fn held_batch_five() -> HandBack {
    HandBack {
        tokens: 5,
        wardens_on_top: 1,
        rounds: 4,
    }
}

/// What the game publishes at a hand-back to the controlled seat's controller
/// (CR 723.5), and to nobody else: P0 is told the window is its own, names the
/// Warden's trigger on top, and holds the request's cancellation; P1 and P2 are
/// told nothing and cannot submit. The projections are taken on copies.
fn assert_held_for_the_controller(runner: &GameRunner, warden: ObjectId) {
    let state = runner.state();
    let top = state
        .stack
        .back()
        .expect("reach guard: the held window has a trigger on top");
    assert!(
        matches!(
            &top.kind,
            StackEntryKind::TriggeredAbility { source_name, .. } if source_name == "Soul Warden"
        ),
        "reach guard: the trigger on top is Soul Warden's"
    );
    assert_eq!((top.controller, top.source_id), (P2, warden));
    assert_eq!(authorized_submitter_for_player(state, P1), P0);

    let controller = view_in(state, P0);
    assert!(controller.can_submit, "the window is P0's to answer");
    assert!(
        !controller.auto_pass_recommended,
        "the controller is not told to pass the held window"
    );
    assert_eq!(
        controller.pass_turn_response_to,
        Some(top.id.0),
        "the trigger is named to the authorized viewer"
    );
    assert_eq!(
        controller.pass_turn_cancel_seats,
        vec![1],
        "the request armed for P1 is the controller's to cancel"
    );
    for viewer in [P1, P2] {
        let view = view_in(state, viewer);
        assert!(!view.can_submit, "{viewer:?} cannot answer P1's window");
        assert!(!view.auto_pass_recommended);
        assert_eq!(
            view.pass_turn_response_to, None,
            "{viewer:?} is told nothing"
        );
        assert!(view.pass_turn_cancel_seats.is_empty());
    }

    // The controller's filtered state shows the record it installed and the
    // trigger named to it; a bystander's shows no record.
    let seen = filter_state_for_viewer(state, P0);
    assert_eq!(
        seen.pass_turn_shortcuts.get(&P1).map(|rec| rec.installer),
        Some(P0)
    );
    assert!(
        seen.stack
            .iter()
            .any(|entry| Some(entry.id.0) == controller.pass_turn_response_to
                && entry.source_id == warden
                && entry.controller == P2),
        "the named trigger is in the controller's view of the stack"
    );
    assert!(filter_state_for_viewer(state, P2)
        .pass_turn_shortcuts
        .is_empty());
}

/// The same window once the controller's yield covers the Warden: the viewer is
/// told to pass it and no trigger is named; the other seats are unchanged.
fn assert_released_to_the_controller(runner: &GameRunner) {
    let state = runner.state();
    let controller = view_in(state, P0);
    assert!(controller.can_submit);
    assert!(
        controller.auto_pass_recommended,
        "the controller's yield authorizes the pass"
    );
    assert_eq!(controller.pass_turn_response_to, None);
    for viewer in [P1, P2] {
        let view = view_in(state, viewer);
        assert!(!view.can_submit);
        assert!(!view.auto_pass_recommended);
        assert_eq!(view.pass_turn_response_to, None);
    }
}

/// CR 117.3d + CR 723.5 + CR 603.2: P0 arms the controlled seat's Pass turn
/// through the public `SetAutoPass`, and four ordinary rounds of Soul Warden's
/// trigger spend the record. The fifth round, the trigger from the last
/// Saproling, is handed back to the seat that answers for P1: the runner
/// returns P1's window, the controller's view names the trigger, and no other
/// seat is told. This is the engine's own recurrence rule (`pass_turn_hands_back`),
/// not a comprehensive rule: a standing request passes four rounds of one
/// opposing trigger and hands the fifth back.
/// The controller's own explicit pass of the window then ends the round.
#[test]
fn pass_turn_armed_through_the_controller_is_handed_back_to_the_controller() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, warden, battlefield_before) = controlled_recurring_upkeep(db);
    let life_before = runner.life(P2);
    arm_through_the_controller(&mut runner);

    let hand_backs =
        run_controlled_upkeep(&mut runner, warden, battlefield_before, &[], |runner| {
            assert_held_for_the_controller(runner, warden);
            assert_eq!(
                runner.life(P2),
                life_before + 4,
                "reach guard: four Warden rounds were passed, the fifth is the one held"
            );
            p0_passes(runner);
        });

    assert_eq!(
        hand_backs,
        [held_batch_five()],
        "only the fifth round comes back, and only once"
    );
    assert_eq!(runner.state().battlefield.len() - battlefield_before, 5);
    assert_eq!(
        runner.life(P2),
        life_before + 5,
        "the fifth trigger resolved"
    );
    assert!(
        runner.state().auto_pass.contains_key(&P1),
        "the request runs on"
    );
    assert_eq!(rounds_for(&runner, P1, "Soul Warden"), 4);
}

/// CR 723.5: a yield stored by the controlled seat, or by a bystander, is not
/// the controller's pre-commitment, so the fifth round is still handed back and
/// published exactly as without a yield. P1's own yield is inert while P0
/// answers for it; P2, the trigger's own controller, yields to its own Warden.
#[test]
fn a_controlled_seats_own_yield_leaves_the_recurring_trigger_handed_back() {
    let Some(db) = shared_card_db() else { return };
    for yielder in [P1, P2] {
        let (mut runner, warden, battlefield_before) = controlled_recurring_upkeep(db);
        arm_through_the_controller(&mut runner);

        let hand_backs = run_controlled_upkeep(
            &mut runner,
            warden,
            battlefield_before,
            &[yielder],
            |runner| {
                let yields: Vec<PlayerId> = runner
                    .state()
                    .priority_yields
                    .iter()
                    .map(|pre_commitment| pre_commitment.player)
                    .collect();
                assert_eq!(
                    yields,
                    [yielder],
                    "reach guard: only {yielder:?} yielded, never the controller"
                );
                assert_held_for_the_controller(runner, warden);
                p0_passes(runner);
            },
        );

        assert_eq!(
            hand_backs,
            [held_batch_five()],
            "{yielder:?}'s yield does not stop the hand-back"
        );
        assert_eq!(runner.state().battlefield.len() - battlefield_before, 5);
    }
}

/// CR 723.5 + CR 117.3d: the controller's yield is the pre-commitment that
/// counts for the controlled seat's window. Yielded from the first Warden
/// trigger on, the record still spends its four rounds and the fifth is passed
/// like the others, with or without P1's own yield beside it. And yielded at the
/// held window itself, the published recommendation flips with nothing else
/// moving: P0 is told to pass and no trigger is named. The runner half asserts
/// an absence (no hand-back), so the hold that this board produces without a
/// yield is pinned by the first test of this section, on the same board and seed.
#[test]
fn the_controllers_yield_passes_the_recurring_trigger_for_the_controlled_seat() {
    let Some(db) = shared_card_db() else { return };

    // The runner: the controller yielded before the fifth round comes.
    for yielders in [&[P0][..], &[P0, P1][..]] {
        let (mut runner, warden, battlefield_before) = controlled_recurring_upkeep(db);
        let life_before = runner.life(P2);
        arm_through_the_controller(&mut runner);

        let hand_backs =
            run_controlled_upkeep(&mut runner, warden, battlefield_before, yielders, |_| {
                panic!(
                    "{yielders:?}: the controller's yield was not read, a window was handed back"
                )
            });

        assert!(
            hand_backs.is_empty(),
            "{yielders:?}: the controller's yield passed every window, got {hand_backs:?}"
        );
        assert!(
            yielders.iter().all(|seat| runner
                .state()
                .priority_yields
                .iter()
                .any(|pre_commitment| pre_commitment.player == *seat)),
            "{yielders:?}: reach guard: each yielder's yield is stored"
        );
        assert_eq!(
            rounds_for(&runner, P1, "Soul Warden"),
            4,
            "{yielders:?}: reach guard: the rounds were spent, so the yield is what passed the fifth"
        );
        assert_eq!(runner.state().battlefield.len() - battlefield_before, 5);
        assert_eq!(
            runner.life(P2),
            life_before + 5,
            "{yielders:?}: all five resolved"
        );
        assert!(runner.state().auto_pass.contains_key(&P1));
    }

    // The viewer: the controller yields at the held window.
    let (mut runner, warden, battlefield_before) = controlled_recurring_upkeep(db);
    let life_before = runner.life(P2);
    arm_through_the_controller(&mut runner);
    let hand_backs =
        run_controlled_upkeep(&mut runner, warden, battlefield_before, &[], |runner| {
            assert_held_for_the_controller(runner, warden);
            let held: Vec<ObjectId> = runner.state().stack.iter().map(|entry| entry.id).collect();
            for yielder in [P0, P1] {
                yield_to_the_warden(runner, yielder, warden);
                assert_eq!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { player: P1 },
                    "{yielder:?}: a yield is a preference, the window stays"
                );
                let now: Vec<ObjectId> =
                    runner.state().stack.iter().map(|entry| entry.id).collect();
                assert_eq!(now, held, "{yielder:?}: the stack is unchanged");
                assert_released_to_the_controller(runner);
            }
            p0_passes(runner);
        });
    assert_eq!(hand_backs, [held_batch_five()], "reach guard: it was held");
    assert_eq!(runner.state().battlefield.len() - battlefield_before, 5);
    assert_eq!(runner.life(P2), life_before + 5);
}

/// Budget: one evaluation of the viewer's interaction runs the response probe
/// once for the armed seat, and never for a seat that is not armed.
#[test]
fn pass_turn_response_probe_runs_once_per_evaluation_and_only_when_armed() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, true);
    fewer_stops_p0(&mut runner);
    install_then_opposing_bolt(&mut runner, bolt, armed());
    assert!(
        record(&runner, P0).is_some(),
        "reach guard: the seat is armed"
    );

    perf_counters::reset_pass_turn_response_probes();
    let view = view_of(&mut runner, P0);
    assert!(view.pass_turn_response_to.is_some());
    assert_eq!(perf_counters::pass_turn_response_probes(), 1);

    let (mut standard, bolt) = board(db, true);
    install_then_opposing_bolt(&mut standard, bolt, plain());
    perf_counters::reset_pass_turn_response_probes();
    let _ = view_of(&mut standard, P0);
    assert_eq!(
        perf_counters::pass_turn_response_probes(),
        0,
        "a seat that is not armed never probes"
    );
}

/// CancelAutoPass removes the record with the request (a seat cancels its own
/// request as ever: its installer is the seat itself).
#[test]
fn pass_turn_record_is_removed_by_cancel() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt) = board(db, false);
    fewer_stops_p0(&mut runner);
    runner.act(armed()).expect("P0 installs the request");
    assert_eq!(
        record(&runner, P0).map(|rec| rec.installer),
        Some(P0),
        "reach guard: the seat installed its own request"
    );
    assert!(runner.state().auto_pass.contains_key(&P0));

    apply(runner.state_mut(), P0, GameAction::CancelAutoPass).expect("cancel is always legal");

    assert!(runner.state().auto_pass.is_empty());
    assert!(runner.state().pass_turn_shortcuts.is_empty());
}

/// An end-of-turn request ends at the next turn start; its record goes with it.
#[test]
fn pass_turn_record_ends_at_the_next_turn_start() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt) = board(db, false);
    fewer_stops_p0(&mut runner);
    runner.act(armed()).expect("P0 installs the request");
    assert!(
        record(&runner, P0).is_some() && runner.state().auto_pass.contains_key(&P0),
        "reach guard: the record is live before the boundary"
    );

    // Play the turn out with real passes until the next turn starts.
    let turn = runner.state().turn_number;
    for _ in 0..80 {
        if runner.state().turn_number != turn {
            break;
        }
        runner
            .pass_holding_team()
            .expect("the turn advances through public passes");
    }
    assert_ne!(
        runner.state().turn_number,
        turn,
        "reach guard: the next turn began"
    );

    assert!(runner.state().auto_pass.is_empty());
    assert!(runner.state().pass_turn_shortcuts.is_empty());
}

/// DEFENSIVE (the shape is not produced by a play-through): a record whose live
/// request is an `UntilStackEmpty` does not survive the turn-start retain.
/// The only writer of "record + `UntilStackEmpty` under one key" is the
/// stack-resolution session overlay (`install_stack_resolution_session` in
/// `store_direct_auto_pass_request`), and a session is stack-bound and is torn
/// down when the stack empties, while `start_next_turn` requires an empty stack;
/// so no engine path reaches a turn start in this state. The test pins the
/// retain predicate itself (mode equality, not mere presence of the key).
#[test]
fn pass_turn_record_does_not_outlive_its_request_at_turn_start() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt) = board(db, false);
    fewer_stops_p0(&mut runner);
    runner.act(armed()).expect("P0 installs the request");
    let kept = AutoPassMode::UntilStackEmpty {
        initial_stack_len: 0,
        policy: Default::default(),
    };
    runner.state_mut().auto_pass.insert(P0, kept);
    assert!(
        record(&runner, P0).is_some_and(|rec| rec.mode != kept),
        "reach guard: the live request is not the one the record was written for"
    );

    let mut events = Vec::new();
    start_next_turn(runner.state_mut(), &mut events);

    assert_eq!(
        runner.state().auto_pass.get(&P0),
        Some(&kept),
        "reach guard: the turn-start retain kept the overlay request"
    );
    assert!(
        runner.state().pass_turn_shortcuts.is_empty(),
        "a record never outlives the request it was written for"
    );
}

/// CR 117.3d + CR 117.4: an armed Pass turn survives a Resolve-style session.
/// While P0 holds the window over an opposing Bolt, P0 sends `UntilStackEmpty`
/// (the request Resolve All installs through the same session type). The
/// session overlays the standing request and its record; when the session
/// ends the standing request returns WITH its record, and the armed behaviour
/// resumes: over the next opposing Bolt the window is kept for the response and
/// the held object is published (a plain request would publish nothing).
#[test]
fn pass_turn_armed_request_returns_after_a_resolve_session() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_real_card(P0, "Counterspell", Zone::Hand, db);
    scenario.add_basic_land(P1, ManaColor::Red);
    scenario.add_basic_land(P1, ManaColor::Red);
    let first_bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let second_bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    fewer_stops_p0(&mut runner);

    install_then_opposing_bolt(&mut runner, first_bolt, armed());
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: held for the response"
    );
    let standing = record(&runner, P0)
        .expect("reach guard: the armed request left a record")
        .mode;
    assert_eq!(runner.state().auto_pass.get(&P0), Some(&standing));

    runner
        .act(GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        })
        .expect("P0 starts a session that resolves the stack");

    assert!(
        runner.state().stack.is_empty(),
        "the session resolved the Bolt"
    );
    assert_eq!(runner.life(P0), 17);
    assert_eq!(
        runner.state().auto_pass.get(&P0),
        Some(&standing),
        "the standing request returned when the session ended"
    );
    assert!(
        record(&runner, P0).is_some_and(|rec| rec.mode == standing),
        "and its record came back with it"
    );

    // The armed behaviour resumes: over the next Bolt the window is kept for
    // the response and the held object is published.
    assert_eq!(
        waiting_player(&runner),
        P1,
        "reach guard: P1 holds the window"
    );
    cast_bolt(&mut runner, second_bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(waiting_player(&runner), P0, "the window is kept");
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(
        view_of(&mut runner, P0).pass_turn_response_to,
        Some(second_bolt.0),
        "the armed request is live again: the held Bolt is published"
    );
}

/// Prodigal Pyromancer ("{T}: Prodigal Pyromancer deals 1 damage to any
/// target.") on `P1`'s side, `P0` on "Fewer stops" with Lightning Bolt and a
/// Mountain when `p0_bolt`. Returns the runner and the Pyromancer.
fn pyromancer_board(db: &CardDatabase, p0_bolt: bool) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if p0_bolt {
        scenario.add_basic_land(P0, ManaColor::Red);
        scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    }
    let pyromancer = scenario.add_real_card(P1, "Prodigal Pyromancer", Zone::Battlefield, db);
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    fewer_stops_p0(&mut runner);
    (runner, pyromancer)
}

/// P1 activates `pyromancer` at P0 and passes, handing P0 the window with the
/// ability on top of the stack.
fn pyromancer_pings_p0(runner: &mut GameRunner, pyromancer: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: pyromancer,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("P1 activates Prodigal Pyromancer");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            })
            .expect("P1 targets P0");
    }
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the activated ability is on the stack"
    );
    runner.act(GameAction::PassPriority).expect("P1 passes");
}

/// An opposing ACTIVATED ability on top, response possible (P0 holds a
/// castable Lightning Bolt): the armed request keeps the window and the held
/// stack entry is published, whatever its id is (an ability entry is not an
/// object).
#[test]
fn pass_turn_holds_for_an_opposing_activated_ability_it_can_respond_to() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, pyromancer) = pyromancer_board(db, true);
    // P0 arms at its empty window; P1 then activates.
    runner.act(armed()).expect("P0 installs the request");
    assert_eq!(
        waiting_player(&runner),
        P1,
        "reach guard: P1 holds the window"
    );
    pyromancer_pings_p0(&mut runner, pyromancer);

    assert_eq!(waiting_player(&runner), P0, "the window is kept");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the ability has not resolved"
    );
    assert!(record(&runner, P0).is_some() && runner.state().auto_pass.contains_key(&P0));
    let entry = runner.state().stack.back().expect("the ability").id;
    assert_eq!(
        view_of(&mut runner, P0).pass_turn_response_to,
        Some(entry.0),
        "the held stack entry is published"
    );
}

/// The same board where P0 holds nothing: the activated ability is passed.
#[test]
fn pass_turn_passes_an_opposing_activated_ability_it_cannot_respond_to() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, pyromancer) = pyromancer_board(db, false);
    runner.act(armed()).expect("P0 installs the request");
    let life_before = runner.life(P0);
    pyromancer_pings_p0(&mut runner, pyromancer);

    assert!(runner.state().stack.is_empty(), "the ability was passed");
    assert_eq!(runner.life(P0), life_before - 1);
    assert!(runner.state().auto_pass.contains_key(&P0));
}

/// An opposing TRIGGERED ability on top, response possible: P1 casts Elvish
/// Visionary on its own turn (reached through real passes), P0 passes the
/// creature spell by hand, and when P0 arms its Pass turn over the "When this
/// creature enters, draw a card." trigger, the install keeps the window for
/// P0's Lightning Bolt and publishes the held entry.
#[test]
fn pass_turn_install_holds_for_an_opposing_trigger_it_can_respond_to() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    scenario.add_basic_land(P1, ManaColor::Green);
    scenario.add_basic_land(P1, ManaColor::Green);
    let visionary = scenario.add_real_card(P1, "Elvish Visionary", Zone::Hand, db);
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    fewer_stops_p0(&mut runner);

    for _ in 0..80 {
        let state = runner.state();
        if state.active_player == P1
            && state.phase == Phase::PreCombatMain
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1)
        {
            break;
        }
        runner
            .pass_holding_team()
            .expect("the window advances toward P1's main phase");
    }
    assert_eq!(
        runner.state().active_player,
        P1,
        "reach guard: P1's main phase"
    );
    drop(runner.cast(visionary).commit());
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: P0 holds the creature spell"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes the creature spell by hand");
    assert_eq!(
        waiting_player(&runner),
        P1,
        "reach guard: P1 holds the window over its own trigger"
    );
    assert_eq!(runner.state().stack.len(), 1, "reach guard: the trigger");
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: P0 holds over the trigger"
    );

    runner.act(armed()).expect("P0 installs the request");

    assert_eq!(waiting_player(&runner), P0, "the install kept the window");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the trigger has not resolved"
    );
    assert!(record(&runner, P0).is_some());
    let entry = runner.state().stack.back().expect("the trigger").id;
    assert_eq!(
        view_of(&mut runner, P0).pass_turn_response_to,
        Some(entry.0)
    );
}

/// P0 (on "Fewer stops", armed, with a stop on the main phase consumed at
/// install) holds two Islands and Counterspell against P1's Lightning Bolt, and
/// `extra` adds the mana source under test to P0's side. Returns the runner at
/// P0's held window over the Bolt.
fn mana_prep_board(
    db: &CardDatabase,
    extra: impl FnOnce(&mut GameScenario, &CardDatabase),
) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_real_card(P0, "Counterspell", Zone::Hand, db);
    scenario.add_basic_land(P1, ManaColor::Red);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    extra(&mut scenario, db);
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    fewer_stops_p0(&mut runner);
    runner
        .act(GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase: Phase::PreCombatMain,
                scope: PhaseStopScope::AllTurns,
            }],
        })
        .expect("P0 sets a stop");
    install_then_opposing_bolt(&mut runner, bolt, armed());
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: held for the response"
    );
    assert_kept(&runner);
    runner
}

/// The armed request, its record and the consumed stop are all still there.
fn assert_kept(runner: &GameRunner) {
    assert!(
        runner.state().auto_pass.contains_key(&P0),
        "the request is kept ({:?})",
        runner.state().waiting_for
    );
    assert_eq!(
        record(runner, P0).and_then(|rec| rec.consumed_step),
        Some(Phase::PreCombatMain),
        "the record and its consumed stop are kept ({:?})",
        runner.state().waiting_for
    );
}

/// CR 605.3a + CR 605.3b: the rule is "until the mana ability completes". Brigid,
/// Doun's Mind ("{T}: Add X {G} or X {W}, where X is the number of other
/// creatures you control.") asks for a colour: the activation, the colour
/// prompt and its answer all keep the armed request.
#[test]
fn pass_turn_survives_a_mana_ability_colour_choice() {
    let Some(db) = shared_card_db() else { return };
    let mut brigid = None;
    let mut runner = mana_prep_board(db, |scenario, db| {
        brigid = Some(scenario.add_real_card(P0, "Brigid, Doun's Mind", Zone::Battlefield, db));
        scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    });
    runner
        .act(GameAction::ActivateAbility {
            source_id: brigid.unwrap(),
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("P0 activates Brigid");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ),
        "reach guard: the colour prompt is open, got {:?}",
        runner.state().waiting_for
    );
    assert_kept(&runner);

    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Green),
            count: 1,
        })
        .expect("P0 chooses green");

    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Green),
        2,
        "reach guard: the mana ability completed"
    );
    assert_eq!(waiting_player(&runner), P0);
    assert_kept(&runner);
}

/// A mana ability with a cost choice: Springleaf Drum ("{T}, Tap an untapped
/// creature you control: Add one mana of any color.") asks which creature to tap
/// and then which colour; both answers keep the armed request.
#[test]
fn pass_turn_survives_a_mana_ability_cost_choice() {
    let Some(db) = shared_card_db() else { return };
    let mut drum = None;
    let mut elves = Vec::new();
    let mut runner = mana_prep_board(db, |scenario, db| {
        drum = Some(scenario.add_real_card(P0, "Springleaf Drum", Zone::Battlefield, db));
        for _ in 0..2 {
            elves.push(scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db));
        }
    });
    runner
        .act(GameAction::ActivateAbility {
            source_id: drum.unwrap(),
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("P0 activates Springleaf Drum");
    match &runner.state().waiting_for {
        WaitingFor::PayCost {
            kind: PayCostKind::TapCreatures { .. },
            choices,
            ..
        } => assert!(
            elves.iter().all(|elf| choices.contains(elf)),
            "both Elves are offered, got {choices:?}"
        ),
        other => panic!("expected the creature-to-tap cost, got {other:?}"),
    }
    assert_kept(&runner);

    runner
        .act(GameAction::SelectCards {
            cards: vec![elves[1]],
        })
        .expect("P0 taps the second Elf");
    assert_kept(&runner);
    let colour = match &runner.state().waiting_for {
        WaitingFor::ChooseManaColor {
            choice: ManaChoicePrompt::SingleColor { options },
            ..
        } => options[0],
        other => panic!("expected the colour choice, got {other:?}"),
    };
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(colour),
            count: 1,
        })
        .expect("P0 chooses a colour");

    assert_eq!(
        waiting_player(&runner),
        P0,
        "the mana ability completed back at P0's window"
    );
    assert!(runner.state().objects[&elves[1]].tapped);
    assert!(
        runner.state().players[0].mana_pool.total() >= 1,
        "reach guard: Drum's mana was added"
    );
    assert_kept(&runner);
}

/// Manual payment inside a mana ability, and cancelling it: Cabal Coffers
/// ("{2}, {T}: Add {B} for each Swamp you control.") paid by hand with
/// Mountains. The payment window, a payment step and the cancel all keep the
/// armed request.
#[test]
fn pass_turn_survives_manual_payment_and_cancel_inside_a_mana_ability() {
    let Some(db) = shared_card_db() else { return };
    let mut coffers = None;
    let mut runner = mana_prep_board(db, |scenario, db| {
        coffers = Some(scenario.add_real_card(P0, "Cabal Coffers", Zone::Battlefield, db));
        scenario.add_basic_land(P0, ManaColor::Red);
        scenario.add_basic_land(P0, ManaColor::Red);
    });
    runner
        .act(GameAction::ActivateAbility {
            source_id: coffers.unwrap(),
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("P0 starts Cabal Coffers with manual payment");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ManaAbilityManaPayment { .. }
        ),
        "reach guard: the mana ability's payment window is open, got {:?}",
        runner.state().waiting_for
    );
    assert_kept(&runner);

    let mountain = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Mountain" && object.controller == P0)
        .map(|object| object.id)
        .expect("P0 has a Mountain");
    let selection =
        engine::game::mana_sources::activatable_mana_source_selections(runner.state(), P0)
            .into_iter()
            .find(|selection| selection.source.object_id == mountain)
            .expect("the Mountain can pay");
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("P0 pays with a Mountain");
    assert_kept(&runner);

    runner
        .act(GameAction::CancelCast)
        .expect("P0 cancels the mana ability");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "reach guard: back at P0's window, got {:?}",
        runner.state().waiting_for
    );
    assert_kept(&runner);
}

/// CR 605.3a + CR 605.3b + CR 616.1: a cost that is paused for a replacement
/// choice is still part of the mana ability. Basal Thrull ("{T}, Sacrifice this
/// creature: Add {B}{B}.") sacrificed under Rest in Peace ("If a card or token
/// would be put into a graveyard from anywhere, exile it instead.") and Leyline
/// of the Void ("If a card would be put into an opponent's graveyard from
/// anywhere, exile it instead.") parks the activation behind a replacement
/// order choice; the choice and its answer keep the armed request.
#[test]
fn pass_turn_survives_a_replacement_choice_inside_a_mana_ability_cost() {
    use engine::types::game_state::PendingCostMoveResume;
    let Some(db) = shared_card_db() else { return };
    let mut thrull = None;
    let mut runner = mana_prep_board(db, |scenario, db| {
        thrull = Some(scenario.add_real_card(P0, "Basal Thrull", Zone::Battlefield, db));
        scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Leyline of the Void", Zone::Battlefield, db);
    });
    runner
        .act(GameAction::ActivateAbility {
            source_id: thrull.unwrap(),
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("P0 activates Basal Thrull");
    let paused = matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    );
    let parked = matches!(
        runner.state().pending_cost_move_resume,
        Some(PendingCostMoveResume::ManaAbilityPayment { .. })
    );
    assert!(
        paused && parked,
        "reach guard: the sacrifice is paused for a replacement order choice, got {:?}",
        runner.state().waiting_for
    );
    assert_kept(&runner);

    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 orders the replacements");
    assert!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Black)
            >= 2,
        "reach guard: the mana ability completed"
    );
    assert_kept(&runner);
}

/// CR 117.3d + CR 605.3a: preparing mana never gives away the held window, even
/// when that mana leaves no response. P0's second blue source for Counterspell is
/// Springleaf Drum ("{T}, Tap an untapped creature you control: Add one mana of
/// any color."); taking red from it leaves Counterspell unpayable.
#[test]
fn pass_turn_keeps_the_held_window_when_mana_removes_the_response() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Blue);
    let drum = scenario.add_real_card(P0, "Springleaf Drum", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Counterspell", Zone::Hand, db);
    scenario.add_basic_land(P1, ManaColor::Red);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    fewer_stops_p0(&mut runner);
    install_then_opposing_bolt(&mut runner, bolt, armed());
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: held for the response"
    );

    runner
        .act(GameAction::ActivateAbility {
            source_id: drum,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("P0 activates Springleaf Drum");
    for _ in 0..4 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => break,
            WaitingFor::ChooseManaColor { .. } => {
                runner
                    .act(GameAction::ChooseManaColor {
                        choice: ManaChoice::SingleColor(ManaType::Red),
                        count: 1,
                    })
                    .expect("P0 chooses red");
            }
            other => {
                let pick = engine::ai_support::legal_actions(runner.state())
                    .into_iter()
                    .find(|action| {
                        !matches!(action, GameAction::CancelCast | GameAction::PassPriority)
                    })
                    .unwrap_or_else(|| panic!("no way forward at {other:?}"));
                runner.act(pick).expect("answering Drum's cost");
            }
        }
    }
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Red),
        1,
        "reach guard: the mana ability completed with red"
    );

    assert_eq!(runner.life(P0), 20, "Bolt has not resolved");
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(waiting_player(&runner), P0, "the window stays P0's");
    let view = view_of(&mut runner, P0);
    assert!(!view.auto_pass_recommended, "no automatic pass is advised");
    assert_eq!(view.pass_turn_response_to, Some(bolt.0));

    // Stopping the request leaves the window with P0 although nothing in P0's
    // hand can be paid for now.
    runner
        .act(GameAction::CancelAutoPass)
        .expect("P0 stops passing");
    assert!(!runner.state().auto_pass.contains_key(&P0), "reach guard");
    let view = view_of(&mut runner, P0);
    assert!(
        !view.auto_pass_recommended,
        "the stopped window is not passed for P0"
    );
    assert_eq!(view.pass_turn_response_to, None);

    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert_eq!(runner.life(P0), 17, "P0's own pass resolves Bolt");
    assert!(runner.state().pass_turn_shortcuts.is_empty());
}

/// CR 117.3d + CR 400.7: the kept window ends with the seat's pass. The same
/// card cast again is a new spell, so a seat with no response is not stopped by
/// the mana it prepared for the first cast. Snapcaster Mage ("Flash. When this
/// creature enters, target instant or sorcery card in your graveyard gains
/// flashback until end of turn.") gives P1 the same Lightning Bolt again.
#[test]
fn pass_turn_kept_window_ends_with_the_pass_and_not_on_a_recast() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Blue);
    let drum = scenario.add_real_card(P0, "Springleaf Drum", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Counterspell", Zone::Hand, db);
    scenario.add_basic_land(P1, ManaColor::Blue);
    for _ in 0..4 {
        scenario.add_basic_land(P1, ManaColor::Red);
    }
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let mage = scenario.add_real_card(P1, "Snapcaster Mage", Zone::Hand, db);
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    fewer_stops_p0(&mut runner);
    install_then_opposing_bolt(&mut runner, bolt, armed());
    runner
        .act(GameAction::ActivateAbility {
            source_id: drum,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("P0 activates Springleaf Drum");
    for _ in 0..4 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => break,
            WaitingFor::ChooseManaColor { .. } => {
                runner
                    .act(GameAction::ChooseManaColor {
                        choice: ManaChoice::SingleColor(ManaType::Red),
                        count: 1,
                    })
                    .expect("P0 chooses red");
            }
            other => {
                let pick = engine::ai_support::legal_actions(runner.state())
                    .into_iter()
                    .find(|action| {
                        !matches!(action, GameAction::CancelCast | GameAction::PassPriority)
                    })
                    .unwrap_or_else(|| panic!("no way forward at {other:?}"));
                runner.act(pick).expect("answering Drum's cost");
            }
        }
    }
    assert!(
        record(&runner, P0).is_some_and(|rec| rec.held_for.is_some()),
        "reach guard: the window is kept"
    );

    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert_eq!(runner.life(P0), 17, "reach guard: Bolt resolved");
    assert_eq!(
        record(&runner, P0).and_then(|rec| rec.held_for),
        None,
        "the pass ends the kept window"
    );
    assert_eq!(waiting_player(&runner), P1, "reach guard: P1 may act");

    drop(runner.cast(mage).commit());
    runner.act(GameAction::PassPriority).expect("P1 passes");
    // Snapcaster's trigger takes the only instant in P1's graveyard.
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        let pick = engine::ai_support::legal_actions(runner.state())
            .into_iter()
            .next()
            .expect("a target for Snapcaster");
        runner.act(pick).expect("P1 targets Bolt");
    }
    if !runner.state().stack.is_empty() {
        runner.act(GameAction::PassPriority).expect("P1 passes");
    }
    assert!(
        runner.state().stack.is_empty(),
        "reach guard: the mage is done"
    );
    assert_eq!(waiting_player(&runner), P1);

    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");

    assert_eq!(runner.life(P0), 14, "P0 has no response and is not stopped");
    assert!(runner.state().stack.is_empty());
}

/// CR 117.3d: a mode write that reaches the engine ahead of the request leaves
/// it unchanged: the armed request holds an opposing Bolt it can answer.
#[test]
fn pass_turn_mode_sent_ahead_of_the_request_holds_a_bolt_on_the_stack() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, true);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(waiting_player(&runner), P0, "reach guard: Bolt on top");

    runner
        .act(GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::SkipLowUseWindows,
            boundary: None,
        })
        .expect("the mode arrives first");
    runner.act(armed()).expect("P0 installs the request");

    assert!(record(&runner, P0).is_some());
    assert_eq!(runner.life(P0), 20, "Bolt has not resolved");
    assert_eq!(waiting_player(&runner), P0);
}

/// CR 605.1b + CR 605.4a: a choice inside a triggered mana ability is part of
/// producing mana, not a response. Mana Flare asks which of Simic Growth
/// Chamber's types to add; the Pass turn, its record and the held window stay.
#[test]
fn pass_turn_survives_a_triggered_mana_ability_choice() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_enchantment_from_oracle(
        P0,
        "Mana Flare",
        "Whenever a player taps a land for mana, that player adds one mana of any type that land produced.",
    );
    let chamber = scenario
        .add_land_from_oracle(
            P0,
            "Simic Growth Chamber",
            "This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {G}{U}.",
        )
        .id();
    scenario.add_real_card(P0, "Counterspell", Zone::Hand, db);
    scenario.add_basic_land(P1, ManaColor::Red);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    fewer_stops_p0(&mut runner);
    install_then_opposing_bolt(&mut runner, bolt, armed());
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: held for the response"
    );

    let ability_index = runner.state().objects[&chamber]
        .abilities
        .iter()
        .position(|def| matches!(*def.effect, Effect::Mana { .. }))
        .expect("the Chamber has a mana ability");
    let tap = GameAction::ActivateAbility {
        source_id: chamber,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    };
    runner.act(tap).expect("the tap applies");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ),
        "reach guard: Mana Flare asks for a type, got {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Green),
            count: 1,
        })
        .expect("P0 chooses green");

    assert!(
        runner.state().auto_pass.contains_key(&P0),
        "the request is kept"
    );
    assert!(record(&runner, P0).is_some_and(|rec| rec.held_for.is_some()));
    assert_eq!(runner.life(P0), 20);
    assert_eq!(waiting_player(&runner), P0);
}

/// The engine-issued Pass turn submission `viewer` may send right now, if any.
fn pass_turn_offer(
    runner: &mut GameRunner,
    viewer: Option<PlayerId>,
) -> Option<InteractionSubmission> {
    if runner.state().interaction_session_id.is_none() {
        bind_interaction_authority(
            runner.state_mut(),
            InteractionSessionId("pass-turn".to_string()),
        )
        .expect("bind the scenario's interaction authority once");
    }
    let state = runner.state();
    let filtered = filter_state_for_viewer(state, viewer.unwrap_or(P1));
    derive_filtered_views(state, &filtered, viewer).pass_turn_submission
}

/// CR 117.3d + CR 117.4: the bound submission at a priority window installs the
/// reaction-aware request whatever the seat's standing mode (here Standard),
/// and holds the Bolt it can answer. Only the window's own seat is offered it.
#[test]
fn pass_turn_bound_submission_installs_the_reaction_aware_request_at_priority() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = board(db, true);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    cast_bolt(&mut runner, bolt, P0);
    runner.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(waiting_player(&runner), P0, "reach guard: Bolt on top");

    let offer = pass_turn_offer(&mut runner, Some(P0)).expect("P0 is offered Pass turn");
    assert_eq!(
        pass_turn_offer(&mut runner, Some(P1)),
        None,
        "not the opponent"
    );
    assert_eq!(pass_turn_offer(&mut runner, None), None, "not a spectator");
    assert!(
        submit_interaction(runner.state_mut(), P1, offer.clone()).is_err(),
        "another seat cannot answer P0's offer"
    );

    submit_interaction(runner.state_mut(), P0, offer).expect("P0 sends its Pass turn");

    assert!(record(&runner, P0).is_some_and(|rec| rec.installer == P0));
    assert_eq!(
        runner.state().auto_pass.get(&P0),
        Some(&AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn
        })
    );
    assert_eq!(waiting_player(&runner), P0, "the window is kept");
    assert_eq!(runner.life(P0), 20, "Bolt has not resolved");
}

/// CR 508.1 + CR 509.1: a declaration is a priority-less decision; the bound
/// Pass turn submission there installs the request for the declaring seat and
/// is never read as the declaration itself. A stop on the step keeps the
/// declaration open, so the only change is the installed request.
#[test]
fn pass_turn_bound_submission_installs_without_declaring_attackers() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    fewer_stops_p0(&mut runner);
    runner
        .act(GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase: Phase::DeclareAttackers,
                scope: PhaseStopScope::AllTurns,
            }],
        })
        .expect("P0 sets a stop");
    runner.advance_to_combat();
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::DeclareAttackers { player, valid_attacker_ids, .. }
            if *player == P0 && valid_attacker_ids.contains(&elves)),
        "reach guard: P0 declares with the Elves, got {:?}",
        runner.state().waiting_for
    );

    let offer = pass_turn_offer(&mut runner, Some(P0)).expect("offered while declaring");
    assert_eq!(pass_turn_offer(&mut runner, Some(P1)), None);
    submit_interaction(runner.state_mut(), P0, offer).expect("P0 sends its Pass turn");

    assert!(record(&runner, P0).is_some_and(|rec| rec.installer == P0));
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::DeclareAttackers { player, .. } if player == P0),
        "the declaration is still open, got {:?}",
        runner.state().waiting_for
    );
    assert!(!runner.state().objects[&elves].tapped, "nothing attacked");
}

/// The same at a blocker declaration: P1 attacks with Llanowar Elves, and P0,
/// with a creature that could block and a stop on the step, sends its bound
/// Pass turn; no block is declared by it.
#[test]
fn pass_turn_bound_submission_installs_without_declaring_blockers() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blocker = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let attacker = scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db);
    fill_libraries(&mut scenario, db, &[P0, P1]);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        state.priority_passes.clear();
        state.priority_pass_count = 0;
    }
    fewer_stops_p0(&mut runner);
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase: Phase::DeclareBlockers,
                scope: PhaseStopScope::AllTurns,
            }],
        },
    )
    .expect("P0 sets a stop");
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P0))])
        .expect("P1 attacks P0");
    for _ in 0..6 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::DeclareBlockers { player, .. } if player == P0),
        "reach guard: P0 declares blockers, got {:?}",
        runner.state().waiting_for
    );

    let offer = pass_turn_offer(&mut runner, Some(P0)).expect("offered while blocking");
    assert_eq!(pass_turn_offer(&mut runner, Some(P1)), None);
    submit_interaction(runner.state_mut(), P0, offer).expect("P0 sends its Pass turn");

    assert!(record(&runner, P0).is_some_and(|rec| rec.installer == P0));
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::DeclareBlockers { player, .. } if player == P0),
        "the declaration is still open, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .is_none_or(|combat| !combat.blocker_to_attacker.contains_key(&blocker)),
        "the Pass turn declared no block"
    );
}
