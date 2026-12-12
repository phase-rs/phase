//! Fewer stops (`PriorityPassingMode::SkipLowUseWindows`) passes the empty-stack
//! Upkeep, Draw and End step windows on ANY turn, not only the seat's own.
//!
//! CR 117.3a + CR 117.3d: the active player receives priority first, then each
//! other player in turn order; CR 503.1 / 504.2 / 513.1 name the three steps;
//! CR 805.4: on a shared team turn the opposing team's seats are the ones who
//! hold an "opponent's turn" window. The recommendation is read through
//! `auto_pass_recommended_for_viewer`, the same authority the client asks.
//!
//! Every expected value is written by hand. The three other modes are asserted
//! unchanged (Normal holds the castable window, Full Control always holds,
//! Auto-pass always passes an empty-stack window).

use engine::ai_support;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, interaction_action_id,
    submit_interaction,
};
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, PriorityPassingMode, WaitingFor};
use engine::types::interaction::{
    InteractionChoiceId, InteractionId, InteractionOpportunityResponse,
    InteractionPresentationSurface, InteractionResponse, InteractionSessionId,
    InteractionSubmission, ViewerInteraction,
};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::{Phase, PhaseStop, PhaseStopScope};
use engine::types::zones::Zone;
use engine::types::PlayerId;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const WINDOWS: [Phase; 3] = [Phase::Upkeep, Phase::Draw, Phase::End];

/// Lightning Bolt (printed text and `{R}` cost) in hand and an untapped Mountain
/// to pay it, with an empty pool: a meaningful instant-speed action, so only a
/// mode can make the window pass.
fn give_bolt(sc: &mut GameScenario, seat: PlayerId) {
    sc.add_basic_land(seat, ManaColor::Red);
    sc.add_spell_to_hand_from_oracle(
        seat,
        "Lightning Bolt",
        true,
        "Lightning Bolt deals 3 damage to any target.",
    )
    .with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 0,
    });
}

/// CR 117.3a: the step's first priority belongs to the active player.
fn open_step(runner: &mut GameRunner, active: PlayerId) {
    let state = runner.state_mut();
    state.active_player = active;
    state.priority_player = active;
    state.waiting_for = WaitingFor::Priority { player: active };
}

/// CR 117.3d: each holder passes through the real action, submitted by whoever
/// is authorized to act for it, until `viewer` holds priority.
fn pass_until(runner: &mut GameRunner, viewer: PlayerId) {
    for _ in 0..4 {
        let WaitingFor::Priority { player } = runner.state().waiting_for else {
            panic!("expected priority, got {:?}", runner.state().waiting_for);
        };
        if player == viewer {
            return;
        }
        let actor = runner.state().priority_player;
        engine::game::engine::apply(runner.state_mut(), actor, GameAction::PassPriority)
            .expect("the holder may pass");
        assert!(
            runner.state().priority_passes.contains(&player),
            "{player:?}'s pass is recorded"
        );
    }
    panic!("priority never reached {viewer:?}");
}

/// The viewer's own published list carries the pass and the payable Bolt.
fn assert_offers_pass_and_bolt(runner: &GameRunner, viewer: PlayerId) {
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), viewer);
    assert!(
        actions.contains(&GameAction::PassPriority),
        "{viewer:?} is offered the pass: {actions:?}"
    );
    assert!(
        actions.iter().any(|action| matches!(
            action,
            GameAction::CastSpell { object_id, .. }
                if runner.state().objects[object_id].name == "Lightning Bolt"
        )),
        "{viewer:?} is offered the Bolt: {actions:?}"
    );
}

/// A window in `phase` of `active`'s turn that `viewer` reaches through recorded
/// passes, with the pass and a payable Bolt offered.
fn bolt_window(
    mut sc: GameScenario,
    active: PlayerId,
    viewer: PlayerId,
    phase: Phase,
) -> GameRunner {
    sc.at_phase(phase);
    give_bolt(&mut sc, viewer);
    let mut runner = sc.build();
    open_step(&mut runner, active);
    pass_until(&mut runner, viewer);
    assert_offers_pass_and_bolt(&runner, viewer);
    runner
}

fn set_mode(runner: &mut GameRunner, seat: PlayerId, mode: Option<PriorityPassingMode>) {
    match mode {
        Some(mode) => {
            runner.state_mut().priority_passing_modes.insert(seat, mode);
        }
        None => {
            runner.state_mut().priority_passing_modes.remove(&seat);
        }
    }
}

/// The state a transport publishes from: the live state bound to an interaction session.
fn bound_state(runner: &GameRunner) -> GameState {
    let mut state = runner.state().clone();
    bind_interaction_authority(&mut state, InteractionSessionId("i-fewer-stops".into()))
        .expect("bind");
    state
}

/// What the transport publishes to `viewer` from a bound state: the engine's own
/// per-viewer projection (`derive_viewer_interaction`).
fn view_in(state: &GameState, viewer: PlayerId) -> ViewerInteraction {
    let filtered = filter_state_for_viewer(state, viewer);
    derive_viewer_interaction(state, &filtered, viewer)
}

fn published(runner: &GameRunner, viewer: PlayerId) -> ViewerInteraction {
    view_in(&bound_state(runner), viewer)
}

