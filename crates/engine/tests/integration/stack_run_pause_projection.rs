//! CR 117.1 + CR 117.4: `DerivedViews::stack_run_pause`, the engine's
//! viewer-scoped answer to "my own Resolve All run waits on my explicit pass
//! here", read through the same viewer projection the adapters send
//! (`filter_state_for_viewer` + `derive_filtered_views`). Every board is built
//! from printed cards and driven through public actions.

use engine::database::card_db::CardDatabase;
use engine::game::derived_views::{
    derive_filtered_views, DerivedViews, PassDestination, StackRunPause,
};
use engine::game::engine::apply;
use engine::game::interaction::{bind_interaction_authority, submit_interaction_with_rejection};
use engine::game::players::team_life_total;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::{
    authorized_submitter_for_player, authorized_submitters, turn_decision_maker,
};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::actions::{GameAction, ResolveAllScope};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AutoPassMode, AutoPassRequest, FirstPass, GameState, PriorityPassingMode, TurnBoundary,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::InteractionSessionId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const SCUTE_COUNT: usize = 3;

fn card_db() -> &'static CardDatabase {
    shared_card_db().expect("the committed integration card fixture")
}

/// What `viewer`'s client receives: the filtered state and its derived views.
fn viewer_snapshot(runner: &GameRunner, viewer: PlayerId) -> (GameState, DerivedViews) {
    let state = runner.state();
    let filtered = filter_state_for_viewer(state, viewer);
    let views = derive_filtered_views(state, &filtered, Some(viewer));
    (filtered, views)
}

/// Whether `viewer`'s snapshot carries their own Resolve All overlay, the
/// state the action button shows "Resolving Stack..." (its cancel) for.
fn sees_own_run(filtered: &GameState, viewer: PlayerId) -> bool {
    matches!(
        filtered.auto_pass.get(&viewer),
        Some(AutoPassMode::UntilStackEmpty { .. })
    )
}

fn set_mode(runner: &mut GameRunner, seat: PlayerId, mode: PriorityPassingMode) {
    apply(
        runner.state_mut(),
        seat,
        GameAction::SetPriorityPassingMode { mode },
    )
    .expect("a seat may set its own priority passing mode");
}

/// The action the client's Resolve All button sends.
fn resolve_all() -> GameAction {
    GameAction::BeginResolveAll {
        max_resolutions: 0,
        scope: ResolveAllScope::Own,
    }
}

fn priority_holder(state: &GameState) -> PlayerId {
    match state.waiting_for {
        WaitingFor::Priority { player } => player,
        ref other => panic!("expected a priority window, got {other:?}"),
    }
}

/// `seats` players; P0 is active in its precombat main with three Scute Swarm
/// and a Forest in hand. `full_control` seats choose Full Control through the
/// public action. Playing the Forest puts three Scute landfall triggers on the
/// stack (one land, so each takes the Insect branch) with priority on P0.
fn scute_run_board(seats: u8, full_control: &[PlayerId]) -> GameRunner {
    let mut scenario = GameScenario::new_n_player(seats, 0x5C07E);
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..SCUTE_COUNT {
        scenario.add_real_card(P0, "Scute Swarm", Zone::Battlefield, card_db());
    }
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, card_db());
    let mut runner = scenario.build();
    for &seat in full_control {
        set_mode(&mut runner, seat, PriorityPassingMode::FullControl);
    }
    let card_id = runner.state().objects[&forest].card_id;
    apply(
        runner.state_mut(),
        P0,
        GameAction::PlayLand {
            object_id: forest,
            card_id,
        },
    )
    .expect("playing the Forest is legal");
    if let WaitingFor::OrderTriggers { triggers, .. } = runner.state().waiting_for.clone() {
        apply(
            runner.state_mut(),
            P0,
            GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
        )
        .expect("the identity order is legal");
    }
    assert_eq!(
        runner.state().stack.len(),
        SCUTE_COUNT,
        "reach guard: three Scute landfall triggers are on the stack"
    );
    assert_eq!(priority_holder(runner.state()), P0);
    runner
}

