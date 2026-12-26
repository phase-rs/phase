//! CR 805.5a + CR 805.5b + CR 723.5: a reaction-aware "Pass turn" request
//! (an explicit `FirstPass::UnlessResponse`) is judged per seat: on a shared
//! team turn each member answers on its own request, and a controlled seat
//! answers on its controller's explicit intent. The standing priority mode is
//! precedence (Auto-pass passes, Full Control keeps), never an admission gate.
//! Everything here goes through `apply` and the runner, with printed cards from
//! the integration fixture (Lightning Bolt: "Lightning Bolt deals 3 damage to
//! any target."; Mindslaver: "{4}, {T}, Sacrifice Mindslaver: You control
//! target player during that player's next turn.").

use super::support::shared_card_db;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::engine::apply;
use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::actions::{GameAction, ResolveAllConsentDecision, ResolveAllScope};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AutoPassRequest, FirstPass, PassTurnShortcut, PriorityPassingMode, TurnBoundary, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::InteractionSessionId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::{Phase, PhaseStop, PhaseStopScope};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

fn armed() -> GameAction {
    GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: FirstPass::UnlessResponse,
        },
    }
}

/// The plain request a client on Standard sends: no reaction-aware intent.
fn plain() -> GameAction {
    GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: FirstPass::Unconditional,
        },
    }
}

fn set_mode(runner: &mut GameRunner, seat: PlayerId, mode: PriorityPassingMode) {
    runner.state_mut().priority_passing_modes.insert(seat, mode);
}

fn record(runner: &GameRunner, seat: PlayerId) -> Option<&PassTurnShortcut> {
    runner.state().pass_turn_shortcuts.get(&seat)
}

fn waiting_player(runner: &GameRunner) -> PlayerId {
    match runner.state().waiting_for {
        WaitingFor::Priority { player } => player,
        ref other => panic!("expected a priority window, got {other:?}"),
    }
}

/// Two-Headed Giant: team (P0, P1) is active in precombat main with its
/// representative P0 holding the window (the scenario's own state); the
/// opposing seat P2 holds Lightning Bolt and a Mountain, and so does P1 when
/// `p1_bolt`. Libraries are filled so that turns can be played through.
fn two_headed_board(db: &CardDatabase, p1_bolt: bool) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P2, ManaColor::Red);
    let bolt = scenario.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    if p1_bolt {
        scenario.add_basic_land(P1, ManaColor::Red);
        scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
        scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db);
    }
    for seat in [P0, P1, P2, PlayerId(3)] {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }
    let runner = scenario.build();
    assert_eq!(
        waiting_player(&runner),
        P0,
        "the scenario parks P0's window"
    );
    (runner, bolt)
}

/// The engine's published reason for `viewer`: the stack entry its armed Pass
/// turn is held for, derived from the authoritative state.
fn published_response(runner: &mut GameRunner, viewer: PlayerId) -> Option<u64> {
    // A second view of the same runner finds the authority already bound.
    let _ = bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("pass-turn-teams".to_string()),
    );
    let state = runner.state();
    let filtered = filter_state_for_viewer(state, viewer);
    derive_viewer_interaction(state, &filtered, viewer).pass_turn_response_to
}

/// Whether the engine recommends `viewer` passes now.
pub(super) fn recommended(runner: &mut GameRunner, viewer: PlayerId) -> bool {
    let _ = bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("pass-turn-teams".to_string()),
    );
    let state = runner.state();
    let filtered = filter_state_for_viewer(state, viewer);
    derive_viewer_interaction(state, &filtered, viewer).auto_pass_recommended
}

/// The same answer with every Pass turn record gone: what the ordinary ladder
/// would say about this window.
fn recommended_without_records(runner: &GameRunner, viewer: PlayerId) -> bool {
    let mut state = runner.state().clone();
    state.pass_turn_shortcuts.clear();
    let actions = engine::ai_support::legal_actions(&state);
    engine::ai_support::auto_pass_recommended_for_viewer(&state, viewer, &actions)
}

/// The seats the engine publishes as cancellable by `viewer` (what the viewer's
/// `CancelAutoPass` would withdraw), read from the viewer's FILTERED envelope.
fn published_cancel_seats(runner: &mut GameRunner, viewer: PlayerId) -> Vec<u8> {
    let _ = bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("pass-turn-teams".to_string()),
    );
    let state = runner.state();
    let filtered = filter_state_for_viewer(state, viewer);
    derive_viewer_interaction(state, &filtered, viewer).pass_turn_cancel_seats
}

/// `seat` taps its first land for mana, submitted by `actor`.
fn tap_land_for_mana(runner: &mut GameRunner, actor: PlayerId, seat: PlayerId) {
    let selection =
        engine::game::mana_sources::activatable_mana_source_selections(runner.state(), seat)
            .into_iter()
            .next()
            .expect("the seat has a land to tap");
    apply(
        runner.state_mut(),
        actor,
        GameAction::TapLandForMana {
            selection,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("the land is tapped for mana");
}

/// CR 805.5a + CR 805.5b: a teammate's armed install, made while the
/// representative holds the window, consumes the stop it was installed at just
/// as the holder's own install does, so the runner does not hit that same stop
/// a second time and end the request in the step it was installed from.
#[test]
fn pass_turn_teammate_install_consumes_the_stop_it_is_installed_at() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt) = two_headed_board(db, false);
    set_mode(&mut runner, P1, PriorityPassingMode::SkipLowUseWindows);
    apply(
        runner.state_mut(),
        P1,
        GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase: Phase::PreCombatMain,
                scope: PhaseStopScope::AllTurns,
            }],
        },
    )
    .expect("P1 sets a stop on this step");
    assert!(
        runner.state().phase_stop_hit(P1),
        "reach guard: the stop is live for the installing teammate"
    );
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: the representative, not the installer, holds the window"
    );

    apply(runner.state_mut(), P1, armed()).expect("P1 installs the armed request");

    assert_eq!(
        record(&runner, P1).and_then(|rec| rec.consumed_step),
        Some(Phase::PreCombatMain),
        "the stop the install was made at is consumed"
    );
    assert!(
        runner.state().auto_pass.contains_key(&P1),
        "the runner did not end the request at the stop it was installed from"
    );
    assert!(
        runner.state().priority_passes.contains(&P1),
        "the runner passed P1's own window"
    );
    assert_eq!(waiting_player(&runner), P0, "P0's window is untouched");
}

/// Passes the holding seat's priority until `seat` holds the empty-stack
/// precombat main window of its own turn, in a turn after `after_turn` (every
/// pass is a real `PassPriority`).
fn advance_to_main_of(runner: &mut GameRunner, seat: PlayerId, after_turn: u32) {
    for _ in 0..400 {
        let state = runner.state();
        if state.turn_number > after_turn
            && state.active_player == seat
            && state.phase == Phase::PreCombatMain
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == seat)
        {
            return;
        }
        if let WaitingFor::ChooseDrawStepOrder { candidates, .. } =
            runner.state().waiting_for.clone()
        {
            // Submitted by whoever is authorized for the prompt (the controller
            // while a turn is controlled).
            runner
                .act(GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                })
                .expect("the draw step order is chosen");
            continue;
        }
        runner
            .pass_holding_team()
            .expect("the window advances toward the main phase");
    }
    panic!(
        "never reached {seat:?}'s main phase: phase {:?}, active {:?}, waiting {:?}",
        runner.state().phase,
        runner.state().active_player,
        runner.state().waiting_for
    );
}