/// The published choice whose presented action is exactly `action`.
fn published_choice(
    view: &ViewerInteraction,
    action: &GameAction,
) -> Option<(InteractionId, InteractionChoiceId)> {
    let wanted = interaction_action_id(action);
    view.opportunities.iter().find_map(|opportunity| {
        let choices = match &opportunity.response {
            InteractionOpportunityResponse::ExactChoices { choices } => choices,
            InteractionOpportunityResponse::Schema { candidates, .. } => candidates,
        };
        choices
            .iter()
            .find(|choice| {
                choice.surfaces.iter().any(|surface| {
                    matches!(
                        surface,
                        InteractionPresentationSurface::Action { action_id: Some(id), .. }
                            if *id == wanted
                    )
                })
            })
            .map(|choice| (opportunity.interaction_id.clone(), choice.id.clone()))
    })
}

fn recommended(runner: &GameRunner, viewer: PlayerId) -> bool {
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), viewer);
    ai_support::auto_pass_recommended_for_viewer(runner.state(), viewer, &actions)
}

/// Fewer stops passes the opponent's Upkeep, Draw and End windows with a
/// castable instant, for 2, 3 and 4 seats; Normal holds the same window.
#[test]
fn fewer_stops_passes_an_opponents_empty_windows_for_any_seat_count() {
    for seats in 2u8..=4 {
        for viewer in (1..seats).map(PlayerId) {
            for phase in WINDOWS {
                let mut runner =
                    bolt_window(GameScenario::new_n_player(seats, 42), P0, viewer, phase);
                // Reach: Normal holds the castable opponent-turn window (#4388).
                set_mode(&mut runner, viewer, None);
                assert!(
                    !recommended(&runner, viewer),
                    "{seats} seats, {viewer:?}, {phase:?}: Normal must hold the Bolt window"
                );
                set_mode(
                    &mut runner,
                    viewer,
                    Some(PriorityPassingMode::SkipLowUseWindows),
                );
                assert!(
                    recommended(&runner, viewer),
                    "{seats} seats, {viewer:?}, {phase:?}: Fewer stops must pass an opponent's empty window"
                );
            }
        }
    }
}

/// The seat's own windows keep passing, and a mode chosen by another seat does
/// not pass this seat's window.
#[test]
fn fewer_stops_still_passes_own_windows_and_is_per_seat() {
    for phase in WINDOWS {
        let mut own = bolt_window(GameScenario::new_n_player(3, 42), P0, P0, phase);
        set_mode(&mut own, P0, Some(PriorityPassingMode::SkipLowUseWindows));
        assert!(recommended(&own, P0), "{phase:?}: own window passes");

        let mut other = bolt_window(GameScenario::new_n_player(3, 42), P0, P2, phase);
        set_mode(&mut other, P1, Some(PriorityPassingMode::SkipLowUseWindows));
        assert!(
            !recommended(&other, P2),
            "{phase:?}: P1's mode must not pass P2's Bolt window"
        );
    }
}

/// Only Upkeep, Draw and End are skipped: an opponent's main-phase and combat
/// windows with a castable Bolt still hold.
#[test]
fn fewer_stops_does_not_widen_to_other_opponent_phases() {
    for phase in [
        Phase::PreCombatMain,
        Phase::BeginCombat,
        Phase::DeclareAttackers,
        Phase::PostCombatMain,
    ] {
        let mut runner = bolt_window(GameScenario::new_n_player(2, 42), P0, P1, phase);
        set_mode(
            &mut runner,
            P1,
            Some(PriorityPassingMode::SkipLowUseWindows),
        );
        assert!(
            !recommended(&runner, P1),
            "{phase:?}: Fewer stops must keep holding an opponent's castable window"
        );
    }
}

/// Phase stops of every scope outrank the rung: an `OpponentsTurns` stop and an
/// `AllTurns` stop hold the opponent's window; an `OwnTurn` stop does not.
#[test]
fn phase_stops_outrank_fewer_stops_on_an_opponents_turn() {
    for (scope, holds) in [
        (PhaseStopScope::OpponentsTurns, true),
        (PhaseStopScope::AllTurns, true),
        (PhaseStopScope::OwnTurn, false),
    ] {
        let mut runner = bolt_window(GameScenario::new_n_player(3, 42), P0, P1, Phase::End);
        set_mode(
            &mut runner,
            P1,
            Some(PriorityPassingMode::SkipLowUseWindows),
        );
        runner.state_mut().phase_stops.insert(
            P1,
            vec![PhaseStop {
                phase: Phase::End,
                scope,
            }],
        );
        assert_eq!(
            !recommended(&runner, P1),
            holds,
            "End stop with scope {scope:?}: holds = {holds}"
        );
    }
}

/// Normal, Full Control and Auto-pass answers on the opponent's windows are
/// the ones #11810 defines (hand-written): Normal holds the castable window,
/// Full Control holds every window, Auto-pass passes an empty-stack window.
#[test]
fn other_modes_are_unchanged_on_an_opponents_windows() {
    for phase in WINDOWS {
        let mut runner = bolt_window(GameScenario::new_n_player(3, 42), P0, P1, phase);
        for (mode, expected) in [
            (None, false),
            (Some(PriorityPassingMode::Standard), false),
            (Some(PriorityPassingMode::FullControl), false),
            (Some(PriorityPassingMode::AutoPass), true),
        ] {
            set_mode(&mut runner, P1, mode);
            assert_eq!(
                recommended(&runner, P1),
                expected,
                "{phase:?} opponent window, mode {mode:?}"
            );
        }
    }
}

