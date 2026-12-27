//! CR 732.2a: under `LoopDetectionMode::Tournament` the detector records play only while a seat
//! holds its loop-recording key, and names and offers a seat only the spans of its own window.

use engine::ai_support::{legal_actions, legal_actions_full};
use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::analysis::resource::ResourceAxis;
use engine::database::card_db::CardDatabase;
use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::takeback::{RewindTarget, TakebackLedger, TakebackOutcome, TakebackResolution};
use engine::game::{play_trace_view, EntryKind};
use engine::types::ability::ChosenAttribute;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, GameState, LoopDetectionMode, LoopRecordingKey, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::{Phase, PhaseStopScope};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::play_trace::{ability, activate, cast, chooses_color, names, settle};
use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const HALVES: usize = 16;
const HELD: LoopRecordingKey = LoopRecordingKey::Held {
    scope: PhaseStopScope::AllTurns,
};

fn key(runner: &mut GameRunner, seat: PlayerId, key: LoopRecordingKey) {
    apply(
        runner.state_mut(),
        seat,
        GameAction::SetLoopRecordingKey { key },
    )
    .expect("a seat may report its key in any state");
}

/// How many of the current window's trace entries `seat` made.
fn entries_of(state: &GameState, seat: PlayerId) -> usize {
    play_trace_view(state).map_or(0, |view| {
        view.entries
            .iter()
            .filter(|entry| entry.seat == seat)
            .count()
    })
}

/// Phyrexian Altar, Walking Corpse, Gravecrawler in the graveyard, Swamp, Altar of the Brood and
/// Soul Warden ("Whenever another creature enters, you gain 1 life."), with three cards in P1's
/// library.
struct Altar {
    runner: GameRunner,
    altar: ObjectId,
    gravecrawler: ObjectId,
}

fn altar_board(db: &CardDatabase, mode: LoopDetectionMode) -> Altar {
    altar_board_with(db, mode, |_| {})
}