/// CR 117.1 + CR 117.4: a Full Control requester's own run stops at each of
/// their windows. The engine publishes the pause to them alone, with the pass
/// offered, until the stack is empty; then the pause and the overlay are gone.
fn assert_full_control_owner_steps_own_run(seats: u8) {
    let mut runner = scute_run_board(seats, &[P0]);
    apply(runner.state_mut(), P0, resolve_all()).expect("P0 begins Resolve All");

    let mut passes = 0;
    while !runner.state().stack.is_empty() {
        assert!(passes < SCUTE_COUNT, "the run terminates");
        assert_eq!(priority_holder(runner.state()), P0, "the run waits on P0");
        let (filtered, own) = viewer_snapshot(&runner, P0);
        assert!(sees_own_run(&filtered, P0), "P0 still sees its run");
        assert_eq!(own.stack_run_pause, Some(StackRunPause::FullControl));
        assert_eq!(own.pass_destination, Some(PassDestination::Resolve));
        for other in (1..seats).map(PlayerId) {
            let (_, theirs) = viewer_snapshot(&runner, other);
            assert_eq!(
                theirs.stack_run_pause, None,
                "seat {other:?} never sees P0's pause"
            );
        }
        let before = runner.state().stack.len();
        apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
        assert_eq!(runner.state().stack.len(), before - 1, "one entry per pass");
        passes += 1;
    }
    assert!(passes >= 1, "reach guard: at least one window waited on P0");

    let (filtered, own) = viewer_snapshot(&runner, P0);
    assert_eq!(own.stack_run_pause, None, "the pause ends with the stack");
    assert!(
        !sees_own_run(&filtered, P0),
        "the overlay ends with the stack"
    );
}

#[test]
fn full_control_owner_steps_own_run_two_seats() {
    assert_full_control_owner_steps_own_run(2);
}

#[test]
fn full_control_owner_steps_own_run_three_seat_free_for_all() {
    assert_full_control_owner_steps_own_run(3);
}

/// CR 117.3d + CR 117.4: Pass turn replaces the requester's own run. The raw
/// request is an explicit first pass even on Full Control; a reaction-aware
/// request (including a captured press admitted after a mode write) keeps that
/// window. Full Control retires either request, with no run or record revived.
#[test]
fn pass_turn_replaces_a_full_control_resolve_all_without_rearming() {
    for first_pass in [FirstPass::Unconditional, FirstPass::UnlessResponse] {
        let mut runner = scute_run_board(2, &[P0]);
        apply(runner.state_mut(), P0, resolve_all()).expect("P0 begins its own run");
        let (filtered, before) = viewer_snapshot(&runner, P0);
        assert!(sees_own_run(&filtered, P0));
        assert_eq!(before.stack_run_pause, Some(StackRunPause::FullControl));
        assert_eq!(runner.state().stack.len(), SCUTE_COUNT);

        apply(
            runner.state_mut(),
            P0,
            GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                    first_pass,
                },
            },
        )
        .expect("Pass turn replaces the owner's run");
        if first_pass == FirstPass::Unconditional {
            // The run is gone, so the other seat's ordinary pass is no longer
            // driven by it. Complete that round explicitly before inspecting
            // the next Full Control window.
            assert_eq!(priority_holder(runner.state()), P1);
            assert!(runner.state().priority_passes.contains(&P0));
            apply(runner.state_mut(), P1, GameAction::PassPriority)
                .expect("P1 completes the ordinary pass round");
        } else {
            assert_eq!(priority_holder(runner.state()), P0);
            assert!(runner.state().priority_passes.is_empty());
        }

        let passed = usize::from(first_pass == FirstPass::Unconditional);
        assert_eq!(runner.state().stack.len(), SCUTE_COUNT - passed);
        assert_eq!(priority_holder(runner.state()), P0);
        assert!(runner.state().stack_resolution_session.is_none());
        assert!(!runner.state().auto_pass.contains_key(&P0));
        assert!(!runner.state().pass_turn_shortcuts.contains_key(&P0));
        let (filtered, after) = viewer_snapshot(&runner, P0);
        assert!(!sees_own_run(&filtered, P0));
        assert_eq!(after.stack_run_pause, None);
        assert_eq!(after.pass_destination, Some(PassDestination::Resolve));

        set_mode(&mut runner, P0, PriorityPassingMode::SkipLowUseWindows);
        assert!(!runner.state().auto_pass.contains_key(&P0));
        assert!(!runner.state().pass_turn_shortcuts.contains_key(&P0));
        assert_eq!(runner.state().stack.len(), SCUTE_COUNT - passed);
    }
}

/// CR 117.4: without Full Control the run needs no pass from its owner, and
/// the engine publishes no pause at any point.
#[test]
fn standard_owner_run_publishes_no_pause() {
    let mut runner = scute_run_board(3, &[]);
    apply(runner.state_mut(), P0, resolve_all()).expect("P0 begins Resolve All");
    assert!(runner.state().stack.is_empty(), "the run collapses at once");
    for seat in [P0, P1, P2] {
        assert_eq!(viewer_snapshot(&runner, seat).1.stack_run_pause, None);
    }
}