/// Full Control holds a window with nothing to do, on either turn, that Standard
/// recommends passing.
#[test]
fn full_control_holds_every_empty_window_on_either_turn() {
    for active in [P0, P1] {
        for phase in WINDOWS {
            let mut sc = GameScenario::new_n_player(2, 42);
            sc.at_phase(phase);
            let mut runner = sc.build();
            open_step(&mut runner, active);
            pass_until(&mut runner, P1);
            let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), P1);
            assert!(actions.contains(&GameAction::PassPriority));

            set_mode(&mut runner, P1, Some(PriorityPassingMode::Standard));
            assert!(
                recommended(&runner, P1),
                "{phase:?}, active {active:?}: Standard passes a window with nothing to do"
            );
            set_mode(&mut runner, P1, Some(PriorityPassingMode::FullControl));
            assert!(!recommended(&runner, P1), "{phase:?}, active {active:?}");
        }
    }
}

/// Shared-team turns (CR 805.4 + CR 810.2): with Team A active, both seats of
/// the opposing team (P2, P3) pass the empty End window under Fewer stops, and
/// so do Team A's own seats; Normal holds each.
#[test]
fn fewer_stops_on_a_shared_team_turn_covers_both_teams() {
    for viewer in [P0, P1, P2, P3] {
        // Upkeep and Draw are held for the opposing team in Normal; for Team A
        // itself Normal already passes an own empty Upkeep/Draw (the G2 fast
        // path), so the Normal reach check applies to End for every seat and to
        // Upkeep/Draw for the opposing seats only.
        for phase in WINDOWS {
            let normal_holds = phase == Phase::End || matches!(viewer, P2 | P3);
            let mut runner = bolt_window(
                GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42),
                P0,
                viewer,
                phase,
            );
            set_mode(&mut runner, viewer, None);
            assert_eq!(
                !recommended(&runner, viewer),
                normal_holds,
                "{viewer:?} {phase:?}: Normal holds the Bolt window = {normal_holds}"
            );
            set_mode(
                &mut runner,
                viewer,
                Some(PriorityPassingMode::SkipLowUseWindows),
            );
            assert!(
                recommended(&runner, viewer),
                "{viewer:?} {phase:?}: Fewer stops passes"
            );
        }
    }
}

/// A viewer who is not a seat (a spectator) is never given a recommendation,
/// whatever preference map entry exists for their id.
#[test]
fn a_non_seat_viewer_is_never_recommended_a_pass() {
    let spectator = PlayerId(7);
    for phase in WINDOWS {
        let mut runner = bolt_window(GameScenario::new_n_player(3, 42), P0, P1, phase);
        set_mode(
            &mut runner,
            spectator,
            Some(PriorityPassingMode::SkipLowUseWindows),
        );
        set_mode(
            &mut runner,
            P1,
            Some(PriorityPassingMode::SkipLowUseWindows),
        );
        assert!(recommended(&runner, P1), "{phase:?}: the seat passes");
        assert!(
            !recommended(&runner, spectator),
            "{phase:?}: a non-seat viewer gets no recommendation"
        );
    }
}

/// Auto-pass passes the empty windows on the seat's own turn as well, Full
/// Control holds them (the opponent-turn rows are in the test above).
#[test]
fn auto_pass_and_full_control_are_unchanged_on_the_own_turn() {
    for phase in WINDOWS {
        let mut runner = bolt_window(GameScenario::new_n_player(3, 42), P1, P1, phase);
        for (mode, expected) in [
            (Some(PriorityPassingMode::FullControl), false),
            (Some(PriorityPassingMode::AutoPass), true),
        ] {
            set_mode(&mut runner, P1, mode);
            assert_eq!(
                recommended(&runner, P1),
                expected,
                "{phase:?} own, {mode:?}"
            );
        }
    }
}

/// Every setting is per player: with 3 or 4 seats, exactly one seat on Fewer
/// stops and the rest on Normal, only that seat passes an opponent-turn Upkeep,
/// Draw or End window. The chosen seat ranges over every seat, the active
/// player included, so no seat's mode (and no global) passes another's window.
#[test]
fn only_the_seat_on_fewer_stops_passes_the_opponent_windows() {
    for seats in 3u8..=4 {
        for fewer in (0..seats).map(PlayerId) {
            for viewer in (1..seats).map(PlayerId) {
                for phase in WINDOWS {
                    let mut runner =
                        bolt_window(GameScenario::new_n_player(seats, 42), P0, viewer, phase);
                    for seat in (0..seats).map(PlayerId) {
                        let mode = if seat == fewer {
                            PriorityPassingMode::SkipLowUseWindows
                        } else {
                            PriorityPassingMode::Standard
                        };
                        set_mode(&mut runner, seat, Some(mode));
                    }
                    assert_eq!(
                        recommended(&runner, viewer),
                        viewer == fewer,
                        "{seats} seats, Fewer stops on {fewer:?}, window of {viewer:?}, {phase:?}"
                    );
                }
            }
        }
    }
}