fn altar_board_with(
    db: &CardDatabase,
    mode: LoopDetectionMode,
    extra: impl FnOnce(&mut GameScenario),
) -> Altar {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    for payoff in ["Swamp", "Altar of the Brood", "Soul Warden"] {
        scenario.add_real_card(P0, payoff, Zone::Battlefield, db);
    }
    for (seat, cards) in [(P0, 10), (P1, 3)] {
        for _ in 0..cards {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    extra(&mut scenario);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = mode;
    Altar {
        runner,
        altar,
        gravecrawler,
    }
}

/// Answers the drive's prompts: sacrifice Gravecrawler, take black mana.
fn altar_score(gravecrawler: ObjectId) -> impl Fn(&GameAction) -> i32 {
    move |action| 2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
}

impl Altar {
    /// Half `at`: a Gravecrawler cast on even halves, an Altar activation on odd ones, settled.
    fn half(&mut self, at: usize) {
        if at % 2 == 0 {
            cast(
                &mut self.runner,
                self.gravecrawler,
                vec![],
                CastPaymentMode::Auto,
            );
        } else {
            let index = ability(self.runner.state(), self.altar, true);
            activate(&mut self.runner, self.altar, index);
        }
        settle(&mut self.runner, &altar_score(self.gravecrawler));
    }

    /// Plays halves `from..to` and returns the first offer: the half it followed, P1's library
    /// and its certificate's axes.
    fn first_offer(&mut self, from: usize, to: usize) -> Option<Offer> {
        for at in from..to {
            self.half(at);
            if let Some(offer) = self.offer(at) {
                return Some(offer);
            }
        }
        None
    }

    fn offer(&self, at: usize) -> Option<Offer> {
        let state = self.runner.state();
        match &state.waiting_for {
            WaitingFor::LoopShortcut {
                proposer,
                certificate,
                ..
            } => Some(Offer {
                half: at,
                proposer: *proposer,
                library: state.players[1].library.len(),
                axes: certificate.unbounded.clone(),
            }),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Offer {
    half: usize,
    proposer: PlayerId,
    library: usize,
    axes: Vec<ResourceAxis>,
}

fn interactive_first_offer(db: &CardDatabase) -> Offer {
    altar_board(db, LoopDetectionMode::Interactive)
        .first_offer(0, HALVES)
        .expect("Interactive offers the Altar period")
}

/// A seat holding its key from its first action is offered exactly what Interactive offers.
#[test]
fn a_window_held_from_the_first_action_offers_as_interactive_does() {
    let Some(db) = shared_card_db() else { return };
    let interactive = interactive_first_offer(db);
    assert_eq!(interactive.library, 2);
    assert_eq!(
        interactive.axes,
        [
            ResourceAxis::Life(P0),
            ResourceAxis::LibraryDelta(P1),
            ResourceAxis::Casts
        ]
    );

    let mut board = altar_board(db, LoopDetectionMode::Tournament);
    key(&mut board.runner, P0, HELD);
    let held = board
        .first_offer(0, HALVES)
        .expect("the held window offers");
    assert_eq!(held, interactive);
}

/// A press released before a full period offers nothing, and the release drops the seat's
/// evidence.
#[test]
fn a_release_before_a_full_period_drops_the_evidence_and_offers_nothing() {
    let Some(db) = shared_card_db() else { return };
    let mut board = altar_board(db, LoopDetectionMode::Tournament);
    key(&mut board.runner, P0, HELD);
    board.half(0);
    assert!(
        entries_of(board.runner.state(), P0) > 0,
        "reach: the window recorded P0's half"
    );
    key(&mut board.runner, P0, LoopRecordingKey::Released);
    assert_eq!(entries_of(board.runner.state(), P0), 0);
    assert_eq!(board.first_offer(1, HALVES), None);
}

/// A press drops the seat's plays recorded before it inside another seat's window, so its
/// first offer comes one period after the press.
#[test]
fn a_press_drops_the_seats_earlier_evidence() {
    let Some(db) = shared_card_db() else { return };
    let interactive = interactive_first_offer(db);
    let mut board = altar_board(db, LoopDetectionMode::Tournament);
    key(&mut board.runner, P1, HELD);
    assert_eq!(board.first_offer(0, 4), None);
    assert!(
        entries_of(board.runner.state(), P0) > 0,
        "reach: P1's window recorded P0's plays"
    );
    key(&mut board.runner, P0, HELD);
    assert_eq!(entries_of(board.runner.state(), P0), 0);
    let offer = board.first_offer(4, HALVES).expect("P0's window offers");
    assert_eq!(offer.half, 4 + interactive.half);
    assert_eq!(offer.proposer, P0);
    assert_eq!(offer.library, 0);
    assert_eq!(offer.axes, [ResourceAxis::Life(P0), ResourceAxis::Casts]);
}

/// CR 732.2a: a seat's plays recorded inside another seat's window are never named or
/// offered to it.
#[test]
fn a_seat_is_offered_only_inside_its_own_window() {
    let Some(db) = shared_card_db() else { return };
    let mut board = altar_board(db, LoopDetectionMode::Tournament);
    key(&mut board.runner, P1, HELD);
    assert_eq!(board.first_offer(0, HALVES), None);
    assert!(
        entries_of(board.runner.state(), P0) > 0,
        "reach: P1's window recorded P0's plays"
    );
}

/// Once no window is open, the next action drops the trace.
#[test]
fn no_open_window_leaves_no_trace() {
    let Some(db) = shared_card_db() else { return };
    let mut ritual = None;
    let mut board = altar_board_with(db, LoopDetectionMode::Tournament, |scenario| {
        scenario.add_real_card(P1, "Swamp", Zone::Battlefield, db);
        ritual = Some(scenario.add_real_card(P1, "Dark Ritual", Zone::Hand, db));
    });
    let ritual = ritual.expect("Dark Ritual in P1's hand");
    key(&mut board.runner, P0, HELD);
    cast(
        &mut board.runner,
        board.gravecrawler,
        vec![],
        CastPaymentMode::Auto,
    );
    board
        .runner
        .act(GameAction::PassPriority)
        .expect("P0 passes with Gravecrawler on the stack");
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    cast(&mut board.runner, ritual, vec![], CastPaymentMode::Auto);
    let score = altar_score(board.gravecrawler);
    let runner = &mut board.runner;
    settle(runner, &score);
    key(runner, P0, LoopRecordingKey::Released);
    assert!(
        entries_of(runner.state(), P1) > 0,
        "reach: P1's play keeps the trace past P0's release"
    );
    let index = ability(runner.state(), board.altar, true);
    activate(runner, board.altar, index);
    settle(runner, &score);
    assert!(play_trace_view(runner.state()).is_none());
}

/// CR 732.2a: a standing offer outlives the release of the key, and a take performs it.
#[test]
fn a_standing_offer_outlives_a_release() {
    let Some(db) = shared_card_db() else { return };
    let mut board = altar_board(db, LoopDetectionMode::Tournament);
    key(&mut board.runner, P0, HELD);
    let offer = board
        .first_offer(0, HALVES)
        .expect("the held window offers");
    let before = board.runner.state().waiting_for.clone();
    key(&mut board.runner, P0, LoopRecordingKey::Released);
    assert_eq!(board.runner.state().waiting_for, before);
    board
        .runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(1),
            template: None,
        })
        .expect("P0 declares one repetition");
    while matches!(
        board.runner.state().waiting_for,
        WaitingFor::RespondToShortcut { .. }
    ) {
        board
            .runner
            .act(GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            })
            .expect("every asked seat accepts");
    }
    let state = board.runner.state();
    assert_eq!(state.players[1].library.len(), offer.library - 1);
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

#[derive(Debug, PartialEq)]
enum Terminal {
    Draw,
    Running,
}

/// The legs a mandatory loop is driven under: the mode, and whether P0 holds its key.
const LEGS: [(LoopDetectionMode, bool, Terminal); 4] = [
    (LoopDetectionMode::Interactive, false, Terminal::Draw),
    (LoopDetectionMode::Off, false, Terminal::Running),
    (LoopDetectionMode::Tournament, false, Terminal::Running),
    (LoopDetectionMode::Tournament, true, Terminal::Draw),
];

fn terminal(state: &GameState) -> Option<Terminal> {
    match state.waiting_for {
        WaitingFor::GameOver { winner: None } => Some(Terminal::Draw),
        WaitingFor::GameOver { .. } => panic!("the loop ended with a winner"),
        _ => None,
    }
}

/// CR 104.4b + CR 732.4: Worldgorger Dragon returned by Animate Dead is a mandatory loop,
/// drawn inside an open window and run on outside every window.
#[test]
fn a_mandatory_trigger_loop_draws_only_inside_a_window() {
    let Some(db) = shared_card_db() else { return };
    for (mode, held, expected) in LEGS {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, db);
        for seat in [P0, P1] {
            for _ in 0..10 {
                scenario.add_real_card(seat, "Swamp", Zone::Library, db);
            }
        }
        scenario.with_mana_pool(
            P0,
            (0..2)
                .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
                .collect(),
        );
        let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = mode;
        if held {
            key(&mut runner, P0, HELD);
        }
        drop(runner.cast(animate).target_object(dragon).commit());
        let mut stacked = 0;
        let mut outcome = Terminal::Running;
        for _ in 0..300 {
            if let Some(end) = terminal(runner.state()) {
                outcome = end;
                break;
            }
            let state = runner.state();
            if !state.stack.is_empty() {
                stacked += 1;
            }
            let action = match &state.waiting_for {
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                // The trigger listed last goes on the stack last and resolves first.
                WaitingFor::OrderTriggers { triggers, .. } => {
                    let mut order: Vec<usize> = (0..triggers.len()).collect();
                    order.sort_by_key(|&index| triggers[index].source_id != animate);
                    GameAction::OrderTriggers { order }
                }
                _ => legal_actions(state)
                    .into_iter()
                    .next()
                    .expect("the prompt has an answer"),
            };
            runner.act(action).expect("every driven action is legal");
        }
        assert_eq!(outcome, expected, "{mode:?} held={held}");
        if expected == Terminal::Running {
            assert!(stacked > 20, "{mode:?} held={held}: reach: the loop ran");
        }
    }
}

/// CR 605.4a + CR 104.4b: Toph, the First Metalbender makes Caged Sun's chosen-green mana
/// trigger on its own production, a mandatory triggered-mana loop, drawn inside an open window
/// and left to Off's reading outside every window.
#[test]
fn a_mandatory_triggered_mana_loop_draws_only_inside_a_window() {
    let Some(db) = shared_card_db() else { return };
    for (mode, held, expected) in LEGS {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Toph, the First Metalbender", Zone::Battlefield, db);
        let sun = scenario.add_real_card(P0, "Caged Sun", Zone::Battlefield, db);
        let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.loop_detection = mode;
        state
            .objects
            .get_mut(&sun)
            .expect("the Sun")
            .chosen_attributes
            .push(ChosenAttribute::Color(ManaColor::Green));
        state.layers_dirty.mark_full();
        if held {
            key(&mut runner, P0, HELD);
        }
        let (_, _, grouped) = legal_actions_full(runner.state());
        let tap = grouped
            .get(&forest)
            .and_then(|actions| {
                actions
                    .iter()
                    .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            })
            .cloned()
            .expect("the Forest can tap for mana");
        runner.act(tap).expect("the Forest taps");
        let state = runner.state();
        assert!(
            state.players[0].mana_pool.count_color(ManaType::Green) >= 1,
            "{mode:?} held={held}: reach: the Forest produced"
        );
        let outcome = terminal(state).unwrap_or(Terminal::Running);
        assert_eq!(outcome, expected, "{mode:?} held={held}");
        if outcome == Terminal::Running {
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        }
    }
}

/// Interactive ignores the key, so a press and release changes nothing it offers.
#[test]
fn interactive_ignores_the_key() {
    let Some(db) = shared_card_db() else { return };
    let interactive = interactive_first_offer(db);
    let mut board = altar_board(db, LoopDetectionMode::Interactive);
    key(&mut board.runner, P0, HELD);
    board.half(0);
    key(&mut board.runner, P0, LoopRecordingKey::Released);
    assert!(board.runner.state().loop_keys_held.is_empty());
    let offer = match board.offer(0) {
        Some(offer) => offer,
        None => board.first_offer(1, HALVES).expect("Interactive offers"),
    };
    assert_eq!(offer, interactive);
}

/// A rewind keeps the live key and drops the seat's evidence across the flip.
#[test]
fn a_rewind_carries_the_live_key_and_drops_evidence_across_a_flip() {
    let Some(db) = shared_card_db() else { return };
    let mut board = altar_board(db, LoopDetectionMode::Tournament);
    key(&mut board.runner, P0, HELD);
    board.half(0);
    let mut snapshot = board.runner.state().clone();
    key(&mut board.runner, P0, LoopRecordingKey::Released);
    assert!(
        entries_of(&snapshot, P0) > 0 && snapshot.loop_keys_held.contains_key(&P0),
        "reach: the snapshot holds P0's key and evidence"
    );
    snapshot.carry_priority_preferences_from(board.runner.state());
    assert_eq!(snapshot.loop_keys_held, board.runner.state().loop_keys_held);
    assert!(snapshot.loop_keys_held.is_empty());
    assert_eq!(entries_of(&snapshot, P0), 0);
}

/// CR 704.5a + CR 800.4a: a holder who leaves the game no longer holds a window open.
#[test]
fn an_eliminated_holders_window_closes() {
    let Some(db) = shared_card_db() else { return };
    for (life, eliminated) in [(3, true), (4, false)] {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P2, life);
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Tournament;
        key(&mut runner, P2, HELD);
        drop(runner.cast(bolt).target_player(P2).commit());
        settle(&mut runner, &|_| 0);
        assert!(
            play_trace_view(runner.state()).is_some(),
            "life {life}: reach: P2's window recorded the Bolt"
        );
        assert_eq!(
            runner.state().players[2].is_eliminated,
            eliminated,
            "life {life}"
        );
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority");
        assert_eq!(
            play_trace_view(runner.state()).is_some(),
            !eliminated,
            "life {life}"
        );
    }
}

/// A takeback whose restored point lies in an earlier hold drops that hold's evidence, though the
/// key is held in both states; a takeback inside one continuous hold keeps it.
#[test]
fn a_takeback_across_a_release_and_a_press_drops_the_earlier_holds_evidence() {
    let Some(db) = shared_card_db() else { return };
    let interactive = interactive_first_offer(db);
    for flip in [false, true] {
        let mut board = altar_board(db, LoopDetectionMode::Tournament);
        let mut ledger = TakebackLedger::new(1);
        key(&mut board.runner, P0, HELD);
        board.half(0);
        ledger.record_point(P0, board.runner.state().clone());
        if flip {
            key(&mut board.runner, P0, LoopRecordingKey::Released);
            key(&mut board.runner, P0, HELD);
        }
        let state = board.runner.state_mut();
        assert_eq!(
            ledger.request(state, P0, RewindTarget::LastAction, &[]),
            Ok(TakebackOutcome::Pending)
        );
        assert_eq!(
            ledger.respond(state, P1, true, &[]),
            Ok(TakebackOutcome::Resolved(TakebackResolution::Approved))
        );
        assert!(
            state.loop_keys_held.contains_key(&P0),
            "flip={flip}: the live key is held"
        );
        assert_eq!(entries_of(state, P0) > 0, !flip, "flip={flip}");
        board.half(1);
        if flip {
            assert_eq!(board.offer(1), None);
        } else {
            assert_eq!(board.offer(1), Some(interactive.clone()));
        }
    }
}

/// The kinds of the current window's trace entries, as their actions.
fn traced_actions(state: &GameState) -> Vec<GameAction> {
    play_trace_view(state).map_or_else(Vec::new, |view| {
        view.entries
            .into_iter()
            .filter_map(|entry| match entry.kind {
                EntryKind::Play { action, .. } => Some(action),
                _ => None,
            })
            .collect()
    })
}

/// CR 733.1: a cancelled cast is reversed and leaves only the mana ability activated while it was
/// made, even when a key edge rebuilt the trace during its payment.
#[test]
fn a_cancel_after_a_key_edge_mid_payment_reverses_the_cast() {
    let Some(db) = shared_card_db() else { return };
    #[derive(Debug, Clone, Copy)]
    enum Edge {
        None,
        OpponentPress,
        OwnReleaseAndPress,
    }
    for edge in [Edge::None, Edge::OpponentPress, Edge::OwnReleaseAndPress] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
        let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Tournament;
        key(&mut runner, P0, HELD);
        cast(&mut runner, bears, vec![], CastPaymentMode::Manual);
        let (_, _, grouped) = legal_actions_full(runner.state());
        let tap = grouped
            .get(&forest)
            .into_iter()
            .flatten()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .cloned()
            .expect("the Forest can tap for mana");
        runner.act(tap).expect("the Forest taps");
        assert_eq!(
            traced_actions(runner.state()).len(),
            2,
            "{edge:?}: reach: the cast and the tap are recorded"
        );
        match edge {
            Edge::None => {}
            Edge::OpponentPress => key(&mut runner, P1, HELD),
            Edge::OwnReleaseAndPress => {
                key(&mut runner, P0, LoopRecordingKey::Released);
                key(&mut runner, P0, HELD);
            }
        }
        runner
            .act(GameAction::CancelCast)
            .expect("the cast cancels");
        let state = runner.state();
        assert_eq!(state.objects[&bears].zone, Zone::Hand, "{edge:?}");
        assert!(state.objects[&forest].tapped, "{edge:?}");
        let traced = traced_actions(state);
        match edge {
            Edge::None | Edge::OpponentPress => assert!(
                matches!(traced.as_slice(), [GameAction::TapLandForMana { .. }]),
                "{edge:?}: {traced:?}"
            ),
            Edge::OwnReleaseAndPress => assert!(traced.is_empty(), "{edge:?}: {traced:?}"),
        }
    }
}