/// P2 casts Lightning Bolt at `target` and the opposing team (P2, P3) hands the
/// window back to the active team.
fn p2_bolts_and_passes_back(runner: &mut GameRunner, bolt: ObjectId, target: PlayerId) {
    assert_eq!(
        waiting_player(runner),
        P2,
        "reach guard: P2 holds the window to cast"
    );
    drop(runner.cast(bolt).target_player(target).commit());
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: Bolt is on the stack"
    );
    runner
        .pass_holding_team()
        .expect("the opposing team passes back");
}

/// CR 805.5a + CR 805.5b: the representative on "Fewer stops" sends the
/// reaction-aware request and passes an opposing Bolt it cannot answer; its
/// Standard teammate sends the plain request, which stops the run at that Bolt.
#[test]
fn pass_turn_two_headed_giant_representative_on_fewer_stops_passes_teammate_stops() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = two_headed_board(db, false);
    set_mode(&mut runner, P0, PriorityPassingMode::SkipLowUseWindows);
    apply(runner.state_mut(), P0, armed()).expect("P0 installs");
    apply(runner.state_mut(), P1, plain()).expect("P1 installs");
    assert!(
        record(&runner, P0).is_some() && record(&runner, P1).is_none(),
        "reach guard: only the explicit request is reaction-aware"
    );

    let life_before = runner.life(P0);
    p2_bolts_and_passes_back(&mut runner, bolt, P0);

    assert_eq!(
        runner.stack_names(),
        ["Lightning Bolt"],
        "the Standard member stops the run"
    );
    assert!(
        runner.state().priority_passes.contains(&P0),
        "P0 (Fewer stops, nothing to respond with) passed the Bolt"
    );
    assert!(
        !runner.state().priority_passes.contains(&P1),
        "P1 (Standard) did not"
    );
    assert_eq!(runner.life(P0), life_before);
}

/// The same board with the members' modes exchanged: the Standard
/// representative sends the plain request and, holding the window first, stops
/// the run before the teammate on "Fewer stops" is reached. The teammate's
/// explicit request and record survive that stop, and once the representative
/// passes the teammate passes the Bolt on its own reaction-aware mode.
#[test]
fn pass_turn_two_headed_giant_standard_representative_stops_first() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = two_headed_board(db, false);
    set_mode(&mut runner, P1, PriorityPassingMode::SkipLowUseWindows);
    apply(runner.state_mut(), P0, plain()).expect("P0 installs");
    apply(runner.state_mut(), P1, armed()).expect("P1 installs");
    assert!(
        record(&runner, P1).is_some() && record(&runner, P0).is_none(),
        "reach guard: only the explicit request is reaction-aware"
    );

    let life_before = runner.life(P0);
    p2_bolts_and_passes_back(&mut runner, bolt, P0);

    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(!runner.state().priority_passes.contains(&P0));
    assert!(!runner.state().priority_passes.contains(&P1));
    assert_eq!(runner.life(P0), life_before);
    assert!(
        record(&runner, P1).is_some() && runner.state().auto_pass.contains_key(&P1),
        "the teammate's armed request survived the representative's stop"
    );

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes by hand");
    assert!(
        runner.state().stack.is_empty(),
        "the teammate passed the Bolt on its own mode"
    );
    assert_eq!(runner.life(P0), life_before - 3);
}

/// The teammate on "Fewer stops" passes the Bolt on its own mode while the
/// representative (Standard, no request) keeps the window; once the
/// representative passes, the Bolt resolves.
#[test]
fn pass_turn_two_headed_giant_teammate_on_fewer_stops_passes_on_its_own_mode() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = two_headed_board(db, false);
    set_mode(&mut runner, P1, PriorityPassingMode::SkipLowUseWindows);
    apply(runner.state_mut(), P1, armed()).expect("P1 installs");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes the empty window");
    assert!(
        record(&runner, P1).is_some() && record(&runner, P0).is_none(),
        "reach guard: only the teammate is armed"
    );

    let life_before = runner.life(P0);
    p2_bolts_and_passes_back(&mut runner, bolt, P0);

    assert!(
        runner.state().priority_passes.contains(&P1),
        "P1 passed the Bolt it cannot answer, on its own mode"
    );
    assert!(
        !runner.state().priority_passes.contains(&P0),
        "P0 holds the window"
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);

    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(runner.state().stack.is_empty(), "the Bolt resolved");
    assert_eq!(runner.life(P0), life_before - 3);
}

/// Three seats with the printed Mindslaver ("{4}, {T}, Sacrifice Mindslaver:
/// You control target player during that player's next turn."): P0 holds
/// Mindslaver and four mana, P2 holds Lightning Bolt and a Mountain, and P1
/// also holds Lightning Bolt and a Mountain when `owner_bolt`. Libraries are
/// filled so that turns can be played through.
fn mindslaver_board(db: &CardDatabase, owner_bolt: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.add_basic_land(P2, ManaColor::Red);
    let bolt = scenario.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    if owner_bolt {
        scenario.add_basic_land(P1, ManaColor::Red);
        scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    }
    for seat in [P0, P1, P2] {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }
    (scenario.build(), mindslaver, bolt)
}

/// P0 activates Mindslaver on P1 and the turns are played through (real
/// passes) to P1's main phase, which P0 controls.
fn start_controlled_turn(runner: &mut GameRunner, mindslaver: ObjectId) {
    let turn = runner.state().turn_number;
    runner
        .activate(mindslaver, 0)
        .target_player(P1)
        .pay_with(&[mindslaver])
        .resolve();
    assert_eq!(
        runner.state().scheduled_turn_controls.len(),
        1,
        "reach guard: the printed Mindslaver scheduled control of P1's turn"
    );
    advance_to_main_of(runner, P1, turn);
    assert_eq!(
        runner.state().turn_decision_controller,
        Some(P0),
        "reach guard: P0 controls P1's turn (CR 723.1)"
    );
}

/// The controller P0 (on `controller_mode`) installs the armed request for the
/// controlled seat P1 (owner mode `owner_mode`); P2 casts Lightning Bolt at P1
/// and passes; the controller passes its own window. Returns the runner at the
/// controlled seat's window over the Bolt (or after it resolved).
pub(super) fn mindslaver_run(
    db: &CardDatabase,
    controller_mode: PriorityPassingMode,
    owner_mode: PriorityPassingMode,
    owner_bolt: bool,
) -> (GameRunner, ObjectId) {
    let (mut runner, mindslaver, bolt) = mindslaver_board(db, owner_bolt);
    start_controlled_turn(&mut runner, mindslaver);
    set_mode(&mut runner, P0, controller_mode);
    set_mode(&mut runner, P1, owner_mode);

    // The controller submits the armed request for the controlled seat; the
    // controlled seat's empty-stack window is passed.
    runner.act(armed()).expect("P0 installs the request for P1");
    assert_eq!(
        waiting_player(&runner),
        P2,
        "reach guard: P2's window follows"
    );
    drop(runner.cast(bolt).target_player(P1).commit());
    runner.act(GameAction::PassPriority).expect("P2 passes");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: the controller's own window comes before the controlled seat's"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes its own window");
    (runner, bolt)
}