/// CR 723.5: the mode read is the authorized submitter's. P2 controls P1's turn
/// (3 seats). Everything is read as the seat that actually holds the decision:
/// the controller P2's own viewer-scoped action list, recommendation and
/// published view; the controlled seat P1 is offered nothing and is told
/// nothing. Modes are written through the real `SetPriorityPassingMode` action.
#[test]
fn the_controller_is_offered_and_told_the_controlled_seats_window() {
    // End is used because Normal already passes an own empty Upkeep/Draw (the G2
    // fast path); the Bolt is P1's, so the controller sees P1's castable window.
    let mut controlled = bolt_window(GameScenario::new_n_player(3, 42), P1, P1, Phase::End);
    controlled.state_mut().turn_decision_controller = Some(P2);
    controlled.state_mut().priority_player = P2;
    let set_by = |runner: &mut GameRunner, actor: PlayerId, mode: PriorityPassingMode| {
        engine::game::engine::apply(
            runner.state_mut(),
            actor,
            GameAction::SetPriorityPassingMode { mode },
        )
        .expect("a preference write is legal in any state");
    };

    // The controller is the seat that is offered the window; the controlled seat is not.
    let (p2_actions, _, _) = ai_support::legal_actions_for_viewer(controlled.state(), P2);
    assert!(
        p2_actions.contains(&GameAction::PassPriority),
        "the controller is offered the controlled seat's pass: {p2_actions:?}"
    );
    let (p1_actions, _, _) = ai_support::legal_actions_for_viewer(controlled.state(), P1);
    assert!(
        p1_actions.is_empty(),
        "the controlled seat is offered nothing"
    );
    assert!(published(&controlled, P2).can_submit);
    assert!(!published(&controlled, P1).can_submit);

    // Only the controlled seat's own Fewer stops: nobody is told to pass.
    set_by(&mut controlled, P1, PriorityPassingMode::SkipLowUseWindows);
    assert!(
        !recommended(&controlled, P2),
        "the controlled seat's own Fewer stops must not pass the controller's window"
    );
    assert!(!published(&controlled, P2).auto_pass_recommended);
    assert!(!recommended(&controlled, P1) && !published(&controlled, P1).auto_pass_recommended);

    // The controller's Fewer stops: the controller is told to pass, in both the
    // scoped recommendation and the published view; the controlled seat still is not.
    set_by(&mut controlled, P2, PriorityPassingMode::SkipLowUseWindows);
    assert!(
        recommended(&controlled, P2),
        "the controller's Fewer stops passes the controlled seat's window"
    );
    assert!(published(&controlled, P2).auto_pass_recommended);
    assert!(!published(&controlled, P1).auto_pass_recommended);

    // The controller is offered, and published, the controlled seat's actual choices:
    // its pass AND the controlled seat's Bolt, not the pass alone.
    let bound = bound_state(&controlled);
    let p2_view = view_in(&bound, P2);
    let bolt = p2_actions
        .iter()
        .find(|action| matches!(action, GameAction::CastSpell { .. }))
        .expect("the controller is offered the controlled seat's Bolt");
    assert!(
        published_choice(&p2_view, bolt).is_some(),
        "the controller's published opportunities carry the Bolt: {:?}",
        p2_view.opportunities
    );
    let (pass_interaction, pass_choice) = published_choice(&p2_view, &GameAction::PassPriority)
        .expect("the controller's published opportunities carry the pass");
    let p1_view = view_in(&bound, P1);
    assert!(
        p1_view.opportunities.is_empty(),
        "the controlled seat is published no opportunities"
    );
    // The controller's bound pass goes through the real submission path and passes the
    // controlled seat's window; the controlled seat cannot submit it.
    let submission = InteractionSubmission {
        interaction_id: pass_interaction,
        response: InteractionResponse::Choose {
            choice_id: pass_choice,
        },
    };
    let mut refused = bound.clone();
    assert!(
        submit_interaction(&mut refused, P1, submission.clone()).is_err(),
        "the controlled seat cannot submit the controller's pass"
    );
    let mut live = bound.clone();
    let applied = submit_interaction(&mut live, P2, submission)
        .expect("the controller submits the controlled seat's pass");
    assert_eq!(applied.action, GameAction::PassPriority);
    // CR 117.4 + CR 723.5: the pass is recorded for the SEAT whose window it was (P1), not
    // for the controller who submitted it (P2); priority then moves to the next seat in
    // turn order, P2 (CR 117.3d).
    assert!(
        live.priority_passes.contains(&P1),
        "the controlled seat's pass is recorded: {:?}",
        live.priority_passes
    );
    assert!(
        !live.priority_passes.contains(&P2),
        "the controller's own pass is not recorded: {:?}",
        live.priority_passes
    );
    assert_eq!(
        live.waiting_for,
        WaitingFor::Priority { player: P2 },
        "priority moves to the next seat after the controlled seat"
    );

    // The controller back on Normal while the controlled seat stays on Fewer stops:
    // held again (the controlled seat's mode is never read).
    set_by(&mut controlled, P2, PriorityPassingMode::Standard);
    assert!(!recommended(&controlled, P2));
    assert!(!published(&controlled, P2).auto_pass_recommended);

    // An opponent seat P0 during P1's controlled turn: its own mode only.
    let mut sc = GameScenario::new_n_player(3, 42);
    sc.at_phase(Phase::End);
    give_bolt(&mut sc, P0);
    let mut opponent = sc.build();
    open_step(&mut opponent, P1);
    opponent.state_mut().turn_decision_controller = Some(P2);
    opponent.state_mut().priority_player = P2;
    pass_until(&mut opponent, P0);
    assert_offers_pass_and_bolt(&opponent, P0);
    set_by(&mut opponent, P2, PriorityPassingMode::SkipLowUseWindows);
    assert!(
        !recommended(&opponent, P0) && !published(&opponent, P0).auto_pass_recommended,
        "the turn controller's mode must not pass another seat's window"
    );
    set_by(&mut opponent, P0, PriorityPassingMode::SkipLowUseWindows);
    assert!(recommended(&opponent, P0));
    assert!(published(&opponent, P0).auto_pass_recommended);
}