/// CR 102.1 + CR 500.7 + CR 732.2a: a hold scoped to its seat's own turns opens at the boundary
/// into that seat's turn with no message from it, so a span the seat began outside its window does
/// not carry into it; a hold on every turn keeps the span.
#[test]
fn an_own_turn_hold_opens_with_no_carried_evidence() {
    let Some(db) = shared_card_db() else { return };
    for (scope, carried) in [(PhaseStopScope::AllTurns, 1), (PhaseStopScope::OwnTurn, 0)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P0, &["Island"; 10]);
        scenario.with_library_top(P1, &["Island"; 10]);
        let sieve = scenario.add_real_card(P0, "Time Sieve", Zone::Battlefield, db);
        for _ in 0..5 {
            scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.loop_detection = LoopDetectionMode::Tournament;
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        key(&mut runner, P1, HELD);
        key(&mut runner, P0, LoopRecordingKey::Held { scope });
        runner.act(GameAction::PassPriority).expect("P1 passes");
        let index = ability(runner.state(), sieve, false);
        activate(&mut runner, sieve, index);
        for _ in 0..2000 {
            let state = runner.state();
            if state.active_player == P0 && matches!(state.waiting_for, WaitingFor::Priority { .. })
            {
                break;
            }
            let action = match &state.waiting_for {
                WaitingFor::PayCost { choices, count, .. } => GameAction::SelectCards {
                    cards: choices
                        .iter()
                        .copied()
                        .filter(|&id| id != sieve)
                        .take(*count)
                        .collect(),
                },
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
                WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                    assignments: vec![],
                },
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                other => panic!("no answer to {other:?}"),
            };
            runner.act(action).expect("the drive's action applies");
        }
        let state = runner.state();
        assert_eq!(state.active_player, P0, "{scope:?}: reach: P0's extra turn");
        assert!(state.records_loops_for(P0), "{scope:?}");
        let spans = play_trace_view(state).map_or_else(Vec::new, |view| view.carried);
        assert_eq!(
            spans.iter().filter(|span| span.seat == P0).count(),
            carried,
            "{scope:?}: {spans:?}"
        );
    }
}