/// CR 117.1 + CR 117.4: a cancel-only window. P0's run waits on P1, who holds
/// Full Control but did not ask for the run: P0 sees its run and no pause, so
/// the button stays "Resolving Stack..."; P1 has no run and is offered an
/// ordinary pass.
#[test]
fn run_waiting_on_another_seat_publishes_no_pause() {
    let mut runner = scute_run_board(3, &[P1]);
    apply(runner.state_mut(), P0, resolve_all()).expect("P0 begins Resolve All");
    assert_eq!(
        priority_holder(runner.state()),
        P1,
        "reach guard: the run stopped at P1's window"
    );
    assert!(!runner.state().stack.is_empty());

    let (owner_state, owner) = viewer_snapshot(&runner, P0);
    assert!(sees_own_run(&owner_state, P0), "P0 still sees its run");
    assert_eq!(owner.stack_run_pause, None, "the run is not waiting on P0");

    let (holder_state, holder) = viewer_snapshot(&runner, P1);
    assert!(!sees_own_run(&holder_state, P1), "P1 has no run of its own");
    assert_eq!(holder.stack_run_pause, None);
    assert_eq!(holder.pass_destination, Some(PassDestination::Resolve));
}

/// P1 casts Worst Fears at P0 ("You control target player during that
/// player's next turn"), and play passes into P0's turn, which P1 controls
/// (CR 723.1). P0 has two Mountains and two Shocks; every seat has a library.
fn controlled_turn_board(seats: u8) -> (GameRunner, [ObjectId; 2]) {
    let mut scenario = GameScenario::new_n_player(seats, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in (0..seats).map(PlayerId) {
        for _ in 0..5 {
            scenario.add_real_card(seat, "Forest", Zone::Library, card_db());
        }
    }
    for _ in 0..8 {
        scenario.add_basic_land(P1, ManaColor::Black);
    }
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let worst_fears = scenario.add_real_card(P1, "Worst Fears", Zone::Hand, card_db());
    let shocks = [
        scenario.add_real_card(P0, "Shock", Zone::Hand, card_db()),
        scenario.add_real_card(P0, "Shock", Zone::Hand, card_db()),
    ];
    let mut runner = scenario.build();
    pass_until(&mut runner, main_phase_of(P1));
    runner.cast(worst_fears).target_player(P0).resolve();
    pass_until(&mut runner, |state| {
        main_phase_of(P0)(state) && state.turn_decision_controller == Some(P1)
    });
    assert_eq!(
        authorized_submitters(runner.state()),
        vec![P1],
        "reach guard: CR 723.1 control is live and routes away from P0"
    );
    assert_eq!(turn_decision_maker(runner.state()), P1);
    (runner, shocks)
}

fn pass_until(runner: &mut GameRunner, reached: impl Fn(&GameState) -> bool) {
    for _ in 0..400 {
        if reached(runner.state()) {
            return;
        }
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            // CR 805.6a: a Two-Headed Giant team chooses its draw order.
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                }
            }
            other => panic!("unexpected prompt on the way: {other:?}"),
        };
        runner.act(action).expect("pass the turn along");
    }
    panic!("never reached; at {:?}", runner.state().waiting_for);
}

fn main_phase_of(seat: PlayerId) -> impl Fn(&GameState) -> bool {
    move |state| {
        state.active_player == seat
            && state.phase == Phase::PreCombatMain
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
    }
}

/// CR 723.5: under Worst Fears, P1 makes P0's decisions and P1's own Full
/// Control answers P0's windows. P1 casts P0's two Shocks and begins Resolve
/// All for P0. The run belongs to P0's seat, and P1's snapshot keeps only P1's
/// own overlay, so P1 sees no run and no pause: P1 gets the ordinary Resolve,
/// and its passes empty the stack. P0's snapshot does carry the run, and the
/// session does stop at P0's window, but P0 answers nothing while controlled,
/// so P0 is published no pause either. The paired Resolve-and-cancel is for the
/// player who owns the run and answers the window.
#[test]
fn controlled_seat_run_offers_the_controller_an_ordinary_resolve() {
    let (mut runner, shocks) = controlled_turn_board(2);
    set_mode(&mut runner, P1, PriorityPassingMode::FullControl);
    for shock in shocks {
        runner.cast(shock).target_player(P1).commit();
    }
    assert_eq!(runner.stack_names(), ["Shock", "Shock"]);
    runner
        .act(resolve_all())
        .expect("P1 begins Resolve All for P0");

    let mut passes = 0;
    while !runner.state().stack.is_empty() {
        assert!(passes < 4, "the run terminates");
        let (filtered, controller) = viewer_snapshot(&runner, P1);
        assert!(!sees_own_run(&filtered, P1), "P1 has no run of its own");
        assert_eq!(controller.stack_run_pause, None);
        assert_eq!(controller.pass_destination, Some(PassDestination::Resolve));
        let (controlled_state, controlled) = viewer_snapshot(&runner, P0);
        if passes == 0 {
            assert_eq!(priority_holder(runner.state()), P0, "the run stops at P0");
            assert!(
                sees_own_run(&controlled_state, P0),
                "reach guard: P0's snapshot carries the run"
            );
        }
        assert_eq!(controlled.stack_run_pause, None, "P0 answers nothing");
        runner
            .act(GameAction::PassPriority)
            .expect("P1 passes for P0");
        passes += 1;
    }
    assert!(passes >= 1, "reach guard: a window waited on P1");
}