/// CR 723.5 + CR 117.3a: phase stops of a controlled turn belong to the
/// controller, and `OpponentsTurns` is judged from the controller's seat.
#[test]
fn a_controlled_seats_phase_stops_belong_to_the_controller() {
    for phase in WINDOWS {
        let mut runner = bolt_window(GameScenario::new_n_player(3, 42), P1, P1, phase);
        runner.state_mut().turn_decision_controller = Some(P2);
        runner.state_mut().priority_player = P2;
        for seat in [P1, P2] {
            set_mode(
                &mut runner,
                seat,
                Some(PriorityPassingMode::SkipLowUseWindows),
            );
        }
        let stop = |scope| vec![PhaseStop { phase, scope }];
        let set_stops = |runner: &mut GameRunner, actor: PlayerId, stops: Vec<PhaseStop>| {
            engine::game::engine::apply(
                runner.state_mut(),
                actor,
                GameAction::SetPhaseStops { stops },
            )
            .expect("a stop write is legal in any state");
        };
        // The controlled seat's own stop is not read for its controlled window.
        set_stops(&mut runner, P1, stop(PhaseStopScope::AllTurns));
        assert!(
            recommended(&runner, P2),
            "{phase:?}: the controlled seat's stop must not hold the controller's window"
        );
        // The controller's OpponentsTurns stop holds it: P1's turn is an
        // opponent's turn from the controller's seat. Its OwnTurn stop does not.
        set_stops(&mut runner, P2, stop(PhaseStopScope::OpponentsTurns));
        assert!(
            !recommended(&runner, P2),
            "{phase:?}: controller OpponentsTurns stop holds"
        );
        assert!(!published(&runner, P2).auto_pass_recommended);
        set_stops(&mut runner, P2, stop(PhaseStopScope::OwnTurn));
        assert!(
            recommended(&runner, P2),
            "{phase:?}: controller OwnTurn stop does not hold"
        );
        assert!(published(&runner, P2).auto_pass_recommended);
    }
}

/// Opponent-turn stops hold Upkeep and Draw as well as End (CR 117.3a), for
/// 2, 3 and 4 seats.
#[test]
fn opponent_turn_stops_hold_upkeep_draw_and_end() {
    for seats in 2u8..=4 {
        for phase in WINDOWS {
            let mut runner = bolt_window(GameScenario::new_n_player(seats, 42), P0, P1, phase);
            set_mode(
                &mut runner,
                P1,
                Some(PriorityPassingMode::SkipLowUseWindows),
            );
            assert!(
                recommended(&runner, P1),
                "{seats} seats {phase:?}: no stop passes"
            );
            runner.state_mut().phase_stops.insert(
                P1,
                vec![PhaseStop {
                    phase,
                    scope: PhaseStopScope::OpponentsTurns,
                }],
            );
            assert!(
                !recommended(&runner, P1),
                "{seats} seats {phase:?}: an opponents-turn stop holds"
            );
            assert!(!published(&runner, P1).auto_pass_recommended);
        }
    }
}

/// 2HG (CR 805.4, CR 805.5b, CR 810.2), Team A (P0, P1) active, Team B (P2, P3)
/// holds the window. Each seat has a Bolt, so only its own mode can pass it:
/// mixed teammate preferences, a teammate who already passed, the window that
/// then falls to the other teammate, and stops owned by one teammate.
#[test]
fn two_headed_giant_mixed_preferences_follow_each_seat() {
    let team_window = |representative: PlayerId, phase: Phase| {
        let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        give_bolt(&mut sc, P2);
        give_bolt(&mut sc, P3);
        bolt_window(sc, P0, representative, phase)
    };
    let fewer = Some(PriorityPassingMode::SkipLowUseWindows);
    for phase in WINDOWS {
        // Representative P2 holds the window; P2 on Fewer stops, teammate P3 on Normal.
        let mut runner = team_window(P2, phase);
        set_mode(&mut runner, P2, fewer);
        set_mode(&mut runner, P3, None);
        assert!(recommended(&runner, P2), "{phase:?}: P2 passes");
        assert!(!recommended(&runner, P3), "{phase:?}: P3 on Normal holds");
        // Both on Fewer stops: both are told to pass.
        set_mode(&mut runner, P3, fewer);
        assert!(
            recommended(&runner, P2) && recommended(&runner, P3),
            "{phase:?}"
        );
        assert!(published(&runner, P2).auto_pass_recommended);
        assert!(published(&runner, P3).auto_pass_recommended);

        // A real team pass: P2 passes through the engine; P3 is still pending and
        // is judged by P3's own mode; P2 (already passed) owns no pending seat.
        engine::game::engine::apply(runner.state_mut(), P2, GameAction::PassPriority)
            .expect("the representative may pass");
        assert!(
            runner.state().priority_passes.contains(&P2),
            "{phase:?}: P2's pass is recorded and the team has not finished passing"
        );
        assert!(!recommended(&runner, P2), "{phase:?}: P2 already passed");
        assert!(
            recommended(&runner, P3),
            "{phase:?}: P3 still pending on Fewer stops"
        );
        set_mode(&mut runner, P3, None);
        assert!(
            !recommended(&runner, P3),
            "{phase:?}: P3 pending on Normal holds"
        );

        // CR 117.6 + CR 805.5b: the team retains priority. The engine parks
        // the window on P3, whose decision is still pending.
        let mut parked = team_window(P3, phase);
        set_mode(&mut parked, P2, fewer);
        set_mode(&mut parked, P3, None);
        assert!(!recommended(&parked, P2), "{phase:?}: P2 already passed");
        assert!(
            !recommended(&parked, P3),
            "{phase:?}: representative P3 on Normal holds"
        );
        set_mode(&mut parked, P3, fewer);
        assert!(!recommended(&parked, P2), "{phase:?}: P2 already passed");
        assert!(
            recommended(&parked, P3),
            "{phase:?}: representative P3 passes"
        );

        // A stop is one teammate's, read while both are still pending: P3's
        // OpponentsTurns stop holds P3, not P2.
        let mut both = team_window(P2, phase);
        set_mode(&mut both, P2, fewer);
        set_mode(&mut both, P3, fewer);
        both.state_mut().phase_stops.insert(
            P3,
            vec![PhaseStop {
                phase,
                scope: PhaseStopScope::OpponentsTurns,
            }],
        );
        assert!(
            recommended(&both, P2),
            "{phase:?}: P3's stop does not hold P2"
        );
        assert!(!recommended(&both, P3), "{phase:?}: P3's own stop holds P3");
    }
}