/// CR 723.5: the controller installs the explicit request for the controlled
/// seat, whose owner is on Standard: the controlled seat passes a Bolt it
/// cannot answer. The controlled seat's own mode is never read.
#[test]
fn pass_turn_mindslaver_controller_on_fewer_stops_decides() {
    let Some(db) = shared_card_db() else { return };
    let (runner, _bolt) = mindslaver_run(
        db,
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
        false,
    );
    let rec = record(&runner, P1).expect("the controller's mode armed the record");
    assert_eq!(rec.installer, P0);
    assert!(
        runner.state().stack.is_empty(),
        "the Bolt was passed and resolved"
    );
    assert_eq!(runner.life(P1), 17);
}

/// The reverse: the controller is on Standard and the owner on "Fewer stops".
/// The owner's mode is never read; the controller's explicit
/// `UnlessResponse` intent still decides the controlled seat, so the Bolt is
/// passed and resolves.
#[test]
fn pass_turn_mindslaver_explicit_request_decides_under_a_standard_controller() {
    let Some(db) = shared_card_db() else { return };
    let (runner, _bolt) = mindslaver_run(
        db,
        PriorityPassingMode::Standard,
        PriorityPassingMode::SkipLowUseWindows,
        false,
    );
    let record = record(&runner, P1).expect("the explicit request armed the controlled seat");
    assert_eq!(record.installer, P0);
    assert!(
        runner.state().stack.is_empty(),
        "the Bolt was passed and resolved"
    );
    assert_eq!(runner.life(P1), 17);
}

/// CR 723.5: the controlled seat HOLDS a castable Lightning Bolt and the
/// controller is on "Fewer stops": the run stops at the controlled seat's
/// window for the response, the controller's request and record survive, and
/// the held Bolt is published to the controller (who submits for the seat),
/// not to the controlled player.
#[test]
fn pass_turn_mindslaver_controlled_seat_that_can_respond_holds_and_publishes() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = mindslaver_run(
        db,
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
        true,
    );
    assert_eq!(
        record(&runner, P1).map(|rec| rec.installer),
        Some(P0),
        "reach guard: the controller armed the controlled seat"
    );

    assert_eq!(
        waiting_player(&runner),
        P1,
        "the run stopped at P1's window"
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(runner.state().auto_pass.contains_key(&P1));
    assert_eq!(runner.life(P1), 20);
    assert_eq!(published_response(&mut runner, P0), Some(bolt.0));
    assert_eq!(published_response(&mut runner, P1), None);
}

/// The reverse direction with the same hold: the controller is on Standard and
/// the owner on "Fewer stops". The explicit request still arms the controlled
/// seat, holds the Bolt the seat can answer, and publishes that reason to the
/// controller only.
#[test]
fn pass_turn_mindslaver_standard_controller_still_holds_and_publishes() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = mindslaver_run(
        db,
        PriorityPassingMode::Standard,
        PriorityPassingMode::SkipLowUseWindows,
        true,
    );
    assert_eq!(
        record(&runner, P1).map(|rec| rec.installer),
        Some(P0),
        "reach guard: the controller's explicit request armed the controlled seat"
    );
    assert_eq!(waiting_player(&runner), P1);
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(published_response(&mut runner, P0), Some(bolt.0));
    assert_eq!(published_response(&mut runner, P1), None);
}

/// The controller P0, on "Fewer stops", arms the controlled seat P1 (owner on
/// `owner_mode`, holding a castable Lightning Bolt), then selects `switched_to`
/// while P2 holds priority. P2 casts Lightning Bolt at P1 and passes. Returns
/// the runner after that pass and P2's Bolt.
fn controller_switches_after_arming(
    db: &CardDatabase,
    owner_mode: PriorityPassingMode,
    switched_to: PriorityPassingMode,
) -> (GameRunner, ObjectId) {
    let (mut runner, mindslaver, bolt) = mindslaver_board(db, true);
    start_controlled_turn(&mut runner, mindslaver);
    set_mode(&mut runner, P0, PriorityPassingMode::SkipLowUseWindows);
    set_mode(&mut runner, P1, owner_mode);
    runner.act(armed()).expect("P0 installs the request for P1");
    assert_eq!(
        waiting_player(&runner),
        P2,
        "reach guard: P2's window follows"
    );
    assert_eq!(
        record(&runner, P1).map(|rec| rec.installer),
        Some(P0),
        "reach guard: the controller armed the controlled seat"
    );
    engine::game::engine::select_priority_passing_mode(runner.state_mut(), P0, switched_to)
        .expect("the controller selects a mode while P2 holds priority");
    assert!(
        record(&runner, P1).is_some(),
        "{switched_to:?}: the preference write does not downgrade the record"
    );
    drop(runner.cast(bolt).target_player(P1).commit());
    runner.act(GameAction::PassPriority).expect("P2 passes");
    (runner, bolt)
}

/// CR 723.5 + CR 117.3d: the controller's Standard write after arming keeps the
/// controlled seat's request reaction-aware, so the Bolt the seat can answer is
/// still held and published to the controller.
#[test]
fn pass_turn_controller_standard_write_keeps_the_controlled_request_reaction_aware() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = controller_switches_after_arming(
        db,
        PriorityPassingMode::Standard,
        PriorityPassingMode::Standard,
    );
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: the controller's own window comes first"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes its own window");

    assert_eq!(waiting_player(&runner), P1, "the request holds P1's window");
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(runner.life(P1), 20);
    assert!(runner.state().auto_pass.contains_key(&P1));
    assert_eq!(published_response(&mut runner, P0), Some(bolt.0));
}

/// CR 723.5 + CR 117.3d: the controller's standing Auto-pass, selected after
/// arming, is the controlled seat's standing pass: it outranks the response
/// hold, so the Bolt resolves although P1 could answer it. The owner's own
/// Auto-pass is never read: with the controller still on "Fewer stops" (an
/// unchanged re-send) the same Bolt is held.
#[test]
fn pass_turn_controller_auto_pass_write_overrides_the_controlled_hold() {
    let Some(db) = shared_card_db() else { return };
    let (runner, _bolt) = controller_switches_after_arming(
        db,
        PriorityPassingMode::Standard,
        PriorityPassingMode::AutoPass,
    );
    assert_eq!(
        runner.life(P1),
        17,
        "the controller's standing pass passed both windows and the Bolt resolved"
    );

    let (mut owner_auto, bolt) = controller_switches_after_arming(
        db,
        PriorityPassingMode::AutoPass,
        PriorityPassingMode::SkipLowUseWindows,
    );
    assert_eq!(
        waiting_player(&owner_auto),
        P0,
        "reach guard: the controller's own window comes first"
    );
    owner_auto
        .act(GameAction::PassPriority)
        .expect("P0 passes its own window");
    assert_eq!(
        waiting_player(&owner_auto),
        P1,
        "the owner's Auto-pass does not pass the controlled window"
    );
    assert_eq!(owner_auto.life(P1), 20);
    assert_eq!(published_response(&mut owner_auto, P0), Some(bolt.0));
}