/// CR 117.1 + CR 117.4: a cancel-only window for a Full Control owner. P0 and
/// P1 both hold Full Control; P0 begins Resolve All, steps its own window with
/// an explicit pass, and the run parks at P1's window, a seat that is not in
/// the run. P0 still sees its run (the cancel) and no pause: P0 answers
/// nothing here. P1 has no run and is offered an ordinary pass.
///
/// This is the case the `viewer_answers_runner_seat` clause of
/// `engine::stack_run_pause` exists for. The other clauses (the run is P0's,
/// the session holds a Committed run, and P1's window stops on P1's Full
/// Control) all pass at P1's window, so only that clause withholds the pause.
/// `run_waiting_on_another_seat_publishes_no_pause` (P0 Standard) also parks at
/// P1's window with P1 on Full Control, so both parked-run tests exercise it.
#[test]
fn full_control_owner_run_parked_at_another_seat_publishes_no_pause() {
    let mut runner = scute_run_board(3, &[P0, P1]);
    apply(runner.state_mut(), P0, resolve_all()).expect("P0 begins Resolve All");
    assert_eq!(
        priority_holder(runner.state()),
        P0,
        "reach guard: the run first waits on P0's own window"
    );
    let (filtered, own) = viewer_snapshot(&runner, P0);
    assert!(sees_own_run(&filtered, P0));
    assert_eq!(
        own.stack_run_pause,
        Some(StackRunPause::FullControl),
        "reach guard: P0's own window publishes the pause"
    );

    apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    assert_eq!(
        priority_holder(runner.state()),
        P1,
        "reach guard: the run parked at P1's window"
    );
    assert_eq!(runner.state().stack.len(), SCUTE_COUNT, "nothing resolved");

    let (owner_state, owner) = viewer_snapshot(&runner, P0);
    assert!(sees_own_run(&owner_state, P0), "P0 still sees its run");
    assert_eq!(owner.stack_run_pause, None, "the window is P1's, not P0's");

    let (holder_state, holder) = viewer_snapshot(&runner, P1);
    assert!(!sees_own_run(&holder_state, P1), "P1 has no run of its own");
    assert_eq!(holder.stack_run_pause, None);
    assert_eq!(holder.pass_destination, Some(PassDestination::Resolve));
}

/// CR 723.5 + CR 117.1: the controller's own run is paused at every window it
/// answers, its own and the controlled seat's. Worst Fears is still in force
/// (P1 makes P0's decisions), P1 has P0 cast its two Shocks and passes for P0;
/// the stack then waits on P1's own window. P1 begins its own Resolve All
/// there. After each resolution priority returns to the active seat P0
/// (CR 117.3b), a window P1 answers for P0. At every window until the stack is
/// empty P1 sees its run, is published the pause and is offered the pass; P0's
/// snapshot carries no run and no pause.
#[test]
fn controller_own_seat_run_during_a_controlled_turn_publishes_the_pause() {
    controller_run_pauses_at_every_window_it_answers(2, &[]);
}

/// The same controlled-turn run at a three-seat table: the bystander P2 is
/// passed by the run and is never published a pause, nor is P0.
#[test]
fn controller_run_in_a_three_seat_game_publishes_to_the_controller_only() {
    controller_run_pauses_at_every_window_it_answers(3, &[]);
}

/// CR 117.1, per seat: the bystander P2 also holds Full Control, so the run
/// stops at P2's own window too. P2 answers that window, so P1 keeps its run
/// (the cancel) and is published no pause there, and P2, which owns no run, is
/// published none either. P0's and P1's windows still publish the pause to P1.
#[test]
fn controller_run_parked_at_a_full_control_bystander_publishes_no_pause() {
    controller_run_pauses_at_every_window_it_answers(3, &[P2]);
}