/// A spectator's published view never carries a pass recommendation, even when
/// every seat has passed-worthy windows and a mode entry exists under the
/// spectator's id.
#[test]
fn a_spectators_published_view_carries_no_recommendation() {
    let spectator = PlayerId(7);
    let mut runner = bolt_window(GameScenario::new_n_player(3, 42), P0, P1, Phase::End);
    set_mode(
        &mut runner,
        P1,
        Some(PriorityPassingMode::SkipLowUseWindows),
    );
    set_mode(
        &mut runner,
        spectator,
        Some(PriorityPassingMode::SkipLowUseWindows),
    );
    assert!(
        published(&runner, P1).auto_pass_recommended,
        "the seat is told"
    );
    let mut state = runner.state().clone();
    bind_interaction_authority(&mut state, InteractionSessionId("i-spectator".into()))
        .expect("bind");
    let filtered = filter_state_for_unseated_viewer(&state);
    let view = derive_viewer_interaction(&state, &filtered, spectator);
    assert!(
        !view.auto_pass_recommended,
        "a spectator is never told to pass"
    );
    assert!(!view.can_submit);
}

/// A 2HG board at End with Team A's shared turn controlled by P2 (CR 723.5): P2 owns the
/// pending decisions of both P0 and P1 (CR 805.5b). `bolt_seat` gets a castable Bolt.
fn controlled_team_window(bolt_seat: Option<PlayerId>) -> GameRunner {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    if let Some(seat) = bolt_seat {
        give_bolt(&mut sc, seat);
    }
    let mut runner = sc.build();
    control_team_turn(&mut runner);
    runner
}

/// Team A's shared turn is controlled by P2 and its window is on P0 (CR 723.5).
fn control_team_turn(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.active_player = P0;
    // The engine seats the controller as the priority holder for the controlled
    // team's window (`pass_priority_legality`), as in the single-seat test above.
    state.priority_player = P2;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    state.turn_decision_controller = Some(P2);
}

/// CR 723.5 + CR 805.5b + CR 810.2: a controller owns SEVERAL pending decisions. In 2HG
/// the opposing team's seat P2 controls Team A's shared turn, so P0's and P1's End
/// windows are both P2's. The engine enumerates the controlled team's actions for each
/// of those windows, so a Bolt on either seat is in the holder's own list and holds
/// Normal; the controller's Fewer stops passes both.
#[test]
fn a_controllers_own_mode_governs_both_teammates_windows() {
    let fewer = Some(PriorityPassingMode::SkipLowUseWindows);
    let owned = |runner: &GameRunner| -> Vec<PlayerId> {
        engine::game::turn_control::pending_decision_bindings(runner.state())
            .into_iter()
            .filter(|binding| binding.authorized_actor == P2)
            .map(|binding| binding.semantic_owner)
            .collect()
    };

    // No Bolt anywhere: both owned windows are passable under Normal.
    let empty = controlled_team_window(None);
    assert_eq!(
        owned(&empty),
        [P0, P1],
        "P2 controls both teammates' windows"
    );
    assert!(recommended(&empty, P2), "no Bolt: both windows passable");
    assert!(published(&empty, P2).auto_pass_recommended);

    // A Bolt on either teammate holds the controller's recommendation under Normal and
    // passes under the controller's Fewer stops; the teammates' own modes are not read.
    for bolt_seat in [P0, P1] {
        let mut runner = controlled_team_window(Some(bolt_seat));
        assert_offers_pass_and_bolt(&runner, P2);
        set_mode(&mut runner, P2, None);
        assert!(
            !recommended(&runner, P2),
            "Bolt on {bolt_seat:?}: Normal holds while an owned window is castable"
        );
        assert!(!published(&runner, P2).auto_pass_recommended);
        set_mode(&mut runner, P2, fewer);
        assert!(
            recommended(&runner, P2),
            "Bolt on {bolt_seat:?}: the controller's Fewer stops passes every owned window"
        );
        assert!(published(&runner, P2).auto_pass_recommended);
        set_mode(&mut runner, P2, None);
        set_mode(&mut runner, P0, fewer);
        set_mode(&mut runner, P1, fewer);
        assert!(
            !recommended(&runner, P2),
            "Bolt on {bolt_seat:?}: the controlled teammates' Fewer stops does not pass P2's windows"
        );
    }
}