/// CR 723.5 + CR 117.1: the controller's Full Control, selected after arming,
/// takes the controlled seat's next window; that drive finishes and scrubs the
/// request, and selecting "Fewer stops" again does not resurrect it.
#[test]
fn pass_turn_controller_full_control_write_scrubs_the_controlled_request() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt) = controller_switches_after_arming(
        db,
        PriorityPassingMode::Standard,
        PriorityPassingMode::FullControl,
    );
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: Full Control keeps the controller's own window"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes its own window");

    assert_eq!(
        waiting_player(&runner),
        P1,
        "Full Control keeps P1's window"
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(runner.life(P1), 20);
    assert!(
        !runner.state().auto_pass.contains_key(&P1),
        "the drive finished the request"
    );
    assert!(record(&runner, P1).is_none(), "and scrubbed its record");

    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::SkipLowUseWindows,
            boundary: None,
        },
    )
    .expect("P0 returns to Fewer stops");
    assert!(
        !runner.state().auto_pass.contains_key(&P1) && record(&runner, P1).is_none(),
        "switching back does not resurrect the request"
    );
}

/// CR 723.5: under real control the controlled seat's own cancel leaves the
/// controller's request, and the controller's cancel withdraws it.
#[test]
fn pass_turn_mindslaver_cancel_follows_the_installer() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt) = mindslaver_run(
        db,
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
        true,
    );
    assert!(
        record(&runner, P1).is_some() && runner.state().auto_pass.contains_key(&P1),
        "reach guard: the controller's request is live and held"
    );

    apply(runner.state_mut(), P1, GameAction::CancelAutoPass).expect("P1 cancels");
    assert!(
        record(&runner, P1).is_some() && runner.state().auto_pass.contains_key(&P1),
        "the controlled seat's own cancel leaves the controller's request"
    );

    apply(runner.state_mut(), P0, GameAction::CancelAutoPass).expect("P0 cancels");
    assert!(!runner.state().auto_pass.contains_key(&P1));
    // The window was held, so stopping leaves it with the controller.
    assert!(
        record(&runner, P1).is_some_and(|record| record.released_window.is_some()),
        "the held window is kept for the controlled seat"
    );
    assert_eq!(published_response(&mut runner, P0), None);

    // With nothing left to respond with, only the kept window holds the pass:
    // the controller answers for the controlled seat (CR 723.5).
    runner.state_mut().players[1].hand.clear();
    assert!(
        recommended_without_records(&runner, P0),
        "reach guard: the ordinary ladder would pass this window"
    );
    assert!(!recommended(&mut runner, P0), "the controller keeps it");
    apply(runner.state_mut(), P1, GameAction::CancelAutoPass).expect("P1 cancels again");
    assert!(
        !recommended(&mut runner, P0),
        "the controlled seat's own cancel changes nothing"
    );
}

/// CR 805.5a + CR 805.5b: the member who does not hold the team's window stops
/// its held Pass turn and keeps that window, so the runner does not pass it when
/// the representative passes.
#[test]
fn pass_turn_two_headed_giant_teammate_stop_keeps_its_window() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = two_headed_board(db, true);
    set_mode(&mut runner, P1, PriorityPassingMode::SkipLowUseWindows);
    apply(runner.state_mut(), P1, armed()).expect("P1 installs");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes the empty window");
    p2_bolts_and_passes_back(&mut runner, bolt, P0);
    assert_eq!(waiting_player(&runner), P0, "reach guard: P0 holds");
    assert_eq!(
        published_response(&mut runner, P1),
        Some(bolt.0),
        "reach guard: P1 is held for the Bolt it can answer"
    );

    apply(runner.state_mut(), P1, GameAction::CancelAutoPass).expect("P1 stops");
    runner.state_mut().players[1].hand.clear();
    assert!(
        recommended_without_records(&runner, P1),
        "reach guard: the ordinary ladder would pass P1"
    );
    assert!(!recommended(&mut runner, P1));
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert_eq!(
        runner.stack_names(),
        ["Lightning Bolt"],
        "P1 was not passed on"
    );
    assert_eq!(waiting_player(&runner), P1);
}

/// CR 605.3a + CR 605.3b: the controller preparing mana from the controlled
/// seat's land is a mana ability, which keeps the delegated request and record.
#[test]
fn pass_turn_mindslaver_mana_ability_keeps_the_delegated_request() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt) = mindslaver_run(
        db,
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
        true,
    );
    assert!(record(&runner, P1).is_some(), "reach guard: armed and held");

    tap_land_for_mana(&mut runner, P0, P1);

    assert!(
        record(&runner, P1).is_some() && runner.state().auto_pass.contains_key(&P1),
        "the mana ability kept the delegated request"
    );
    assert_eq!(waiting_player(&runner), P1);
}

/// CR 104.3a + CR 800.4a: control ends mid-turn because the controller concedes
/// and leaves the game, ending its effects that give it control of players
/// (CR 723.5 governs the authority it exercised while control lasted)
/// (a real route: `do_eliminate` releases control). The REACTION-AWARE request
/// the controller installed for P1 is not inherited by P1, even though P1 is
/// itself on "Fewer stops": it ends at P1's next window instead of passing the
/// Bolt for it.
#[test]
fn pass_turn_reaction_aware_request_of_a_conceding_controller_is_not_inherited() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, mindslaver, bolt) = mindslaver_board(db, false);
    start_controlled_turn(&mut runner, mindslaver);
    for seat in [P0, P1] {
        set_mode(&mut runner, seat, PriorityPassingMode::SkipLowUseWindows);
    }
    runner.act(armed()).expect("P0 installs the request for P1");
    assert_eq!(
        record(&runner, P1).map(|rec| rec.installer),
        Some(P0),
        "reach guard: the controller installed it"
    );

    apply(
        runner.state_mut(),
        P0,
        GameAction::Concede { player_id: P0 },
    )
    .expect("P0 concedes");
    assert_eq!(
        runner.state().turn_decision_controller,
        None,
        "reach guard: control ended mid-turn"
    );
    assert!(
        record(&runner, P1).is_some() && runner.state().auto_pass.contains_key(&P1),
        "reach guard: P1 still carries the controller's request"
    );

    drop(runner.cast(bolt).target_player(P1).commit());
    runner.act(GameAction::PassPriority).expect("P2 passes");

    assert_eq!(
        waiting_player(&runner),
        P1,
        "the request did not pass the Bolt for P1"
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(
        !runner.state().auto_pass.contains_key(&P1),
        "the departed controller's request ended at P1's window"
    );
    assert_eq!(runner.life(P1), 20);
}

/// The controller P0 (on "Fewer stops") arms the controlled seat P1 (owner mode
/// `owner_mode`) and concedes: control ends mid-turn (CR 104.3a + CR 800.4a), and P1 still
/// carries the request P0 installed. Returns the runner and P2's Lightning Bolt.
fn conceded_controller_run(
    db: &CardDatabase,
    owner_mode: PriorityPassingMode,
) -> (GameRunner, ObjectId) {
    let (mut runner, mindslaver, bolt) = mindslaver_board(db, false);
    start_controlled_turn(&mut runner, mindslaver);
    set_mode(&mut runner, P0, PriorityPassingMode::SkipLowUseWindows);
    set_mode(&mut runner, P1, owner_mode);
    runner.act(armed()).expect("P0 installs the request for P1");
    assert_eq!(
        record(&runner, P1).map(|rec| rec.installer),
        Some(P0),
        "reach guard: the controller installed it"
    );
    apply(
        runner.state_mut(),
        P0,
        GameAction::Concede { player_id: P0 },
    )
    .expect("P0 concedes");
    assert_eq!(
        runner.state().turn_decision_controller,
        None,
        "reach guard: control ended mid-turn"
    );
    assert!(
        record(&runner, P1).is_some() && runner.state().auto_pass.contains_key(&P1),
        "reach guard: P1 still carries the controller's request"
    );
    (runner, bolt)
}