/// Drives P1's own Full Control Resolve All during P0's controlled turn
/// (`seats` players, `full_control_bystanders` on Full Control too) to an empty
/// stack, checking every window: P1 is published the pause exactly at the
/// windows P1 answers, and no other seat is ever published one.
fn controller_run_pauses_at_every_window_it_answers(
    seats: u8,
    full_control_bystanders: &[PlayerId],
) {
    let (mut runner, shocks) = controlled_turn_board(seats);
    set_mode(&mut runner, P1, PriorityPassingMode::FullControl);
    for &seat in full_control_bystanders {
        set_mode(&mut runner, seat, PriorityPassingMode::FullControl);
    }
    for shock in shocks {
        runner.cast(shock).target_player(P1).commit();
    }
    assert_eq!(runner.stack_names(), ["Shock", "Shock"]);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes for P0");
    assert_eq!(
        priority_holder(runner.state()),
        P1,
        "reach guard: the stack waits on P1's own window"
    );
    assert_eq!(
        runner.state().turn_decision_controller,
        Some(P1),
        "reach guard: the control effect is still live"
    );
    assert_eq!(runner.state().stack.len(), 2);

    apply(runner.state_mut(), P1, resolve_all()).expect("P1 begins its own Resolve All");
    assert_eq!(
        priority_holder(runner.state()),
        P1,
        "the run waits on P1's own window"
    );
    assert_eq!(
        runner.state().stack.len(),
        2,
        "Full Control kept both Shocks"
    );

    let mut windows = Vec::new();
    while !runner.state().stack.is_empty() {
        assert!(windows.len() < 9, "the run terminates");
        let holder = priority_holder(runner.state());
        let (own_state, own) = viewer_snapshot(&runner, P1);
        assert!(
            sees_own_run(&own_state, P1),
            "P1's run is up at {holder:?}'s window"
        );
        if holder == P0 || holder == P1 {
            assert_eq!(
                own.stack_run_pause,
                Some(StackRunPause::FullControl),
                "P1 answers {holder:?}'s window inside its own run"
            );
            assert_eq!(own.pass_destination, Some(PassDestination::Resolve));
        } else {
            assert_eq!(
                own.stack_run_pause, None,
                "{holder:?} answers its own window"
            );
        }
        for seat in (0..seats).map(PlayerId).filter(|&seat| seat != P1) {
            let (seat_state, view) = viewer_snapshot(&runner, seat);
            assert!(!sees_own_run(&seat_state, seat), "{seat:?} has no run");
            assert_eq!(view.stack_run_pause, None, "{seat:?} owns no run");
        }

        windows.push(holder);
        runner
            .act(GameAction::PassPriority)
            .expect("the answering player passes");
    }
    assert!(
        windows.contains(&P0),
        "reach guard: the run reached a window of the controlled seat P0"
    );
    for seat in (0..seats)
        .map(PlayerId)
        .filter(|&seat| seat != P0 && seat != P1)
    {
        assert_eq!(
            windows.contains(&seat),
            full_control_bystanders.contains(&seat),
            "reach guard: the run stops at {seat:?}'s window only under its Full Control"
        );
    }
    assert!(
        runner.state().stack_resolution_session.is_none(),
        "the run's session ends with the stack"
    );
    let (own_state, own) = viewer_snapshot(&runner, P1);
    assert!(!sees_own_run(&own_state, P1), "the run ends with the stack");
    assert_eq!(own.stack_run_pause, None);
}

const P3: PlayerId = PlayerId(3);

/// CR 805.8 + CR 723.5: in Two-Headed Giant, P0 casts Worst Fears at its own
/// teammate P1, so during P1's next turn, the team's next turn, P0 controls
/// P1's team: itself and P1. P0, the team's representative, is on Full Control
/// and begins its own Resolve All over two Shocks. After P0's own pass the
/// team's window moves to P1, which P0 answers. The runner stops there on the
/// Full Control P1's window inherits from P0 and keeps the run, so P0 must
/// still be published the pause and offered Resolve, at every window it
/// answers, until its passes empty the stack. No other seat is published one.
#[test]
fn controller_run_on_a_controlled_teammate_pauses_at_the_teammates_window() {
    let mut runner = controlled_teammate_board();
    let windows = drive_controlled_team_run(&mut runner, P0, &[P0, P1], P2, PassPath::Seat);
    assert!(
        windows.contains(&P1),
        "reach guard: the run reached the controlled teammate P1's window, windows {windows:?}"
    );
}