/// Zhur-Taa Druid (printed text): a mana creature whose tap fires a beneficial non-mana
/// trigger, so its controller's own main-phase window is held (rung G1, CR 605.1b).
const ZHUR_TAA_DRUID: &str = "{T}: Add {G}.
Whenever you tap this creature for mana, it deals 1 damage to each opponent.";

/// Reachable mixed passability, read through the real publication
/// (`derive_viewer_interaction`, which asks `viewer_pass_recommendation` with no supplied
/// list). P2 controls Team A's main-phase window and owns both pending decisions (CR 723.5,
/// CR 805.5b). The Druid's G1 hold belongs to ONE seat's own board, so exactly one of the
/// two windows is held whichever seat controls the Druid; the controller is told to pass
/// only when neither is. With no Druid both windows pass.
#[test]
fn a_controller_is_published_held_when_either_owned_window_is_held() {
    let window = |druid_seat: Option<PlayerId>| {
        let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        sc.at_phase(Phase::PreCombatMain);
        if let Some(seat) = druid_seat {
            sc.add_creature_from_oracle(seat, "Zhur-Taa Druid", 1, 1, ZHUR_TAA_DRUID);
        }
        let mut runner = sc.build();
        control_team_turn(&mut runner);
        runner
    };
    let empty = window(None);
    assert!(
        recommended(&empty, P2) && published(&empty, P2).auto_pass_recommended,
        "no Druid: both owned windows pass, published and scoped"
    );
    for druid_seat in [P0, P1] {
        let runner = window(Some(druid_seat));
        assert!(
            !published(&runner, P2).auto_pass_recommended,
            "Druid on {druid_seat:?}: one owned window is held, so the published view is not a pass"
        );
        assert!(
            !recommended(&runner, P2),
            "Druid on {druid_seat:?}: the scoped recommendation agrees"
        );
    }
}

/// CR 513.1 + CR 603.3: Alert Heedbonder's end-step trigger (printed text) puts
/// an object on the stack in the opponent's End step. Fewer stops does not skip
/// that window; once it resolves, the empty End window passes.
#[test]
fn a_real_end_step_trigger_is_not_skipped_and_the_window_after_it_is() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PostCombatMain);
    sc.add_creature_from_oracle(
        P0,
        "Alert Heedbonder",
        2,
        4,
        "Vigilance\nAt the beginning of your end step, you gain 1 life for each creature you control with vigilance.",
    );
    give_bolt(&mut sc, P1);
    let mut runner = sc.build();
    set_mode(
        &mut runner,
        P1,
        Some(PriorityPassingMode::SkipLowUseWindows),
    );
    let pass = |runner: &mut GameRunner, seat: PlayerId| {
        engine::game::engine::apply(runner.state_mut(), seat, GameAction::PassPriority)
            .expect("pass");
    };
    pass(&mut runner, P0);
    pass(&mut runner, P1);
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().stack.len(), 1, "the trigger is on the stack");
    pass(&mut runner, P0);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert_offers_pass_and_bolt(&runner, P1);
    assert!(!recommended(&runner, P1), "the trigger holds the window");

    pass(&mut runner, P1);
    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    assert_eq!(runner.state().phase, Phase::End);
    pass(&mut runner, P0);
    assert!(recommended(&runner, P1), "the empty window after it passes");
}

const MANA_VAULT: &str = "This artifact doesn't untap during your untap step.
At the beginning of your upkeep, you may pay {4}. If you do, untap this artifact.
At the beginning of your draw step, if this artifact is tapped, it deals 1 damage to you.
{T}: Add {C}{C}{C}.";