/// CR 723.1 + CR 723.5: the departed controller's REACTION-AWARE request is not
/// inherited by an owner who is NOT on "Fewer stops" either: the end of control
/// ends it whatever the owner's mode, at the owner's next window. (Scope: a
/// request that carries a reaction-aware record; a plain request is the known
/// gap pinned by `pass_turn_known_gap_plain_request_of_a_conceding_controller_...`.)
#[test]
fn pass_turn_reaction_aware_request_of_a_conceding_controller_is_not_inherited_by_a_standard_owner()
{
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = conceded_controller_run(db, PriorityPassingMode::Standard);
    drop(runner.cast(bolt).target_player(P1).commit());
    runner.act(GameAction::PassPriority).expect("P2 passes");
    assert_eq!(waiting_player(&runner), P1, "P1 answers for itself");
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(
        !runner.state().auto_pass.contains_key(&P1)
            && !runner.state().pass_turn_shortcuts.contains_key(&P1),
        "the departed controller's request ended at P1's window"
    );
}

/// CR 723.5: until that window, the owner is the only one who can cancel the
/// reaction-aware request it carries (the published list says so, and the
/// cancel works), whatever its own mode: "installed by someone else" stops being
/// a reason to ignore its cancel the moment the installer's control is gone.
#[test]
fn pass_turn_owner_cancels_the_reaction_aware_request_a_departed_controller_left() {
    let Some(db) = shared_card_db() else { return };
    for owner_mode in [
        PriorityPassingMode::Standard,
        PriorityPassingMode::SkipLowUseWindows,
    ] {
        let (mut runner, _bolt) = conceded_controller_run(db, owner_mode);
        assert_eq!(
            published_cancel_seats(&mut runner, P1),
            vec![1],
            "{owner_mode:?}: the owner can cancel what it now answers for"
        );
        apply(runner.state_mut(), P1, GameAction::CancelAutoPass).expect("P1 cancels");
        assert!(
            !runner.state().auto_pass.contains_key(&P1)
                && !runner.state().pass_turn_shortcuts.contains_key(&P1),
            "{owner_mode:?}: the owner's cancel withdrew the request"
        );
    }
}

/// KNOWN GAP, pinned (same behaviour as main; deliberately not widened): a
/// controller on Standard installs a PLAIN request for the controlled seat. A
/// plain request writes no reaction-aware record, so nothing records who
/// installed it. When the controller concedes, the request stays on the seat
/// the owner now answers for, and the owner (not the departed controller) is
/// the one who can cancel it. This test fails if that changes, so the change
/// is made on purpose.
#[test]
fn pass_turn_known_gap_plain_request_of_a_conceding_controller_is_inherited_by_the_owner() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, mindslaver, bolt) = mindslaver_board(db, false);
    start_controlled_turn(&mut runner, mindslaver);
    for seat in [P0, P1] {
        set_mode(&mut runner, seat, PriorityPassingMode::Standard);
    }
    let plain = GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: FirstPass::Unconditional,
        },
    };
    runner
        .act(plain)
        .expect("P0 installs a plain request for P1");
    assert!(
        runner.state().auto_pass.contains_key(&P1) && record(&runner, P1).is_none(),
        "reach guard: stored under the controlled seat, with no record of its installer"
    );
    assert_eq!(
        waiting_player(&runner),
        P2,
        "reach guard: P2's window follows"
    );
    drop(runner.cast(bolt).target_player(P1).commit());
    runner.act(GameAction::PassPriority).expect("P2 passes");
    assert_eq!(
        waiting_player(&runner),
        P0,
        "reach guard: the controller's own window"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes its own window");
    assert_eq!(
        waiting_player(&runner),
        P1,
        "reach guard: the plain request stops at the opposing Bolt"
    );

    apply(
        runner.state_mut(),
        P0,
        GameAction::Concede { player_id: P0 },
    )
    .expect("P0 concedes");
    assert_eq!(runner.state().turn_decision_controller, None);
    assert!(
        runner.state().auto_pass.contains_key(&P1),
        "the departed controller's plain request stays on the seat"
    );
    assert_eq!(
        published_cancel_seats(&mut runner, P1),
        vec![1],
        "and the owner can cancel it as its own"
    );
}

/// The controller P0 (on "Fewer stops") has armed the controlled seat P1, which
/// holds a Bolt it can answer with, and a fresh Resolve All consent is pending
/// (the rollback baseline holds P1's request).
fn delegated_consent_run(db: &CardDatabase) -> (GameRunner, WaitingFor) {
    let (mut runner, _bolt) = mindslaver_run(
        db,
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
        true,
    );
    assert_eq!(
        record(&runner, P1).map(|rec| rec.installer),
        Some(P0),
        "reach guard: armed by the controller and held"
    );
    assert_eq!(published_cancel_seats(&mut runner, P0), vec![1]);
    assert_eq!(published_cancel_seats(&mut runner, P1), Vec::<u8>::new());
    runner
        .act(GameAction::BeginResolveAll {
            max_resolutions: 5,
            scope: ResolveAllScope::Shared,
        })
        .expect("the controller asks the table to resolve the stack");
    let waiting = runner.state().waiting_for.clone();
    assert!(
        matches!(waiting, WaitingFor::ResolveAllConsent { .. }),
        "reach guard: a consent prompt is open, got {waiting:?}"
    );
    assert!(
        runner
            .state()
            .resolve_all_consent_run
            .as_ref()
            .and_then(|run| run.auto_pass_baseline.as_ref())
            .is_some_and(|baseline| baseline.contains_key(&P1)),
        "reach guard: the pending consent's rollback baseline holds P1's request"
    );
    (runner, waiting)
}

fn decline_consent(runner: &mut GameRunner, waiting: &WaitingFor) {
    let WaitingFor::ResolveAllConsent { epoch, .. } = waiting else {
        panic!("a consent prompt");
    };
    runner
        .act(GameAction::RespondResolveAllConsent {
            epoch: *epoch,
            decision: ResolveAllConsentDecision::Decline,
        })
        .expect("the consent is declined");
}

/// CR 723.5: during a pending Resolve All consent the controlled seat's own
/// cancel leaves the controller's request, in the live map AND in the rollback
/// baseline, so declining the consent restores it.
#[test]
fn pass_turn_controlled_seat_cancel_during_consent_leaves_the_controllers_request() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, waiting) = delegated_consent_run(db);
    apply(runner.state_mut(), P1, GameAction::CancelAutoPass).expect("P1 cancels");
    assert!(
        runner.state().auto_pass.contains_key(&P1) && record(&runner, P1).is_some(),
        "the controlled seat's cancel left the controller's request"
    );
    assert!(
        runner
            .state()
            .resolve_all_consent_run
            .as_ref()
            .and_then(|run| run.auto_pass_baseline.as_ref())
            .is_some_and(|baseline| baseline.contains_key(&P1)),
        "and the rollback baseline still holds it"
    );
    decline_consent(&mut runner, &waiting);
    assert!(
        runner.state().auto_pass.contains_key(&P1)
            && record(&runner, P1).map(|rec| rec.installer) == Some(P0),
        "the decline restored the controller's request"
    );
}