/// A bare pass by the controller must also leave every controlled teammate
/// window and finish the run (CR 723.5 + CR 805.5b).
#[test]
fn controller_run_on_a_controlled_teammate_finishes_through_bare_passes() {
    let mut runner = controlled_teammate_board();
    let windows = drive_controlled_team_run(&mut runner, P0, &[P0, P1], P2, PassPath::Submitter);
    assert!(
        windows.contains(&P1),
        "reach guard: the bare path reached the controlled teammate's window, windows {windows:?}"
    );
}

/// The pass the engine publishes to the controller's client at each window it
/// answers, the teammate's included, must finish the run (CR 723.5 + CR 805.5b).
#[test]
fn controller_run_on_a_controlled_teammate_finishes_through_published_passes() {
    let mut runner = controlled_teammate_board();
    let windows = drive_controlled_team_run(&mut runner, P0, &[P0, P1], P2, PassPath::Published);
    assert!(
        windows.contains(&P1),
        "reach guard: the published pass reached the controlled teammate's window, windows {windows:?}"
    );
}

#[test]
fn a_controllers_run_follows_its_own_mode_not_the_controlled_seats() {
    let mut runner = controlled_teammate_board();
    apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes its own window");
    assert_eq!(priority_holder(runner.state()), P1);
    assert_eq!(authorized_submitter_for_player(runner.state(), P1), P0);

    set_mode(&mut runner, P1, PriorityPassingMode::FullControl);
    set_mode(&mut runner, P0, PriorityPassingMode::Standard);
    let (filtered, views) = viewer_snapshot(&runner, P0);
    assert!(sees_own_run(&filtered, P0), "the committed run is retained");
    assert_eq!(priority_holder(runner.state()), P1);
    assert_eq!(views.stack_run_pause, None);

    set_mode(&mut runner, P0, PriorityPassingMode::FullControl);
    set_mode(&mut runner, P1, PriorityPassingMode::Standard);
    let (filtered, views) = viewer_snapshot(&runner, P0);
    assert!(sees_own_run(&filtered, P0));
    assert_eq!(priority_holder(runner.state()), P1);
    assert_eq!(views.stack_run_pause, Some(StackRunPause::FullControl));
}

/// CR 805.8: P1's Worst Fears targeting teammate P0 gives P1 control of the team.
/// Engine policy records one seat per pass, holder-first (CR 805.5b), even when
/// the controller is not the team's representative.
#[test]
fn nonrepresentative_controller_passes_holder_first_on_every_entry_path() {
    use engine::game::turn_control::{pending_decision_bindings, DecisionBinding};
    use engine::types::ability::TargetRef;
    use engine::types::game_state::CastPaymentMode;
    use engine::types::mana::{ManaType, ManaUnit};
    use std::collections::BTreeSet;

    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in (0..4).map(PlayerId) {
        for _ in 0..5 {
            scenario.add_real_card(seat, "Forest", Zone::Library, card_db());
        }
    }
    scenario.with_mana_pool(
        P1,
        (0..8)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let worst_fears = scenario.add_real_card(P1, "Worst Fears", Zone::Hand, card_db());
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&worst_fears].card_id;
    apply(
        runner.state_mut(),
        P1,
        GameAction::CastSpell {
            object_id: worst_fears,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("P1 casts Worst Fears during its team's main phase");
    apply(
        runner.state_mut(),
        P1,
        GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P0)],
        },
    )
    .expect("P1 targets its teammate P0");
    assert_eq!(runner.stack_names(), ["Worst Fears"]);
    pass_until(&mut runner, |state| {
        main_phase_of(P0)(state) && state.turn_decision_controller == Some(P1)
    });
    assert_eq!(authorized_submitters(runner.state()), vec![P1]);
    let bindings = pending_decision_bindings(runner.state());
    for owner in [P0, P1] {
        assert!(
            bindings.contains(&DecisionBinding {
                semantic_owner: owner,
                authorized_actor: P1,
            }),
            "reach guard: P1 answers both team seats"
        );
    }

    for path in [PassPath::Submitter, PassPath::Seat, PassPath::Published] {
        let mut runner = GameRunner::from_state(runner.state().clone());
        assert_eq!(priority_holder(runner.state()), P0);
        assert!(runner.state().priority_passes.is_empty());
        for (seat, expected_passes, next_holder) in [
            (P0, BTreeSet::from([P0]), P1),
            (P1, BTreeSet::from([P0, P1]), P2),
        ] {
            assert_eq!(priority_holder(runner.state()), seat);
            assert_eq!(authorized_submitter_for_player(runner.state(), seat), P1);
            path.pass(&mut runner, seat);
            assert_eq!(
                runner
                    .state()
                    .priority_passes
                    .iter()
                    .copied()
                    .collect::<BTreeSet<_>>(),
                expected_passes,
                "P1 records exactly one seat per pass, holder-first"
            );
            assert_eq!(
                priority_holder(runner.state()),
                next_holder,
                "after both passes the window leaves the controlled team"
            );
        }
    }
}