/// CR 503.1 + CR 504.2 + CR 603.2b: Mana Vault's upkeep and draw-step triggers
/// (printed text) put an object on the stack in an opponent's upkeep and draw
/// step. Fewer stops does not skip those windows; the empty window of the same
/// step passes once each has resolved.
#[test]
fn a_real_upkeep_or_draw_trigger_is_not_skipped_and_the_window_after_it_is() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    let vault = sc
        .add_artifact_from_oracle(P0, "Mana Vault", MANA_VAULT)
        .id();
    sc.add_card_to_library_top(P0, "Mountain");
    // Four untapped lands, so P0 can pay {4} and is therefore asked (CR 118.3).
    for _ in 0..4 {
        sc.add_basic_land(P0, ManaColor::Red);
    }
    give_bolt(&mut sc, P1);
    let mut runner = sc.build();
    runner.state_mut().objects.get_mut(&vault).unwrap().tapped = true;
    set_mode(
        &mut runner,
        P1,
        Some(PriorityPassingMode::SkipLowUseWindows),
    );
    let pass = |runner: &mut GameRunner, seat: PlayerId| {
        engine::game::engine::apply(runner.state_mut(), seat, GameAction::PassPriority)
            .expect("pass");
    };
    let assert_trigger_holds = |runner: &mut GameRunner, phase: Phase| {
        assert_eq!(runner.state().phase, phase);
        assert_eq!(runner.state().active_player, P0);
        assert!(runner.state().objects[&vault].tapped);
        assert_eq!(runner.state().stack.len(), 1, "{phase:?} trigger");
        assert_eq!(runner.state().stack[0].source_id, vault);
        pass_until(runner, P1);
        assert_offers_pass_and_bolt(runner, P1);
        assert!(!recommended(runner, P1), "{phase:?}: the trigger holds");
    };
    let assert_empty_window_passes = |runner: &mut GameRunner, phase: Phase| {
        assert_eq!(runner.state().phase, phase);
        assert!(runner.state().stack.is_empty(), "{phase:?}");
        pass_until(runner, P1);
        assert_offers_pass_and_bolt(runner, P1);
        assert!(
            recommended(runner, P1),
            "{phase:?}: the empty window passes"
        );
    };

    // P1's end step; both pass, and the turn moves to P0's upkeep.
    open_step(&mut runner, P1);
    pass(&mut runner, P1);
    pass(&mut runner, P0);
    assert_trigger_holds(&mut runner, Phase::Upkeep);
    pass(&mut runner, P1);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player, .. } if player == P0
    ));
    engine::game::engine::apply(
        runner.state_mut(),
        P0,
        GameAction::DecideOptionalEffect { accept: false },
    )
    .expect("P0 declines to pay {4}");
    assert_empty_window_passes(&mut runner, Phase::Upkeep);

    pass(&mut runner, P1);
    assert_trigger_holds(&mut runner, Phase::Draw);
    let life = runner.state().players[0].life;
    pass(&mut runner, P1);
    assert_eq!(runner.state().players[0].life, life - 1);
    assert_empty_window_passes(&mut runner, Phase::Draw);
}

/// CR 723.5 + CR 805.8: a controlled team turn reached by public actions. P2
/// casts Worst Fears at P0, so on Team A's next turn P2 makes both teammates'
/// decisions. The End window with a payable Bolt follows P2's mode, not P0's,
/// and no auto-pass refusal is published.
#[test]
fn a_worst_fears_team_turn_reads_the_controllers_fewer_stops() {
    let db = crate::support::shared_card_db().expect("the committed integration card fixture");
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::PreCombatMain);
    for seat in [P0, P1, P2, P3] {
        sc.with_library_top(seat, &["Swamp", "Swamp", "Swamp"]);
    }
    for _ in 0..8 {
        sc.add_real_card(P2, "Swamp", Zone::Battlefield, db);
    }
    let fears = sc.add_real_card(P2, "Worst Fears", Zone::Hand, db);
    give_bolt(&mut sc, P0);
    let mut runner = sc.build();
    let drive = |runner: &mut GameRunner, active: PlayerId, phase: Phase| {
        for _ in 0..200 {
            let state = runner.state();
            if state.active_player == active
                && state.phase == phase
                && state.stack.is_empty()
                && matches!(state.waiting_for, WaitingFor::Priority { .. })
            {
                return;
            }
            let action = match state.waiting_for {
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
                // CR 805.6a: the team picks which teammate draws next.
                WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                    GameAction::ChooseDrawStepPlayer {
                        player: candidates[0],
                    }
                }
                ref other => panic!("unexpected prompt on the way: {other:?}"),
            };
            runner.act(action).expect("advance the turn");
        }
        panic!("never reached {active:?} {phase:?}");
    };
    drive(&mut runner, P2, Phase::PreCombatMain);
    runner.cast(fears).target_player(P0).resolve();
    drive(&mut runner, P0, Phase::End);
    assert_eq!(runner.state().turn_decision_controller, Some(P2));
    assert_offers_pass_and_bolt(&runner, P2);

    set_mode(
        &mut runner,
        P0,
        Some(PriorityPassingMode::SkipLowUseWindows),
    );
    assert!(
        !recommended(&runner, P2),
        "the controlled seat's own mode is not read"
    );
    set_mode(
        &mut runner,
        P2,
        Some(PriorityPassingMode::SkipLowUseWindows),
    );
    assert!(recommended(&runner, P2));
    assert!(published(&runner, P2).auto_pass_recommended);
    assert_eq!(
        engine::game::derived_views::derive_views(runner.state(), Some(P2)).auto_pass_refusal,
        None
    );
}

/// CR 904.2 + CR 805.4: Archenemy. The heroes pass the archenemy's windows and
/// the archenemy passes the heroes' windows, each only on their own Fewer stops.
#[test]
fn fewer_stops_covers_both_sides_of_an_archenemy_game() {
    for (active, viewer) in [(P0, P1), (P0, P2), (P0, P3), (P1, P0)] {
        for phase in WINDOWS {
            let sc = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
            let mut runner = bolt_window(sc, active, viewer, phase);
            assert!(
                !recommended(&runner, viewer),
                "{viewer:?} {phase:?}: Normal holds"
            );
            set_mode(
                &mut runner,
                viewer,
                Some(PriorityPassingMode::SkipLowUseWindows),
            );
            assert!(
                recommended(&runner, viewer),
                "{viewer:?} {phase:?}: Fewer stops passes"
            );
        }
    }
}