/// CR 723.5: the controller's cancel during a pending consent withdraws the
/// request it installed, from the live map and the baseline: the decline does
/// not bring it back.
#[test]
fn pass_turn_controller_cancel_during_consent_withdraws_the_delegated_request() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, waiting) = delegated_consent_run(db);
    apply(runner.state_mut(), P0, GameAction::CancelAutoPass).expect("P0 cancels");
    assert!(
        !runner.state().auto_pass.contains_key(&P1) && record(&runner, P1).is_none(),
        "the controller's cancel withdrew the request it installed"
    );
    assert!(
        runner
            .state()
            .resolve_all_consent_run
            .as_ref()
            .and_then(|run| run.auto_pass_baseline.as_ref())
            .is_some_and(|baseline| !baseline.contains_key(&P1)),
        "and the rollback baseline no longer holds it"
    );
    decline_consent(&mut runner, &waiting);
    assert!(
        !runner.state().auto_pass.contains_key(&P1) && record(&runner, P1).is_none(),
        "the decline did not resurrect the withdrawn request"
    );
}

/// CR 805.5a + CR 805.5b: the teammate on "Fewer stops" HOLDS a castable
/// Lightning Bolt while the representative is on Standard with no request: the
/// run stops at the teammate for the response, its request and record survive,
/// and the held Bolt is published to the teammate and to nobody else.
#[test]
fn pass_turn_two_headed_giant_teammate_that_can_respond_holds_and_publishes() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = two_headed_board(db, true);
    set_mode(&mut runner, P1, PriorityPassingMode::SkipLowUseWindows);
    apply(runner.state_mut(), P1, armed()).expect("P1 installs");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes the empty window");
    assert!(
        record(&runner, P1).is_some() && record(&runner, P0).is_none(),
        "reach guard: only the teammate is armed"
    );

    let life_before = runner.life(P0);
    p2_bolts_and_passes_back(&mut runner, bolt, P0);

    assert!(
        !runner.state().priority_passes.contains(&P1),
        "P1 can respond, so the run stopped at P1"
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert!(record(&runner, P1).is_some() && runner.state().auto_pass.contains_key(&P1));
    assert_eq!(runner.life(P0), life_before);
    assert_eq!(published_response(&mut runner, P1), Some(bolt.0));
    assert_eq!(published_response(&mut runner, P0), None);
}

/// The teammate P1 (holding a castable Lightning Bolt) arms Pass turn and the
/// representative passes the empty window; `seat` then selects `mode` while the
/// opposing team holds priority, and P2 bolts P0 and hands the window back.
/// Returns the runner, P2's Bolt and P0's life before it.
fn teammate_armed_then_mode_write(
    db: &CardDatabase,
    seat: PlayerId,
    mode: PriorityPassingMode,
) -> (GameRunner, ObjectId, i32) {
    let (mut runner, bolt) = two_headed_board(db, true);
    set_mode(&mut runner, P1, PriorityPassingMode::SkipLowUseWindows);
    apply(runner.state_mut(), P1, armed()).expect("P1 installs");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes the empty window");
    assert!(
        record(&runner, P1).is_some() && record(&runner, P0).is_none(),
        "reach guard: only the teammate is armed"
    );
    engine::game::engine::select_priority_passing_mode(runner.state_mut(), seat, mode)
        .expect("the seat selects a mode while the opposing team holds priority");
    assert!(
        record(&runner, P1).is_some(),
        "{seat:?} -> {mode:?}: the preference write does not downgrade the record"
    );
    let life_before = runner.life(P0);
    p2_bolts_and_passes_back(&mut runner, bolt, P0);
    (runner, bolt, life_before)
}

/// CR 805.5a + CR 805.5b + CR 117.3d: each member's request answers to that
/// member's own standing mode, written after arming. Standard keeps the
/// teammate's request reaction-aware (the Bolt is held for it); standing
/// Auto-pass passes the teammate's window over the hold, while the
/// representative, without a request, keeps the team's window.
#[test]
fn pass_turn_two_headed_giant_teammate_mode_write_after_arming() {
    let Some(db) = shared_card_db() else { return };

    let (mut standard, bolt, life_before) =
        teammate_armed_then_mode_write(db, P1, PriorityPassingMode::Standard);
    assert!(
        !standard.state().priority_passes.contains(&P1),
        "Standard: the latched request still stops at P1 for the response"
    );
    assert_eq!(standard.stack_names(), ["Lightning Bolt"]);
    assert_eq!(standard.life(P0), life_before);
    assert_eq!(published_response(&mut standard, P1), Some(bolt.0));

    let (mut auto, _bolt, life_before) =
        teammate_armed_then_mode_write(db, P1, PriorityPassingMode::AutoPass);
    assert!(
        auto.state().priority_passes.contains(&P1),
        "Auto-pass: P1's standing pass overrides its response hold"
    );
    assert!(
        !auto.state().priority_passes.contains(&P0),
        "the representative, with no request, keeps the window"
    );
    assert_eq!(auto.stack_names(), ["Lightning Bolt"]);
    assert_eq!(auto.life(P0), life_before);
    assert!(
        record(&auto, P1).is_some(),
        "the record is kept, not downgraded"
    );
    assert_eq!(published_response(&mut auto, P1), None);
}

/// CR 805.5b + CR 117.1: the teammate's Full Control, selected after arming,
/// takes its next window; that drive finishes and scrubs the teammate's request,
/// and selecting "Fewer stops" again does not resurrect it.
#[test]
fn pass_turn_two_headed_giant_teammate_full_control_write_scrubs_its_request() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt, life_before) =
        teammate_armed_then_mode_write(db, P1, PriorityPassingMode::FullControl);

    assert!(
        !runner.state().priority_passes.contains(&P1),
        "Full Control: nothing passed P1's window"
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(runner.life(P0), life_before);
    assert!(
        !runner.state().auto_pass.contains_key(&P1) && record(&runner, P1).is_none(),
        "the drive finished and scrubbed the teammate's request"
    );

    apply(
        runner.state_mut(),
        P1,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::SkipLowUseWindows,
            boundary: None,
        },
    )
    .expect("P1 returns to Fewer stops");
    assert!(
        !runner.state().auto_pass.contains_key(&P1) && record(&runner, P1).is_none(),
        "switching back does not resurrect the request"
    );
}

/// CR 805.5a + CR 805.5b: a representative's standing Auto-pass, selected after
/// its teammate armed, is that representative's own: it passes the
/// representative's window, and the teammate's latched request still holds the
/// Bolt it can answer.
#[test]
fn pass_turn_two_headed_giant_representative_auto_pass_leaves_the_teammate_request() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt, life_before) =
        teammate_armed_then_mode_write(db, P0, PriorityPassingMode::AutoPass);

    assert!(
        runner.state().priority_passes.contains(&P0),
        "the representative's standing pass took its own window"
    );
    assert!(
        !runner.state().priority_passes.contains(&P1),
        "the teammate's request still holds its window"
    );
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
    assert_eq!(runner.life(P0), life_before);
    assert!(record(&runner, P1).is_some() && runner.state().auto_pass.contains_key(&P1));
    assert_eq!(published_response(&mut runner, P1), Some(bolt.0));
}