fn controlled_teammate_board() -> GameRunner {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in (0..4).map(PlayerId) {
        for _ in 0..5 {
            scenario.add_real_card(seat, "Forest", Zone::Library, card_db());
        }
    }
    for _ in 0..8 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let worst_fears = scenario.add_real_card(P0, "Worst Fears", Zone::Hand, card_db());
    let shocks = [
        scenario.add_real_card(P0, "Shock", Zone::Hand, card_db()),
        scenario.add_real_card(P0, "Shock", Zone::Hand, card_db()),
    ];
    let mut runner = scenario.build();
    pass_until(&mut runner, main_phase_of(P0));
    runner.cast(worst_fears).target_player(P1).resolve();
    pass_until(&mut runner, |state| {
        main_phase_of(P0)(state) && state.turn_decision_controller == Some(P0)
    });
    assert_eq!(
        authorized_submitters(runner.state()),
        vec![P0],
        "reach guard: P0 controls its team's decisions (CR 805.8)"
    );

    set_mode(&mut runner, P0, PriorityPassingMode::FullControl);
    for shock in shocks {
        runner.cast(shock).target_player(P2).commit();
    }
    assert_eq!(runner.stack_names(), ["Shock", "Shock"]);
    assert_eq!(priority_holder(runner.state()), P0);
    apply(runner.state_mut(), P0, resolve_all()).expect("P0 begins its own Resolve All");
    assert_eq!(
        priority_holder(runner.state()),
        P0,
        "the run waits on P0's own window"
    );
    assert_eq!(
        runner.state().stack.len(),
        2,
        "Full Control kept both Shocks"
    );

    runner
}

#[derive(Clone, Copy)]
enum PassPath {
    Seat,
    Submitter,
    /// The `pass_submission` the engine publishes to the answering client.
    Published,
}

impl PassPath {
    /// Passes at `holder`'s window as the player who answers it.
    fn pass(self, runner: &mut GameRunner, holder: PlayerId) {
        let submitter = authorized_submitter_for_player(runner.state(), holder);
        match self {
            PassPath::Seat => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("the answering player passes for the waiting seat");
            }
            PassPath::Submitter => {
                apply(runner.state_mut(), submitter, GameAction::PassPriority)
                    .expect("the answering player submits a bare pass");
            }
            PassPath::Published => {
                bind_interaction_authority(
                    runner.state_mut(),
                    InteractionSessionId("controlled-team-run".to_string()),
                )
                .expect("the interaction session binds");
                let submission = viewer_snapshot(runner, submitter)
                    .1
                    .pass_submission
                    .expect("the answering client is offered a pass");
                let applied =
                    submit_interaction_with_rejection(runner.state_mut(), submitter, submission, 0)
                        .expect("the published pass is admitted");
                assert_eq!(applied.action, GameAction::PassPriority);
                assert_eq!(applied.semantic_owner, holder);
            }
        }
    }
}