/// A teammate preparing mana for its response keeps its armed request and
/// record (the mana arm is keyed by the seat that acts, CR 805.5b). The
/// teammate taps Llanowar Elves ("{T}: Add {G}.") through `ActivateAbility`,
/// the only mana route the engine accepts from a non-holder teammate (a bare
/// `TapLandForMana` from it is refused with `WrongPlayer`).
#[test]
fn pass_turn_two_headed_giant_teammate_mana_ability_keeps_the_request() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bolt) = two_headed_board(db, true);
    set_mode(&mut runner, P1, PriorityPassingMode::SkipLowUseWindows);
    apply(runner.state_mut(), P1, armed()).expect("P1 installs");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes the empty window");
    p2_bolts_and_passes_back(&mut runner, bolt, P0);
    assert!(
        record(&runner, P1).is_some() && !runner.state().priority_passes.contains(&P1),
        "reach guard: P1 holds for its response"
    );

    let elves = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Llanowar Elves")
        .map(|object| object.id)
        .expect("P1 controls Llanowar Elves");
    apply(
        runner.state_mut(),
        P1,
        GameAction::ActivateAbility {
            source_id: elves,
            ability_index: 0,
            payment_mode: Default::default(),
        },
    )
    .expect("the teammate activates Elves' mana ability");

    assert!(
        record(&runner, P1).is_some() && runner.state().auto_pass.contains_key(&P1),
        "the teammate's mana ability kept its request"
    );
}

/// Four seats (free-for-all), one on "Fewer stops": P0 (Fewer stops) sends the
/// reaction-aware request and passes a Bolt it cannot answer; P1 and P2 send
/// the plain request their Standard clients send, so the run stops at P1
/// without reaching P2.
#[test]
fn pass_turn_four_seat_free_for_all_only_the_fewer_stops_seat_passes_through() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(PlayerId(3), ManaColor::Red);
    let bolt = scenario.add_real_card(PlayerId(3), "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    set_mode(&mut runner, P0, PriorityPassingMode::SkipLowUseWindows);
    apply(runner.state_mut(), P0, armed()).expect("P0 installs");
    for seat in [P1, P2] {
        apply(runner.state_mut(), seat, plain()).expect("the seat installs");
    }
    assert!(
        record(&runner, P0).is_some()
            && record(&runner, P1).is_none()
            && record(&runner, P2).is_none(),
        "reach guard: only P0 sent the reaction-aware request"
    );
    assert_eq!(
        waiting_player(&runner),
        PlayerId(3),
        "reach guard: P3 casts"
    );
    drop(runner.cast(bolt).target_player(P0).commit());
    runner.act(GameAction::PassPriority).expect("P3 passes");

    assert!(
        runner.state().priority_passes.contains(&P0),
        "P0 passed the Bolt it cannot answer"
    );
    assert_eq!(waiting_player(&runner), P1, "P1 (Standard) stops the run");
    assert!(!runner.state().priority_passes.contains(&P1));
    assert_eq!(runner.stack_names(), ["Lightning Bolt"]);
}

/// Budget (plan B18): a viewer answering for two seats, the first holding for a
/// response and the second armed by nobody, evaluates `pass_authorization`
/// once. Here P2 (on "Fewer stops") controls the whole team (P0, P1) with the
/// printed Mindslaver; only P0 is armed (P2's install is for the window
/// holder), P0 holds a castable Bolt, so the viewer's first binding refuses and
/// the second (P1, no record) must be skipped, as the base `all` skipped it.
#[test]
fn pass_turn_refused_viewer_does_not_evaluate_seats_without_a_record() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P2, "Mindslaver", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P2,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    scenario.add_basic_land(PlayerId(3), ManaColor::Red);
    let bolt = scenario.add_real_card(PlayerId(3), "Lightning Bolt", Zone::Hand, db);
    for seat in [P0, P1, P2, PlayerId(3)] {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;
    // P2 activates Mindslaver on its own team-mate's opponents at its window.
    runner
        .pass_holding_team()
        .expect("the active team passes to P2");
    assert_eq!(waiting_player(&runner), P2, "reach guard: P2's window");
    runner
        .activate(mindslaver, 0)
        .target_player(P1)
        .pay_with(&[mindslaver])
        .resolve();
    advance_to_main_of(&mut runner, P0, turn);
    assert_eq!(
        runner.state().turn_decision_controller,
        Some(P2),
        "reach guard: P2 controls P0's team (CR 805.8)"
    );
    set_mode(&mut runner, P2, PriorityPassingMode::SkipLowUseWindows);

    // P2's armed install is for the window holder P0; P1 stays unarmed.
    runner.act(armed()).expect("P2 installs for the holder P0");
    assert!(
        record(&runner, P0).is_some() && record(&runner, P1).is_none(),
        "reach guard: only P0 is armed"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P2 passes for the controlled team");
    assert_eq!(
        waiting_player(&runner),
        P2,
        "reach guard: the opposing team"
    );
    runner.act(GameAction::PassPriority).expect("P2 passes");
    assert_eq!(
        waiting_player(&runner),
        PlayerId(3),
        "reach guard: P3 casts"
    );
    drop(runner.cast(bolt).target_player(P0).commit());
    runner
        .pass_holding_team()
        .expect("the opposing team passes back");
    assert!(
        !runner.state().priority_passes.contains(&P0),
        "reach guard: P0 holds for its Bolt"
    );

    perf_counters::reset_pass_authorization_evaluations();
    let published = published_response(&mut runner, P2);
    assert_eq!(
        published,
        Some(bolt.0),
        "the controller is told what P0 holds for"
    );

    assert_eq!(
        perf_counters::pass_authorization_evaluations(),
        1,
        "the second seat has no armed record and is skipped once the first refused"
    );
    assert_eq!(
        published_cancel_seats(&mut runner, P2),
        vec![0],
        "the controller of the 2HG team can cancel the request it armed for P0"
    );
    assert_eq!(published_cancel_seats(&mut runner, P0), Vec::<u8>::new());
    assert_eq!(published_cancel_seats(&mut runner, P1), Vec::<u8>::new());
}

/// The viewer's filtered state keeps only its own `auto_pass` entry, so a
/// controller cannot see the request it installed for the controlled seat; the
/// engine publishes who can cancel what. P0 controls P1's turn (printed
/// Mindslaver) and armed P1: P0 is told it can cancel seat 1, the controlled
/// seat P1 is told nothing (it cannot cancel the controller's request), P2 is
/// told nothing, and a viewer who is not seated is told nothing.
#[test]
fn pass_turn_cancel_seats_are_published_to_the_installer_through_its_filtered_view() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt) = mindslaver_run(
        db,
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
        true,
    );
    assert!(
        !filter_state_for_viewer(runner.state(), P0)
            .auto_pass
            .contains_key(&P1)
            && runner.state().auto_pass.contains_key(&P1),
        "reach guard: the controller's filtered state has no entry for the request it installed"
    );

    assert_eq!(published_cancel_seats(&mut runner, P0), vec![1]);
    assert_eq!(published_cancel_seats(&mut runner, P1), Vec::<u8>::new());
    assert_eq!(published_cancel_seats(&mut runner, P2), Vec::<u8>::new());
    assert_eq!(
        published_cancel_seats(&mut runner, PlayerId(9)),
        Vec::<u8>::new(),
        "a viewer who is not seated is told nothing"
    );

    // The published fact is the engine's own: acting on it clears the request.
    apply(runner.state_mut(), P0, GameAction::CancelAutoPass).expect("P0 cancels seat 1");
    assert!(!runner.state().auto_pass.contains_key(&P1));
    assert_eq!(published_cancel_seats(&mut runner, P0), Vec::<u8>::new());
}

/// CR 723.5: delegated cancellation follows the installer whatever the
/// installer's mode now is. P0 armed P1 explicitly; P0 switches to Standard
/// (the record and its authoritative meaning are kept; a preference write
/// cannot downgrade them), P1's own cancel still leaves it and P0's cancel
/// withdraws it; switching back to "Fewer stops" does not revive it. CR 117.3d:
/// cancellation keeps the held window until the controller explicitly passes.
#[test]
fn pass_turn_delegated_cancel_survives_a_mode_change_of_the_installer() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _bolt) = mindslaver_run(
        db,
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
        true,
    );
    assert!(record(&runner, P1).is_some(), "reach guard: armed and held");
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::Standard,
            boundary: None,
        },
    )
    .expect("P0 switches to Standard");
    assert!(
        runner.state().pass_turn_shortcuts.contains_key(&P1),
        "reach guard: the record outlives the mode"
    );
    assert_eq!(published_cancel_seats(&mut runner, P0), vec![1]);

    apply(runner.state_mut(), P1, GameAction::CancelAutoPass).expect("P1 cancels");
    assert!(
        runner.state().auto_pass.contains_key(&P1),
        "the controlled seat's cancel still leaves the controller's request"
    );

    apply(runner.state_mut(), P0, GameAction::CancelAutoPass).expect("P0 cancels");
    assert!(!runner.state().auto_pass.contains_key(&P1));
    assert!(
        record(&runner, P1).is_some_and(|record| record.released_window.is_some()),
        "cancellation keeps the held window, not the request"
    );
    assert_eq!(published_cancel_seats(&mut runner, P0), Vec::<u8>::new());
    assert!(
        !recommended(&mut runner, P0),
        "the controller keeps the window"
    );

    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::SkipLowUseWindows,
            boundary: None,
        },
    )
    .expect("P0 switches back");
    assert!(
        !runner.state().auto_pass.contains_key(&P1)
            && record(&runner, P1).is_some_and(|record| record.released_window.is_some()),
        "switching back does not revive the cancelled request"
    );
    assert!(
        !recommended(&mut runner, P0),
        "switching back does not pass the kept window"
    );
    apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("the controller explicitly passes the controlled seat's window");
    assert!(
        runner.state().pass_turn_shortcuts.is_empty(),
        "the explicit pass consumes the kept window"
    );
}

/// Mindslaver board with an attacker for the controlled seat: Llanowar Elves
/// ("{T}: Add {G}."). P0 controls P1's turn, is on "Fewer stops" with a Declare
/// Attackers stop, and arms Pass turn at P1's open declaration.
fn armed_at_a_controlled_declaration(
    db: &CardDatabase,
    owner_mode: PriorityPassingMode,
) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let elves = scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db);
    for seat in [P0, P1, P2] {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    start_controlled_turn(&mut runner, mindslaver);
    set_mode(&mut runner, P0, PriorityPassingMode::SkipLowUseWindows);
    set_mode(&mut runner, P1, owner_mode);
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPhaseStops {
            stops: vec![PhaseStop {
                phase: Phase::DeclareAttackers,
                scope: PhaseStopScope::AllTurns,
            }],
        },
    )
    .expect("P0 sets the stop");
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::DeclareAttackers { player, valid_attacker_ids, .. }
            if *player == P1 && valid_attacker_ids.contains(&elves)),
        "reach guard: P1's declaration with the Elves, got {:?}",
        runner.state().waiting_for
    );
    apply(runner.state_mut(), P0, armed()).expect("P0 arms at the declaration");
    assert!(
        record(&runner, P1).is_some_and(|rec| rec.installer == P0),
        "reach guard: the controller's record"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "reach guard: the stop keeps the declaration open"
    );
    (runner, elves)
}

/// CR 800.4a + CR 508.1a: when the controller concedes, its request ends with the
/// control, and the surviving player declares its own attackers, whatever the
/// player's own mode is.
#[test]
fn pass_turn_a_departed_controller_cannot_skip_the_owners_attack() {
    let Some(db) = shared_card_db() else { return };
    for owner_mode in [
        PriorityPassingMode::SkipLowUseWindows,
        PriorityPassingMode::Standard,
        PriorityPassingMode::AutoPass,
    ] {
        let (mut runner, elves) = armed_at_a_controlled_declaration(db, owner_mode);

        apply(
            runner.state_mut(),
            P0,
            GameAction::Concede { player_id: P0 },
        )
        .expect("P0 concedes");

        assert!(
            matches!(runner.state().waiting_for, WaitingFor::DeclareAttackers { player, .. } if player == P1),
            "{owner_mode:?}: P1 still declares, got {:?}",
            runner.state().waiting_for
        );
        assert!(!runner.state().objects[&elves].tapped);
        apply(
            runner.state_mut(),
            P1,
            GameAction::DeclareAttackers {
                attacks: vec![(elves, AttackTarget::Player(P2))],
                bands: Vec::new(),
            },
        )
        .expect("P1 attacks");
    }
}

/// The control: while the controller keeps its authority, clearing the stop and
/// re-sending the request skips the optional attack.
#[test]
fn pass_turn_a_live_controllers_request_still_skips_the_attack() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, elves) =
        armed_at_a_controlled_declaration(db, PriorityPassingMode::SkipLowUseWindows);
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPhaseStops { stops: Vec::new() },
    )
    .expect("P0 clears the stop");

    apply(runner.state_mut(), P0, armed()).expect("P0 re-arms");

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "the declaration was submitted"
    );
    assert!(!runner.state().objects[&elves].tapped);
}

/// CR 805.5b + CR 117.3d: the recurring-trigger hand-back keeps P2's window,
/// but P3's standing Auto-pass still records its own pass on the same team.
/// Worldgorger Dragon and Animate Dead produce the loop through their printed
/// enters/leaves abilities, as in the two-seat hand-back regressions.
#[test]
fn pass_turn_loop_hand_back_does_not_strand_an_auto_pass_teammate() {
    let Some(db) = shared_card_db() else { return };
    let p3 = PlayerId(3);
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, db);
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        (0..2)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    set_mode(&mut runner, P1, PriorityPassingMode::AutoPass);
    set_mode(&mut runner, P2, PriorityPassingMode::SkipLowUseWindows);
    set_mode(&mut runner, p3, PriorityPassingMode::AutoPass);
    drop(runner.cast(animate).target_object(dragon).commit());
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes Animate Dead");
    assert_eq!(waiting_player(&runner), P2, "P1 passed from its own mode");
    apply(runner.state_mut(), P2, armed()).expect("P2 arms over Animate Dead");
    assert_eq!(waiting_player(&runner), P0, "Animate Dead resolved");
    assert!(record(&runner, P2).is_some(), "P2's request is armed");

    apply(
        runner.state_mut(),
        P0,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: FirstPass::Unconditional,
            },
        },
    )
    .expect("P0 runs its own turn-boundary request");

    assert_eq!(waiting_player(&runner), P2);
    let top = runner.state().stack.back().expect("the recurring trigger");
    assert_eq!(top.controller, P0);
    let top_id = top.id.0;
    assert_eq!(published_response(&mut runner, P2), Some(top_id));
    assert!(!recommended(&mut runner, P2), "P2 must decide");
    assert!(
        runner.state().priority_passes.contains(&p3),
        "the hand-back did not strand P3's standing pass"
    );
    assert!(!runner.state().priority_passes.contains(&P2));
    assert!(runner.state().auto_pass.contains_key(&P2));
}