/// Drives `controller`'s own Full Control Resolve All in a four-player
/// Two-Headed Giant game to an empty stack. At every window `controller`
/// answers (`answered`: its own seat and the seats it controls), it alone is
/// published the pause and offered Resolve; no other seat is published a pause
/// or a run, and a seat is offered a pass only when it answers a decision there
/// (an uncontrolled teammate of the holder answers its own seat, CR 805.5a).
/// At a window another seat answers, the
/// controller gets no pause. Ends with the session, overlay and pause gone, both
/// Shocks' 4 damage on `shocked`'s team, and priority back with the active
/// team's representative P0 (CR 117.3b + CR 805.5b). Returns the windows in order.
fn drive_controlled_team_run(
    runner: &mut GameRunner,
    controller: PlayerId,
    answered: &[PlayerId],
    shocked: PlayerId,
    path: PassPath,
) -> Vec<PlayerId> {
    let mut windows = Vec::new();
    let life_before = team_life_total(runner.state(), shocked);
    while !runner.state().stack.is_empty() {
        assert!(
            windows.len() < 16,
            "the run terminates; windows {windows:?}"
        );
        let holder = priority_holder(runner.state());
        let (own_state, own) = viewer_snapshot(runner, controller);
        assert!(
            sees_own_run(&own_state, controller),
            "{controller:?}'s run is up at {holder:?}'s window"
        );
        let controller_answers = answered.contains(&holder);
        if controller_answers {
            assert_eq!(
                own.stack_run_pause,
                Some(StackRunPause::FullControl),
                "{controller:?} answers {holder:?}'s window inside its own run (passes {:?})",
                runner.state().priority_passes
            );
            assert_eq!(own.pass_destination, Some(PassDestination::Resolve));
        } else {
            assert_eq!(
                own.stack_run_pause, None,
                "{holder:?} answers its own window"
            );
        }
        for seat in (0..4).map(PlayerId).filter(|&seat| seat != controller) {
            let (seat_state, view) = viewer_snapshot(runner, seat);
            assert!(!sees_own_run(&seat_state, seat), "{seat:?} has no run");
            assert_eq!(view.stack_run_pause, None, "{seat:?} owns no run");
            // CR 805.5a + CR 723.5: a seat is offered a pass exactly when it
            // answers a pending decision here: a teammate of an uncontrolled
            // holder answers its own seat, a controlled seat answers nothing.
            let answers = engine::game::turn_control::pending_decision_bindings(runner.state())
                .iter()
                .any(|binding| binding.authorized_actor == seat);
            assert_eq!(
                view.pass_destination.is_some(),
                answers,
                "{seat:?} is offered a pass at {holder:?}'s window only if it answers a decision there"
            );
        }
        windows.push(holder);
        path.pass(runner, holder);
    }
    assert_eq!(
        team_life_total(runner.state(), shocked),
        life_before - 4,
        "both Shocks resolved"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "the active team has priority again after the last Shock"
    );
    assert!(
        runner.state().stack_resolution_session.is_none(),
        "the run's session ends with the stack"
    );
    let (own_state, own) = viewer_snapshot(runner, controller);
    assert!(
        !sees_own_run(&own_state, controller),
        "the run ends with the stack"
    );
    assert_eq!(own.stack_run_pause, None);
    windows
}

/// CR 805.8 + CR 723.5: in Two-Headed Giant, opponent P2 casts Worst Fears at
/// P1, so during the P0/P1 team's next turn P2 controls that whole team (both
/// pending team seats bind to P2). P2 casts P0's two Shocks, submits a bare
/// pass for the team, and begins its own Full Control Resolve All at its own
/// window. After the first Shock resolves (CR 117.3b), a seat-addressed pass
/// for P0 leaves P1's window. P2 alone sees the pause and is offered Resolve
/// at both controlled windows and its own; its passes empty the stack.
#[test]
fn controller_run_reaches_an_opposing_controlled_team_window_and_pauses_there() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in (0..4).map(PlayerId) {
        for _ in 0..5 {
            scenario.add_real_card(seat, "Forest", Zone::Library, card_db());
        }
    }
    for _ in 0..8 {
        scenario.add_basic_land(P2, ManaColor::Black);
    }
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let worst_fears = scenario.add_real_card(P2, "Worst Fears", Zone::Hand, card_db());
    let shocks = [
        scenario.add_real_card(P0, "Shock", Zone::Hand, card_db()),
        scenario.add_real_card(P0, "Shock", Zone::Hand, card_db()),
    ];
    let mut runner = scenario.build();
    pass_until(&mut runner, main_phase_of(P2));
    runner.cast(worst_fears).target_player(P1).resolve();
    pass_until(&mut runner, |state| {
        main_phase_of(P0)(state) && state.turn_decision_controller == Some(P2)
    });
    assert_eq!(
        authorized_submitters(runner.state()),
        vec![P2],
        "reach guard: P2 controls the P0/P1 team's decisions (CR 805.8)"
    );

    set_mode(&mut runner, P2, PriorityPassingMode::FullControl);
    for shock in shocks {
        runner.cast(shock).target_player(P3).commit();
    }
    assert_eq!(runner.stack_names(), ["Shock", "Shock"]);
    apply(runner.state_mut(), P2, GameAction::PassPriority)
        .expect("P2 submits a bare pass for the controlled team");
    assert_eq!(
        priority_holder(runner.state()),
        P2,
        "reach guard: P2's bare pass recorded the whole team"
    );
    apply(runner.state_mut(), P2, resolve_all()).expect("P2 begins its own Resolve All");
    assert_eq!(
        runner.state().stack.len(),
        2,
        "Full Control kept both Shocks"
    );

    let windows = drive_controlled_team_run(&mut runner, P2, &[P0, P1, P2], P3, PassPath::Seat);
    assert!(
        windows.windows(2).any(|pair| pair == [P0, P1]),
        "reach guard: the run stopped at P1 after the named pass for P0, windows {windows:?}"
    );
}
