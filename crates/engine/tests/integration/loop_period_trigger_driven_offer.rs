//! CR 733.2a/b/c: a trigger-driven recorded period owned by the priority holder is offered at the
//! window where its recurrence stands on top of the stack, and a confirmed proposal replays it.
//!
//! Board A is `abdel_adrian_animate_dead_altar_board`'s and Board B is
//! `loop_period_trigger_driven_arming::build_board_b`'s, both driven through `apply()` and never
//! rebuilt. Both answer the CR 603.3b ordering prompt with `altar_resolves_first`, except where a
//! row names `identity_order`.

use engine::analysis::decision_template::{
    declaration_conforms, validate_recorded_answers, AimContext, ChoicePoint, DecisionSlot,
    DecisionTemplate, IterationCount, MayChoiceOption, PinValidation, PinnedDecision, TargetPin,
};
use engine::analysis::loop_check::ShortcutResponse;
use engine::analysis::resource::{loop_detect_cost, reset_loop_detect_cost, LoopDetectCost};
use engine::game::perf_counters::take_cost_snapshot;
use engine::game::scenario::{GameRunner, P0};
use engine::game::NamingCause;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, GameState, LoopDetectionMode, PersistedGameState, StackEntryKind, WaitingFor,
    YieldTarget,
};
use engine::types::identifiers::ObjectId;
use engine::types::zones::Zone;

use crate::loop_period_accessor_answers::altar_resolves_first;
use crate::period_confirm_rows::{published_to_p0, shortcut_schema};

/// Beat cap for every drive here; it bounds a runaway drive and is read by no assertion.
const BEAT_CAP: usize = 400;

/// How many of the board's voluntary choices a drive accepts before it declines.
const ACCEPTS: usize = 8;

#[derive(Debug, Clone, Copy)]
enum Board {
    A,
    B,
    /// Board B with Soul's Attendant beside it, whose "may" every drive takes.
    BAttendant,
    /// Board B with the synthetic Energy Attendant beside it, whose "may" every drive takes.
    BEnergyAttendant,
}

const BOARDS: [Board; 2] = [Board::A, Board::B];

type Policy = Box<dyn FnMut(&GameState) -> Option<GameAction>>;

type Ordering = fn(&GameState) -> Option<GameAction>;

struct Drive {
    runner: GameRunner,
    minting: ObjectId,
    order: Ordering,
    policy: Policy,
}

/// One `apply()`: the detector cost it paid.
struct Apply {
    cost: LoopDetectCost,
}

fn cast_animate_dead(runner: &mut GameRunner, animate_dead: ObjectId, target: ObjectId) {
    let card_id = runner.state().objects[&animate_dead].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: animate_dead,
            card_id,
            targets: vec![target],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Animate Dead is castable from the built board");
}

/// CR 603.3b: every ordering prompt answered with the identity permutation.
fn identity_order(state: &GameState) -> Option<GameAction> {
    let WaitingFor::OrderTriggers { triggers, .. } = &state.waiting_for else {
        return None;
    };
    Some(GameAction::OrderTriggers {
        order: (0..triggers.len()).collect(),
    })
}

fn start(board: Board) -> Option<Drive> {
    start_ordered(board, altar_resolves_first)
}

/// Board A exiles only Animate Dead at Abdel Adrian's exile while accepts remain; Board B aims
/// each enters trigger at Felidar Guardian and accepts its exile while accepts remain.
fn start_ordered(board: Board, order: Ordering) -> Option<Drive> {
    match board {
        Board::A => Some(board_a_drive(
            crate::abdel_adrian_animate_dead_altar_board::build()?,
            order,
        )),
        Board::B | Board::BAttendant | Board::BEnergyAttendant => {
            let (built, attendant) = match board {
                Board::BAttendant => {
                    let (built, attendant) = build_board_b_with_attendant(Attendant::Souls)?;
                    (built, Some(attendant))
                }
                Board::BEnergyAttendant => {
                    let (built, attendant) = build_board_b_with_attendant(Attendant::Energy)?;
                    (built, Some(attendant))
                }
                _ => (
                    crate::loop_period_trigger_driven_arming::build_board_b()?,
                    None,
                ),
            };
            let mut runner = built.runner;
            cast_animate_dead(&mut runner, built.animate_dead, built.felidar);
            let felidar = built.felidar;
            let mut left = ACCEPTS;
            Some(Drive {
                runner,
                minting: built.preston,
                order,
                policy: Box::new(move |state| {
                    if matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { source_id, .. }
                        if Some(source_id) == attendant)
                    {
                        return Some(GameAction::DecideOptionalEffect { accept: true });
                    }
                    let legal = engine::ai_support::legal_actions(state);
                    if left > 0 {
                        if let Some(aimed) = legal.iter().find(|action| {
                            matches!(action, GameAction::ChooseTarget {
                                target: Some(TargetRef::Object(id)),
                            } if *id == felidar)
                        }) {
                            return Some(aimed.clone());
                        }
                    }
                    let accept = left > 0;
                    let decided = legal.iter().find(|action| {
                        matches!(action, GameAction::DecideOptionalEffect { accept: answered }
                            if *answered == accept)
                    })?;
                    if accept {
                        left -= 1;
                    }
                    Some(decided.clone())
                }),
            })
        }
    }
}

/// Board A cast and ready to drive, answering every ordering prompt with `order`.
fn board_a_drive(
    built: crate::abdel_adrian_animate_dead_altar_board::AbdelAnimateAltarBoard,
    order: Ordering,
) -> Drive {
    let mut runner = built.runner;
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let returned = runner.state().objects[&built.animate_dead].card_id;
    cast_animate_dead(&mut runner, built.animate_dead, built.abdel);
    let mut left = ACCEPTS;
    Drive {
        runner,
        minting: built.abdel,
        order,
        policy: Box::new(move |state| {
            let WaitingFor::EffectZoneChoice { cards, .. } = &state.waiting_for else {
                return None;
            };
            let exiled = if left > 0 {
                left -= 1;
                cards
                    .iter()
                    .copied()
                    .filter(|id| {
                        state
                            .objects
                            .get(id)
                            .is_some_and(|object| object.card_id == returned)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            Some(GameAction::SelectCards { cards: exiled })
        }),
    }
}

fn top_trigger_source(state: &GameState) -> Option<ObjectId> {
    match &state.stack.back()?.kind {
        StackEntryKind::TriggeredAbility { source_id, .. } => Some(*source_id),
        _ => None,
    }
}

/// A `Priority{P0}` frame whose top entry is the minting trigger, with a span its return to the
/// top named.
fn recurrence_window(state: &GameState, minting: ObjectId) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        && top_trigger_source(state) == Some(minting)
        && engine::game::play_trace_view(state).is_some_and(|view| {
            view.named
                .iter()
                .any(|span| span.cause == NamingCause::TriggerTop)
        })
}

fn is_offer(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::LoopShortcut { .. })
}

fn token_count(state: &GameState) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects.get(id).is_some_and(|object| object.is_token))
        .count()
}

impl Drive {
    fn state(&self) -> &GameState {
        self.runner.state()
    }

    fn next_action(&mut self) -> GameAction {
        let state = self.runner.state();
        if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            return GameAction::PassPriority;
        }
        (self.order)(state)
            .or_else(|| (self.policy)(state))
            .unwrap_or_else(|| {
                engine::ai_support::legal_actions(state)
                    .into_iter()
                    .find(|action| !matches!(action, GameAction::PassPriority))
                    .expect("a prompt the declared drive does not answer offers a legal action")
            })
    }

    fn apply(&mut self, action: GameAction) -> Apply {
        reset_loop_detect_cost();
        self.runner
            .act(action.clone())
            .unwrap_or_else(|error| panic!("{action:?} was rejected: {error:?}"));
        Apply {
            cost: loop_detect_cost(),
        }
    }

    /// Drive until `apply()` returns an offer, a recurrence window, or the end of the game.
    fn drive_to_window(&mut self) -> Vec<Apply> {
        let mut applies = Vec::new();
        for _ in 0..BEAT_CAP {
            let action = self.next_action();
            applies.push(self.apply(action));
            let state = self.state();
            if is_offer(state)
                || recurrence_window(state, self.minting)
                || matches!(state.waiting_for, WaitingFor::GameOver { .. })
            {
                return applies;
            }
        }
        panic!("the drive reached no window in {BEAT_CAP} beats");
    }

    /// Declare `count` with no template and accept from every responder.
    fn take(&mut self, count: IterationCount) -> Vec<Apply> {
        self.take_declared(count, None)
    }

    /// Declare `count` with `template` and accept from every responder.
    fn take_declared(
        &mut self,
        count: IterationCount,
        template: Option<DecisionTemplate>,
    ) -> Vec<Apply> {
        let mut applies = vec![self.apply(GameAction::DeclareShortcut { count, template })];
        assert!(
            matches!(
                self.state().waiting_for,
                WaitingFor::RespondToShortcut { .. }
            ),
            "the declaration opens the response window; got {}",
            self.state().waiting_for.variant_name()
        );
        while matches!(
            self.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ) {
            applies.push(self.apply(GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            }));
        }
        applies
    }
}

/// Each board driven through the recurrence windows it passes before its offer, to the window
/// `apply()` returns next, which must be its offer.
fn offered(board: Board) -> Option<(Drive, Vec<Apply>)> {
    let windows = match board {
        Board::A | Board::B => 0,
        // CR 405.5: Animate Dead's leaves trigger and Felidar Guardian blinking the attendant
        // each happen once before the period first recurs, and the first frame with Preston's
        // trigger on top names no span because its last resolution sat deeper than that frame.
        Board::BAttendant | Board::BEnergyAttendant => 3,
    };
    let mut drive = start(board)?;
    let mut applies = drive.drive_to_window();
    for window in 0..windows {
        assert!(
            !is_offer(drive.state()),
            "{board:?}: offered at window {window} of {windows}"
        );
        applies.extend(drive.drive_to_window());
    }
    let state = drive.state();
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::LoopShortcut { proposer, .. }
                if proposer == P0
        ),
        "{board:?}: the window after {windows} recurrence windows is a recorded-period offer to \
         P0; got {} with top {:?}",
        state.waiting_for.variant_name(),
        top_trigger_source(state)
    );
    match board {
        // CR 603.6a + CR 733.2a: Altar of the Brood also triggers for Abdel Adrian's Soldier. The
        // period is offered at the window where Abdel Adrian's trigger, whose resolution asks the
        // cycle's optional exile, is back on top, named by that trigger's return to the top.
        Board::A => {
            assert_eq!(
                engine::game::play_trace_view(state)
                    .and_then(|view| view.offered)
                    .map(|span| span.cause),
                Some(NamingCause::TriggerTop),
                "A: the offered span is the one a trigger's return to the top named"
            );
            assert_eq!(
                top_trigger_source(state),
                Some(drive.minting),
                "A: the offer stands at the window where the minting trigger is on top"
            );
            // CR 603.6a + CR 701.17a: Altar of the Brood mills each opponent once per permanent
            // entering, the Soldier included: five entries from twelve cards.
            assert_eq!(
                state
                    .players
                    .iter()
                    .skip(1)
                    .map(|player| player.library.len())
                    .collect::<Vec<_>>(),
                [7, 7, 7],
                "A: each opponent's library at the offer"
            );
        }
        Board::BAttendant | Board::BEnergyAttendant => {}
        Board::B => assert_eq!(
            top_trigger_source(state),
            Some(drive.minting),
            "B: the offer stands at the window where the minting trigger is on top"
        ),
    }
    Some((drive, applies))
}

fn offer_cost(board: Board, applies: &[Apply]) -> LoopDetectCost {
    let cost = applies.last().expect("the offer apply").cost;
    assert_eq!(
        cost.object_growth_calls, 1,
        "{board:?}: the production producer minted the offer on this apply"
    );
    cost
}

/// CR 733.2a + CR 733.2b + CR 733.2c: each board is offered at its first recurrence window, and
/// taking a fixed count replays the period.
#[test]
fn a_trigger_driven_period_is_offered_at_its_first_recurrence_window_and_taken() {
    for board in BOARDS {
        let Some((mut drive, applies)) = offered(board) else {
            return;
        };
        offer_cost(board, &applies);
        let (tokens, libraries): (usize, Vec<usize>) = (
            token_count(drive.state()),
            drive
                .state()
                .players
                .iter()
                .map(|player| player.library.len())
                .collect(),
        );
        drive.take(IterationCount::Fixed(3));
        let state = drive.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "{board:?}: the take ends at priority; got {}",
            state.waiting_for.variant_name()
        );
        assert!(
            token_count(state) > tokens,
            "{board:?}: the take minted tokens ({tokens} -> {})",
            token_count(state)
        );
        for (seat, player) in state.players.iter().enumerate().skip(1) {
            assert!(
                player.library.len() < libraries[seat],
                "{board:?}: seat {seat}'s library was milled by the take"
            );
        }
    }

    let restored = serde_json::from_value::<PersistedGameState>(
        serde_json::to_value(crate::combo_infinite_pile::offer_state())
            .expect("the live offer encodes"),
    )
    .expect("the live offer decodes")
    .into_game_state()
    .expect("the live offer restores");
    assert!(
        matches!(restored.waiting_for, WaitingFor::LoopShortcut { .. }),
        "live control: a priority-driven recorded-period offer restores as one"
    );
}

/// The names of the sources of the stack entries beneath the top one.
fn sources_beneath_top(state: &GameState) -> Vec<String> {
    state
        .stack
        .iter()
        .take(state.stack.len().saturating_sub(1))
        .map(|entry| {
            state
                .objects
                .get(&entry.source_id)
                .map_or_else(String::new, |object| object.name.clone())
        })
        .collect()
}

fn all_altar_triggers(sources: &[String]) -> bool {
    sources.iter().all(|name| name == "Altar of the Brood")
}

/// CR 603.3b + CR 733.2a + CR 733.2c: under identity ordering Board A's Altar of the Brood
/// triggers accumulate beneath the recurrence, and the period is offered and taken.
#[test]
fn an_accumulating_stack_beneath_the_recurrence_is_offered_and_taken() {
    let Some(mut drive) = start_ordered(Board::A, identity_order) else {
        return;
    };
    let mut offer_apply = None;
    for _ in 0..BEAT_CAP {
        let action = drive.next_action();
        let apply = drive.apply(action);
        if is_offer(drive.state()) {
            offer_apply = Some(apply);
            break;
        }
        if matches!(drive.state().waiting_for, WaitingFor::GameOver { .. }) {
            break;
        }
    }
    let offer_apply =
        offer_apply.expect("identity-ordered Board A is offered before the game ends");
    let state = drive.state();
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::LoopShortcut { proposer, .. }
                if proposer == P0
        ),
        "the offer is a recorded-period offer to P0"
    );
    assert_eq!(offer_apply.cost.object_growth_calls, 1);
    let beneath = sources_beneath_top(state);
    assert!(
        !beneath.is_empty() && all_altar_triggers(&beneath),
        "reach guard: Altar of the Brood triggers accumulate beneath the recurrence; {beneath:?}"
    );
    let tokens = token_count(state);
    let libraries: Vec<usize> = state
        .players
        .iter()
        .map(|player| player.library.len())
        .collect();

    drive.take(IterationCount::Fixed(3));
    let state = drive.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the take ends at priority; got {}",
        state.waiting_for.variant_name()
    );
    assert_eq!(token_count(state), tokens + 3);
    for (seat, player) in state.players.iter().enumerate().skip(1) {
        assert_eq!(
            player.library.len(),
            libraries[seat],
            "seat {seat}'s mills wait beneath the recurrence"
        );
    }
    let after = sources_beneath_top(state);
    assert!(
        after.len() > beneath.len() && all_altar_triggers(&after),
        "the take left more Altar of the Brood triggers beneath the recurrence; {after:?}"
    );
    assert!(
        engine::game::play_trace_view(state).is_none_or(|view| view.offered.is_none()),
        "the take leaves no offer standing in the trace"
    );
}

/// CR 603.6a + CR 608.1 + CR 733.2a: Board A is offered at the window where Abdel Adrian's trigger
/// is back on top, for the period its base offer performs.
#[test]
fn board_a_is_offered_at_abdels_recurrence_for_its_base_period() {
    let Some((drive, _)) = offered(Board::A) else {
        return;
    };
    let performed = engine::game::period_confirm::performed_for_tests(drive.state())
        .expect("reach: the offer names its span")
        .expect("the offered period replays");
    assert!(
        crate::loop_period_performs::same_up_to_rotation(
            &performed,
            &crate::loop_period_performs::BOARD_A_PERIOD
        ),
        "{performed:?}"
    );
}

/// CR 603.3d + CR 733.2a: Board B is offered at the window where Preston's trigger is back on top,
/// for the cycle it performed, and the offer asks the cycle's announced targets.
#[test]
fn board_b_is_offered_at_its_base_window_with_its_target_answers() {
    let Some((drive, _)) = offered(Board::B) else {
        return;
    };
    let state = drive.state();
    assert_eq!(
        engine::game::play_trace_view(state)
            .and_then(|view| view.offered)
            .map(|span| span.cause),
        Some(NamingCause::TriggerTop)
    );
    assert_eq!(
        engine::game::period_confirm::performed_for_tests(state),
        Some(Ok(vec![
            "Preston, the Vanisher".to_string(),
            "Altar of the Brood".to_string(),
            "Felidar Guardian".to_string(),
            "Altar of the Brood".to_string(),
            "Felidar Guardian".to_string(),
        ])),
        "one replayed cycle resolves Preston's trigger, then each Illusion's"
    );
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        unreachable!("offered() asserted the offer");
    };
    assert!(
        schema
            .points
            .iter()
            .any(|point| point.slot.point == ChoicePoint::AnnouncedTarget),
        "{:?}",
        schema.points
    );
}

/// The AI's candidates at Board A's offer, which names no winner and states no take of its own,
/// are the declare at the offered count beside the decline (CR 733.2a).
#[test]
fn the_ai_is_shown_a_trigger_driven_offer_naming_no_winner_at_its_offered_count() {
    let Some((drive, _)) = offered(Board::A) else {
        return;
    };
    let state = drive.state();
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::LoopShortcut {
                predicted_winner: None,
                ..
            }
        ),
        "reach: the offer names no winner"
    );
    let expected = vec![
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(1000),
            template: None,
        },
        GameAction::DeclineShortcut,
    ];
    assert_eq!(
        engine::ai_support::candidate_actions(state)
            .into_iter()
            .map(|candidate| candidate.action)
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(engine::ai_support::legal_actions(state), expected);
}

/// Each apply evaluates the loop shortcut at most once, through the take and on to the next window
/// whose cover the producer asks.
#[test]
fn each_apply_evaluates_the_loop_shortcut_at_most_once() {
    for board in BOARDS {
        let Some((mut drive, mut applies)) = offered(board) else {
            return;
        };
        applies.extend(drive.take(IterationCount::Fixed(3)));
        let next = loop {
            let action = drive.next_action();
            let apply = drive.apply(action);
            let asked = apply.cost.object_growth_calls > 0;
            applies.push(apply);
            if asked {
                break applies.last().expect("just pushed").cost;
            }
            assert!(
                applies.len() < BEAT_CAP,
                "{board:?}: no later window asked the producer"
            );
        };
        assert_eq!(
            next.object_growth_calls, 1,
            "{board:?}: the post-take window asks the producer once"
        );
        if let Board::A = board {
            assert!(
                is_offer(drive.state()),
                "Board A: the post-take window is offered again; got {}",
                drive.state().waiting_for.variant_name()
            );
        }
        for (index, apply) in applies.iter().enumerate() {
            assert!(
                apply.cost.object_growth_calls <= 1,
                "{board:?}: apply {index} evaluated the shortcut more than once; {:?}",
                apply.cost
            );
        }
    }
}

/// CR 603.7 + CR 607.2a + CR 400.7 + CR 608.2c: Abdel Adrian enters and leaves each repetition of
/// Board A, so a repetition installs and fires a delayed trigger, links and releases exiled cards,
/// captures last known information and publishes the cards it exiled as a tracked set; its slice
/// re-applied onto its own start frame refuses nothing and rebuilds those carriers as the
/// repetition left them.
#[test]
fn a_board_a_repetition_slice_rebuilds_its_trigger_and_lki_carriers() {
    use engine::analysis::repetition_delta::slice_between;
    use engine::game::perf_counters::{arm_repetition_capture, take_repetition_captures};
    use engine::game::period_batch::{apply_slice, PerformEveryRepetition};
    use engine::types::resolved_commands::{
        ResolvedLedgerEdit, ResolvedRulesCommand, ResolvedTriggerCollection, TriggerQueueWithdrawal,
    };
    let Some((mut drive, _)) = offered(Board::A) else {
        return;
    };
    take_repetition_captures();
    arm_repetition_capture();
    {
        let _every = PerformEveryRepetition::enter();
        drive.take(IterationCount::Fixed(2));
    }
    let captures = take_repetition_captures();
    let capture = captures.first().expect("a captured repetition");
    let slice = slice_between(&capture.start, &capture.end).expect("one turn");
    let mut replayed = capture.start.clone();
    assert_eq!(apply_slice(&mut replayed, &slice), Ok(()));
    let live = &capture.end;
    let commands: Vec<_> = slice
        .entries
        .iter()
        .filter_map(|e| e.command.as_ref())
        .collect();
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, ResolvedRulesCommand::DelayedTriggerInstall(_))),
        "reach: the repetition installs a delayed trigger"
    );
    assert!(
        commands.iter().any(|c| matches!(
            c,
            ResolvedRulesCommand::TriggerCollection(command)
                if matches!(command.collection, ResolvedTriggerCollection::Withdraw(TriggerQueueWithdrawal::Delayed(_)))
        )),
        "reach: the repetition's delayed trigger fires"
    );
    assert!(
        commands.iter().any(|c| matches!(
            c,
            ResolvedRulesCommand::LedgerEdit(command)
                if matches!(command.edit, ResolvedLedgerEdit::TrackedSet { .. })
        )),
        "reach: Abdel Adrian's exile publishes the exiled-this-way set"
    );
    assert_eq!(replayed.tracked_object_sets, live.tracked_object_sets);
    assert_eq!(
        replayed.tracked_set_member_causes,
        live.tracked_set_member_causes
    );
    assert_eq!(
        replayed.tracked_set_member_origins,
        live.tracked_set_member_origins
    );
    assert_eq!(
        replayed.tracked_set_participants,
        live.tracked_set_participants
    );
    assert_eq!(replayed.next_tracked_set_id, live.next_tracked_set_id);
    assert_eq!(replayed.delayed_triggers, live.delayed_triggers);
    assert_eq!(replayed.linked_exile_lki, live.linked_exile_lki);
    assert_eq!(replayed.deferred_triggers, live.deferred_triggers);
    assert_eq!(replayed.lki_cache, live.lki_cache);
    assert_eq!(replayed.lki_by_incarnation, live.lki_by_incarnation);
    assert_eq!(replayed.lki_copiable_values, live.lki_copiable_values);
    assert_eq!(
        replayed.lki_copiable_values_by_incarnation,
        live.lki_copiable_values_by_incarnation
    );
}

/// Offers `board` and takes it at `n`, metering only the take.
fn metered_take(board: Board, n: u32) -> GameState {
    let (mut drive, _) = offered(board).expect("the board builds from the card fixture");
    engine::game::perf_counters::reset();
    drive.take(IterationCount::Fixed(n));
    drive.state().clone()
}

/// Board A's take: its per-cycle history work does not grow with its count.
#[test]
fn trigger_driven_take_history_work_is_flat_per_cycle_a() {
    use crate::loop_shortcut::{
        assert_take_history_work_is_flat, TakeHistoryMap, TakeHistoryVector,
    };

    assert_take_history_work_is_flat(
        32,
        &[
            TakeHistoryVector::JournalEntries,
            TakeHistoryVector::BattlefieldEntries,
        ],
        &[
            TakeHistoryMap::AbilityResolutions,
            TakeHistoryMap::TrackedObjectSets,
            TakeHistoryMap::TrackedSetMemberCauses,
        ],
        |n| metered_take(Board::A, n),
    );
}

/// Board B's take: its per-cycle history work does not grow with its count.
#[test]
fn trigger_driven_take_history_work_is_flat_per_cycle_b() {
    use crate::loop_shortcut::{
        assert_take_history_work_is_flat, TakeHistoryMap, TakeHistoryVector,
    };

    assert_take_history_work_is_flat(
        32,
        &[
            TakeHistoryVector::JournalEntries,
            TakeHistoryVector::BattlefieldEntries,
        ],
        &[TakeHistoryMap::AbilityResolutions],
        |n| metered_take(Board::B, n),
    );
}

/// Synthetic Soul's Attendant analog that gives energy instead of life, so a replayed cycle moves
/// an energy total the edit authority still checks. No printed card exhibits the shape: the test
/// needs a "may" that every drive records, as Soul's Attendant's, whose taking moves energy
/// itself, so the period keeps the same triggers. The nearest printed card is Soul's Attendant
/// ("Whenever another creature enters, you may gain 1 life."); a printed energy source such as
/// Sphinx of the Revelation ("Whenever you gain life, you get that many {E} (energy counters).")
/// would add a trigger to every recorded cycle.
const ENERGY_ATTENDANT: &str = "Whenever another creature enters, you may get {E}.";

/// The attendant beside Board B.
#[derive(Debug, Clone, Copy)]
enum Attendant {
    /// Soul's Attendant: "Whenever another creature enters, you may gain 1 life."
    Souls,
    /// [`ENERGY_ATTENDANT`].
    Energy,
}

/// Board B with an attendant on P0's battlefield. Its "may" gains life (Soul's Attendant) or
/// energy and never drives the recurrence.
fn build_board_b_with_attendant(
    kind: Attendant,
) -> Option<(
    crate::loop_period_trigger_driven_arming::PrestonBoard,
    ObjectId,
)> {
    use engine::game::scenario::GameScenario;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::mana::{ManaType, ManaUnit};
    use engine::types::phase::Phase;
    use engine::types::player::PlayerId;

    let db = crate::support::shared_card_db()?;
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let preston = scenario.add_real_card(P0, "Preston, the Vanisher", Zone::Battlefield, db);
    let altar = scenario.add_real_card(P0, "Altar of the Brood", Zone::Battlefield, db);
    let attendant = match kind {
        Attendant::Souls => scenario.add_real_card(P0, "Soul's Attendant", Zone::Battlefield, db),
        Attendant::Energy => scenario
            .add_creature_from_oracle(P0, "Energy Attendant", 1, 1, ENERGY_ATTENDANT)
            .id(),
    };
    let felidar = scenario.add_real_card(P0, "Felidar Guardian", Zone::Graveyard, db);
    let animate_dead = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    }
    for seat in (0..4).map(PlayerId) {
        for _ in 0..40 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    Some((
        crate::loop_period_trigger_driven_arming::PrestonBoard {
            runner,
            felidar,
            animate_dead,
            preston,
            altar,
        },
        attendant,
    ))
}

/// The offer standing in `state` declared with every published point pinned the way its confirmed
/// period answered it, except each "may" `flip` names, which is answered the other way.
pub(crate) fn recorded_declaration(
    state: &GameState,
    flip: impl Fn(&DecisionSlot) -> bool,
) -> DecisionTemplate {
    let WaitingFor::LoopShortcut {
        proposer,
        schema,
        period,
        ..
    } = &state.waiting_for
    else {
        panic!("an offer stands");
    };
    let decisions: Vec<PinnedDecision> = schema
        .points
        .iter()
        .map(|point| {
            let recorded = period
                .choices()
                .iter()
                .find(|pin| pin.slot() == &point.slot)
                .expect("every published point is a recorded answer")
                .clone();
            match recorded {
                PinnedDecision::MayChoice { slot, take } if flip(&slot) => {
                    let take = match take {
                        MayChoiceOption::Take => MayChoiceOption::Decline,
                        MayChoiceOption::Decline => MayChoiceOption::Take,
                    };
                    PinnedDecision::MayChoice { slot, take }
                }
                // CR 400.7: the declaration names each target at its live incarnation.
                PinnedDecision::Targets { slot, targets } => PinnedDecision::Targets {
                    slot,
                    targets: targets
                        .into_iter()
                        .map(|pin| match pin {
                            TargetPin::ByIdentity(YieldTarget::ThisObject {
                                source_id,
                                trigger_description,
                                ..
                            }) => TargetPin::ByIdentity(YieldTarget::ThisObject {
                                source_id,
                                incarnation: None,
                                trigger_description,
                            }),
                            other => other,
                        })
                        .collect(),
                },
                other => other,
            }
        })
        .collect();
    DecisionTemplate {
        owner: *proposer,
        key: engine::analysis::decision_template::DecisionGroupKey::from_sources(
            &decisions
                .iter()
                .map(|pin| pin.slot().source.clone())
                .collect::<Vec<_>>(),
            engine::analysis::decision_template::DecisionKind::LoopChoice,
        ),
        decisions,
        replay: engine::analysis::decision_template::ReplayMode::Static,
    }
}

/// CR 733.2a + CR 603.5: on `board`'s recorded-period offer, a declaration answering a "may"
/// `flip` names otherwise than the confirmed period did is refused into the manual-play handback,
/// and the declaration of the recorded answers is admitted and taken. `taken` is asserted of the
/// state after the take.
fn assert_the_declared_may_answer_must_be_the_recorded_one(
    board: Board,
    flip: impl Fn(&GameState, &DecisionSlot) -> bool,
    taken: impl Fn(&GameState, &GameState),
) {
    const COUNT: u32 = 3;
    let Some((mut drive, _)) = offered(board) else {
        return;
    };
    let offer = drive.state().clone();
    let WaitingFor::LoopShortcut {
        proposer,
        schema,
        certificate,
        declaration,
        period,
        ..
    } = &offer.waiting_for
    else {
        unreachable!("offered() asserted the offer");
    };
    let flipped: Vec<&PinnedDecision> = period
        .choices()
        .iter()
        .filter(|pin| matches!(pin, PinnedDecision::MayChoice { slot, take: MayChoiceOption::Take } if flip(&offer, slot)))
        .collect();
    assert!(
        !flipped.is_empty(),
        "{board:?}: reach guard: the period recorded a taken \"may\" the row flips; {:?}",
        period.choices()
    );
    let declined = recorded_declaration(&offer, |slot| flip(&offer, slot));
    let recorded = recorded_declaration(&offer, |_| false);
    let conforms = |template: &DecisionTemplate, recorded: Option<&[PinnedDecision]>| {
        declaration_conforms(
            schema,
            template,
            COUNT,
            AimContext {
                proposer: *proposer,
                per_cycle: certificate.per_cycle.as_ref(),
                published: declaration.as_ref(),
            },
            recorded,
            &offer,
        )
    };
    assert!(
        conforms(&declined, None),
        "{board:?}: reach guard: the declined declaration answers every published point legally"
    );
    assert!(
        !conforms(&declined, period.recorded_answers()),
        "{board:?}: the shared authority refuses an answer the confirmed period did not record"
    );
    assert!(
        conforms(&recorded, period.recorded_answers()),
        "{board:?}: the shared authority admits the confirmed period's own answers"
    );
    assert_eq!(
        validate_recorded_answers(&declined, period.choices(), COUNT, None, &offer),
        Err(PinValidation::DivergesFromRecordedPeriod {
            slot: flipped[0].slot().clone()
        }),
        "{board:?}: the refusal names the slot answered otherwise than the period"
    );
    assert_eq!(
        validate_recorded_answers(&recorded, period.choices(), COUNT, None, &offer),
        Ok(())
    );

    let mut refused = GameRunner::from_state(offer.clone());
    refused
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(COUNT),
            template: Some(declined),
        })
        .expect("a refused declaration hands back rather than erroring");
    assert!(
        matches!(refused.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "{board:?}: the declined declaration is handed back to manual play; got {}",
        refused.state().waiting_for.variant_name()
    );
    assert_eq!(
        token_count(refused.state()),
        token_count(&offer),
        "{board:?}: nothing was taken"
    );

    drive.take_declared(IterationCount::Fixed(COUNT), Some(recorded));
    let state = drive.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{board:?}: the recorded declaration is taken and ends at priority; got {}",
        state.waiting_for.variant_name()
    );
    assert!(
        token_count(state) > token_count(&offer),
        "{board:?}: the take replayed the period"
    );
    taken(&offer, state);
}

/// CR 733.2a + CR 603.5: Felidar Guardian's "you may exile another target permanent you control"
/// drives Board B's recurrence; declaring it declined is refused, declaring it taken is admitted.
#[test]
fn a_declared_recurrence_may_must_be_the_confirmed_periods_answer() {
    assert_the_declared_may_answer_must_be_the_recorded_one(
        Board::B,
        |_, slot| slot.point == ChoicePoint::MayGate,
        |_, _| {},
    );
}

/// CR 733.2a + CR 603.5: Soul's Attendant's "you may gain 1 life" does not drive the recurrence;
/// declaring it declined is still refused, and the take of the recorded answer gains the life.
#[test]
fn a_declared_optional_may_outside_the_recurrence_must_be_the_confirmed_periods_answer() {
    let attendant_slot = |state: &GameState, slot: &DecisionSlot| {
        slot.point == ChoicePoint::MayGate && asked_of_attendant(state, slot)
    };
    assert_the_declared_may_answer_must_be_the_recorded_one(
        Board::BAttendant,
        attendant_slot,
        |offer, state| {
            assert!(
                state.players[0].life > offer.players[0].life,
                "the take replayed Soul's Attendant's recorded life gain ({} -> {})",
                offer.players[0].life,
                state.players[0].life
            );
        },
    );
}

/// CR 733.2a/c: a live recorded-period declaration is taken through the public Declare/Respond
/// actions. The control commits every recorded attendant gain. With P0's life one cycle's gains
/// short of `i32::MAX`, the first replayed cycle lands the total on the cap and every later cycle's
/// gains are held there, yet each cycle comes round and every Accept is accepted: the total ends at
/// `i32::MAX` and the gained counter moves by every recorded gain (CR 119.3). With the per-turn
/// gain counter one cycle's gains short of `u32::MAX`, every cycle commits its gains and the
/// counter saturates. The life seed is applied after the offer is built, so the offer's capacity
/// was computed at ordinary life.
#[test]
fn public_recorded_period_replay_holds_life_at_the_cap() {
    const COUNT: u32 = 3;
    let (mut control, _) = offered(Board::BAttendant)
        .expect("the real Board B fixture must produce its recorded-period offer");
    let control_offer = control.state().clone();
    assert!(
        matches!(
            &control_offer.waiting_for,
            WaitingFor::LoopShortcut {
                proposer,
                period,
                ..
            } if *proposer == P0 && !period.is_empty()
        ),
        "reach guard: the offer is a nonempty recorded period owned by P0"
    );
    let recorded = recorded_declaration(&control_offer, |_| false);
    // Soul's Attendant: each "may" the period recorded as taken gains 1 life per repetition.
    let takes = u32::try_from(
        attendant_answers(&control_offer)
            .iter()
            .filter(|(_, take)| *take == MayChoiceOption::Take)
            .count(),
    )
    .expect("the period's takes fit a u32");
    assert!(takes > 0, "reach guard: the period takes an attendant gain");
    let gains = takes * COUNT;
    let control_life = control.state().players[0].life;
    let before_control = take_cost_snapshot();
    control.take_declared(IterationCount::Fixed(COUNT), Some(recorded));
    let control_drive = take_cost_snapshot().since(before_control);
    assert!(
        control_drive.drive_snapshots > 0,
        "reach guard: public DeclareShortcut/RespondToShortcut took a real Replay drive"
    );
    assert_eq!(
        i64::from(control.state().players[0].life) - i64::from(control_life),
        i64::from(gains),
        "the representable Replay committed each recorded attendant gain once in each cycle"
    );
    assert!(matches!(
        control.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    // (row, seed applied after the offer)
    type Seed = fn(&mut GameState, u32);
    let rows: [(&str, Seed); 2] = [
        ("life one cycle below the cap", |state, takes| {
            state.players[0].life = i32::MAX - i32::try_from(takes).expect("takes fit an i32");
        }),
        ("gained counter one cycle below u32::MAX", |state, takes| {
            state.players[0].life_gained_this_turn = u32::MAX - takes;
        }),
    ];
    for (row, seed) in rows {
        let (mut hostile, _) = offered(Board::BAttendant)
            .expect("the real Board B fixture must produce its recorded-period offer");
        assert!(
            matches!(
                &hostile.state().waiting_for,
                WaitingFor::LoopShortcut {
                    period,
                    ..
                } if !period.is_empty()
            ),
            "{row}: reach guard: the case begins from the real Replay offer"
        );
        seed(hostile.runner.state_mut(), takes);
        let life_before = hostile.state().players[0].life;
        let gained_before = hostile.state().players[0].life_gained_this_turn;
        let hostile_recorded = recorded_declaration(hostile.state(), |_| false);
        let before_hostile = take_cost_snapshot();
        hostile
            .runner
            .act(GameAction::DeclareShortcut {
                count: IterationCount::Fixed(COUNT),
                template: Some(hostile_recorded),
            })
            .expect("a valid recorded declaration opens the response window");
        for _ in 0..4 {
            if !matches!(
                hostile.state().waiting_for,
                WaitingFor::RespondToShortcut { .. }
            ) {
                break;
            }
            hostile
                .runner
                .act(GameAction::RespondToShortcut {
                    response: ShortcutResponse::Accept,
                })
                .unwrap_or_else(|error| {
                    panic!("{row}: every public Accept is accepted: {error:?}")
                });
        }
        let hostile_drive = take_cost_snapshot().since(before_hostile);
        assert!(
            hostile_drive.drive_snapshots > 0,
            "{row}: reach guard: the public response entered the real Replay drive"
        );
        let player = &hostile.state().players[0];
        let expected_life =
            i32::try_from((i64::from(life_before) + i64::from(gains)).min(i64::from(i32::MAX)))
                .expect("the capped total fits an i32");
        assert_eq!(
            player.life, expected_life,
            "{row}: the total moves by every recorded gain up to the cap"
        );
        assert_eq!(
            player.life_gained_this_turn,
            gained_before.saturating_add(gains),
            "{row}: the gained counter counts every recorded gain"
        );
        assert!(
            matches!(hostile.state().waiting_for, WaitingFor::Priority { .. }),
            "{row}: got {}",
            hostile.state().waiting_for.variant_name()
        );
    }
}

/// The recorded-period Replay with the energy attendant. The control commits every
/// recorded attendant energy gain once in each cycle. With the energy total three cycles' gains
/// short of its limit (the exact row), every Accept action is accepted and the total lands exactly
/// on `u32::MAX`. With the energy total one cycle's gains short before the declaration (the
/// declaration-refusal row), the second cycle overflows, so the declaration is refused before any
/// response window opens and performs nothing; the one count that fits is still taken. With the
/// declaration made while energy leaves room for the count and the energy total set one cycle's
/// gains short during the response window (the hostile response row), the first replayed cycle fits
/// exactly and the next one rejects the final Accept action and restores that action's entire entry
/// state. The exact row's last cycle starts where the hostile rows' first cycles start, so the
/// hostile rows' rejections are not their first cycle's.
#[test]
fn public_recorded_period_replay_rejects_later_energy_overflow_atomically() {
    const COUNT: u32 = 3;
    let (mut control, _) = offered(Board::BEnergyAttendant)
        .expect("the real Board B fixture must produce its recorded-period offer");
    let control_offer = control.state().clone();
    assert!(
        matches!(
            &control_offer.waiting_for,
            WaitingFor::LoopShortcut {
                proposer,
                period,
                ..
            } if *proposer == P0 && !period.is_empty()
        ),
        "reach guard: the offer is a nonempty recorded period owned by P0"
    );
    let recorded = recorded_declaration(&control_offer, |_| false);
    // Energy Attendant: each "may" the period recorded as taken gets {E} once per repetition.
    let takes = u32::try_from(
        attendant_answers(&control_offer)
            .iter()
            .filter(|(_, take)| *take == MayChoiceOption::Take)
            .count(),
    )
    .expect("the period's takes fit a u32");
    assert!(takes > 0, "reach guard: the period takes an attendant gain");
    let control_energy = control.state().players[0].energy;
    let before_control = take_cost_snapshot();
    control.take_declared(IterationCount::Fixed(COUNT), Some(recorded));
    let control_drive = take_cost_snapshot().since(before_control);
    assert!(
        control_drive.drive_snapshots > 0,
        "reach guard: public DeclareShortcut/RespondToShortcut took a real Replay drive"
    );
    assert_eq!(
        control.state().players[0].energy - control_energy,
        takes * COUNT,
        "the representable Replay committed each recorded attendant energy gain once in each cycle"
    );

    let (mut exact, _) = offered(Board::BEnergyAttendant)
        .expect("the real Board B fixture must produce its recorded-period offer");
    exact.runner.state_mut().players[0].energy = u32::MAX - takes * COUNT;
    let exact_recorded = recorded_declaration(exact.state(), |_| false);
    let before_exact = take_cost_snapshot();
    exact
        .runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(COUNT),
            template: Some(exact_recorded),
        })
        .expect("a valid recorded declaration opens the response window");
    for _ in 0..4 {
        if !matches!(
            exact.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ) {
            break;
        }
        exact
            .runner
            .act(GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            })
            .expect("every public Accept of the Replay that lands on the limit is accepted");
    }
    let exact_drive = take_cost_snapshot().since(before_exact);
    assert!(
        exact_drive.drive_snapshots > 0,
        "reach guard: the public response entered the real Replay drive"
    );
    assert!(
        !matches!(
            exact.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ),
        "the exact landing leaves no response window, got {}",
        exact.state().waiting_for.variant_name()
    );
    assert_eq!(
        exact.state().players[0].energy,
        u32::MAX,
        "a Replay whose last cycle lands exactly on the limit commits every gain"
    );

    let (mut hostile_response, _) = offered(Board::BEnergyAttendant)
        .expect("the real Board B fixture must produce its recorded-period offer");
    let hostile_response_recorded = recorded_declaration(hostile_response.state(), |_| false);
    hostile_response
        .runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(COUNT),
            template: Some(hostile_response_recorded),
        })
        .expect("a valid recorded declaration opens the response window");
    assert!(
        matches!(
            hostile_response.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ),
        "reach guard: declaration while energy leaves room opened the response window"
    );
    hostile_response.runner.state_mut().players[0].energy = u32::MAX - takes;
    let before_hostile_response = take_cost_snapshot();
    let mut rejected_after_progress = false;
    for _ in 0..4 {
        if !matches!(
            hostile_response.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ) {
            break;
        }
        let entry = hostile_response.state().clone();
        match hostile_response.runner.act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        }) {
            Ok(_) => {}
            Err(engine::game::engine::EngineError::LifeChangeUnrepresentable { player }) => {
                assert_eq!(player, P0, "the attendant's overflowing energy is rejected");
                assert_eq!(
                    hostile_response.state(),
                    &entry,
                    "the failing public Accept restores its complete entry state, including the response window"
                );
                let hostile_drive = take_cost_snapshot().since(before_hostile_response);
                assert!(
                    hostile_drive.drive_snapshots > 0,
                    "reach guard: the public response entered the real Replay drive"
                );
                rejected_after_progress = true;
                break;
            }
            Err(error) => panic!("expected typed energy rejection, got {error:?}"),
        }
    }
    assert!(
        rejected_after_progress,
        "the later-cycle energy overflow must reject after an earlier cycle fit"
    );

    let (mut hostile_declaration, _) = offered(Board::BEnergyAttendant)
        .expect("the real Board B fixture must produce its recorded-period offer");
    hostile_declaration.runner.state_mut().players[0].energy = u32::MAX - takes;
    let hostile_declaration_recorded = recorded_declaration(hostile_declaration.state(), |_| false);
    let entry = hostile_declaration.state().clone();
    hostile_declaration
        .runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(COUNT),
            template: Some(hostile_declaration_recorded),
        })
        .expect("a refused declaration is handed back, not an error");
    assert!(
        matches!(
            hostile_declaration.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "the second cycle's energy overflows, so the declaration is refused before any response \
         window, got {}",
        hostile_declaration.state().waiting_for.variant_name()
    );
    assert_eq!(
        hostile_declaration.state().players[0].energy,
        entry.players[0].energy,
        "the refused declaration performed nothing"
    );

    // The count the energy reserve can take is still taken, and lands exactly on the limit.
    let (mut fits, _) = offered(Board::BEnergyAttendant)
        .expect("the real Board B fixture must produce its recorded-period offer");
    fits.runner.state_mut().players[0].energy = u32::MAX - takes;
    let fits_recorded = recorded_declaration(fits.state(), |_| false);
    fits.take_declared(IterationCount::Fixed(1), Some(fits_recorded));
    assert_eq!(fits.state().players[0].energy, u32::MAX);
}

/// CR 733.2a + CR 603.5: the recorded offer `drive` stands on states each "may" as fixed. A
/// response pinning one is refused and the offer stands; a response pinning none declares the
/// confirmed period's own answers, and its take replays the period.
fn assert_recorded_mays_are_fixed_at_the_interaction_ingress(mut drive: Drive) {
    use engine::game::interaction::{resolve_interaction_response, submit_interaction};
    use engine::types::interaction::{
        InteractionReasonCode, InteractionResponse, InteractionShortcutDecision,
        InteractionShortcutPin, InteractionShortcutPointKind, InteractionSubmission,
    };

    let WaitingFor::LoopShortcut { period, .. } = &drive.state().waiting_for else {
        panic!("an offer stands");
    };
    let recorded_mays: Vec<PinnedDecision> = period
        .choices()
        .iter()
        .filter(|pin| matches!(pin, PinnedDecision::MayChoice { .. }))
        .cloned()
        .collect();
    let (offer, view) = published_to_p0(drive.state());
    let (opportunity, points) =
        shortcut_schema(&view).expect("reach guard: the offer is published as a shortcut schema");
    let mays: Vec<_> = points
        .iter()
        .filter(|point| point.kind == InteractionShortcutPointKind::MayChoice)
        .collect();
    assert_eq!(
        mays.len(),
        recorded_mays.len(),
        "reach guard: every recorded \"may\" is a published point"
    );
    assert!(
        !mays.is_empty(),
        "reach guard: the period recorded a \"may\""
    );
    for may in &mays {
        assert!(
            may.read_only && may.candidate_ids.is_empty() && (may.min, may.max) == (0, 0),
            "a recorded offer's \"may\" offers no answer; got read_only={} candidates={} min={} \
             max={}",
            may.read_only,
            may.candidate_ids.len(),
            may.min,
            may.max
        );
    }

    // One pin per answerable point, each by its only candidate.
    let answerable: Vec<InteractionShortcutPin> = points
        .iter()
        .filter(|point| !point.read_only)
        .map(|point| InteractionShortcutPin {
            group: point.group,
            choice_ids: vec![point.candidate_ids[0].clone()],
            amounts: Vec::new(),
        })
        .collect();
    assert!(
        !answerable.is_empty(),
        "reach guard: the response reaches the pin decoder"
    );
    let submission = |pins: Vec<InteractionShortcutPin>| InteractionSubmission {
        interaction_id: opportunity.interaction_id.clone(),
        response: InteractionResponse::Shortcut {
            decision: InteractionShortcutDecision::Fixed { iterations: 3 },
            pins,
        },
    };

    let mut pinned = answerable.clone();
    pinned.push(InteractionShortcutPin {
        group: mays[0].group,
        choice_ids: vec![answerable[0].choice_ids[0].clone()],
        amounts: Vec::new(),
    });
    let mut refused = offer.clone();
    assert_eq!(
        submit_interaction(&mut refused, P0, submission(pinned))
            .map(|_| ())
            .map_err(|error| error.code),
        Err(InteractionReasonCode::ConstraintUnsatisfied),
        "a response pinning a fixed \"may\" is refused by reason"
    );
    assert!(
        is_offer(&refused),
        "the refused response leaves the offer standing; got {}",
        refused.waiting_for.variant_name()
    );

    let (count, template) = match resolve_interaction_response(&offer, P0, &submission(answerable))
    {
        Ok(GameAction::DeclareShortcut {
            count,
            template: Some(template),
        }) => (count, template),
        other => panic!(
            "a response pinning no \"may\" mints a declaration; got {:?}",
            other.map_err(|error| error.code)
        ),
    };
    for recorded in &recorded_mays {
        assert!(
            template.decisions.contains(recorded),
            "the declaration carries the confirmed period's own \"may\" answers"
        );
    }
    let tokens = token_count(drive.state());
    drive.take_declared(count, Some(template));
    assert!(
        matches!(drive.state().waiting_for, WaitingFor::Priority { .. }),
        "the declaration is taken and ends at priority; got {}",
        drive.state().waiting_for.variant_name()
    );
    assert!(
        token_count(drive.state()) > tokens,
        "the take replayed the period"
    );
}

/// CR 733.2a + CR 603.5: Board B's recorded offer states each "may" as fixed at the interaction
/// ingress.
#[test]
fn a_recorded_offers_may_is_fixed_at_the_interaction_ingress() {
    let Some((drive, _)) = offered(Board::B) else {
        return;
    };
    assert_recorded_mays_are_fixed_at_the_interaction_ingress(drive);
}

/// CR 733.2a + CR 603.5: Soul's Attendant's "you may gain 1 life", outside Board B's
/// recurrence, is stated as the confirmed period's answer at the interaction ingress, and a pin
/// against it is refused.
#[test]
fn a_recorded_may_outside_the_recurrence_is_fixed_at_the_interaction_ingress() {
    let Some((drive, _)) = offered(Board::BAttendant) else {
        return;
    };
    assert!(
        attendant_answers(drive.state())
            .iter()
            .any(|(_, take)| *take == MayChoiceOption::Take),
        "reach guard: the period recorded Soul's Attendant's taken \"may\""
    );
    assert_recorded_mays_are_fixed_at_the_interaction_ingress(drive);
}

/// Whether `slot` names a choice of the attendant beside Board B: Soul's Attendant or the
/// synthetic Energy Attendant ([`ENERGY_ATTENDANT`]).
fn asked_of_attendant(state: &GameState, slot: &DecisionSlot) -> bool {
    match &slot.source {
        YieldTarget::ThisObject { source_id, .. } => {
            state.objects.get(source_id).is_some_and(|object| {
                matches!(
                    object.name.as_str(),
                    "Soul's Attendant" | "Energy Attendant"
                )
            })
        }
        YieldTarget::AllCopies { .. } => false,
    }
}

/// `state` is P0's priority with the tokens and the life `offer` stood at.
fn assert_nothing_was_taken(offer: &GameState, state: &GameState, row: &str) {
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "{row}: handed back to manual play; got {}",
        state.waiting_for.variant_name()
    );
    assert_eq!(token_count(state), token_count(offer), "{row}: tokens");
    assert_eq!(state.players[0].life, offer.players[0].life, "{row}: life");
}

/// `proposed` after every responder accepts.
fn accepted(proposed: GameState) -> GameState {
    let mut runner = GameRunner::from_state(proposed);
    while matches!(
        runner.state().waiting_for,
        WaitingFor::RespondToShortcut { .. }
    ) {
        runner
            .act(GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            })
            .expect("an accept is a legal response");
    }
    runner.state().clone()
}

/// CR 733.2c: a proposal restored from a save is taken only while its declared choices are the
/// ones its recorded period performs. One whose template answers a recorded "may" the other way is
/// handed back with nothing taken, through the persisted codec and through bare serde; the
/// proposal as declared is taken through both, Preston, the Vanisher making one token a
/// repetition and Soul's Attendant's taken "you may gain 1 life" gaining 1 for each take the
/// period recorded.
#[test]
fn a_restored_proposal_is_taken_only_on_its_periods_recorded_answers() {
    use crate::period_confirm_rows::reloaded;
    const COUNT: u32 = 3;
    for board in [Board::B, Board::BAttendant] {
        let Some((drive, _)) = offered(board) else {
            return;
        };
        let offer = drive.state().clone();
        // Soul's Attendant: each "may" the period recorded as taken gains 1 life per repetition.
        let takes = attendant_answers(&offer)
            .iter()
            .filter(|(_, take)| *take == MayChoiceOption::Take)
            .count();
        assert_eq!(
            takes > 0,
            matches!(board, Board::BAttendant),
            "{board:?}: reach guard: only the Attendant board's period takes a gain"
        );
        let life_gained = (COUNT as usize * takes) as i32;
        let recorded = recorded_declaration(&offer, |_| false);
        let flipped = recorded_declaration(&offer, |slot| {
            slot.point == ChoicePoint::MayGate
                && (matches!(board, Board::B) || asked_of_attendant(&offer, slot))
        });
        assert_ne!(
            flipped, recorded,
            "{board:?}: reach guard: a recorded \"may\" is answered the other way"
        );

        let mut runner = GameRunner::from_state(offer.clone());
        runner
            .act(GameAction::DeclareShortcut {
                count: IterationCount::Fixed(COUNT),
                template: Some(recorded),
            })
            .expect("the recorded declaration is admitted");
        let matching = runner.state().clone();
        let mut mismatching = matching.clone();
        let WaitingFor::RespondToShortcut { proposal, .. } = &mut mismatching.waiting_for else {
            panic!(
                "{board:?}: reach guard: the declaration opens the response window; got {}",
                matching.waiting_for.variant_name()
            );
        };
        proposal.template = Some(flipped);

        for restored in reloaded(&matching) {
            let taken = accepted(restored);
            assert!(
                matches!(taken.waiting_for, WaitingFor::Priority { .. }),
                "{board:?}: the take ends at priority; got {}",
                taken.waiting_for.variant_name()
            );
            assert_eq!(
                token_count(&taken),
                token_count(&offer) + COUNT as usize,
                "{board:?}: tokens"
            );
            assert_eq!(
                taken.players[0].life,
                offer.players[0].life + life_gained,
                "{board:?}: life"
            );
        }
        for restored in reloaded(&mismatching) {
            assert_nothing_was_taken(&offer, &accepted(restored), &format!("{board:?}"));
        }
    }
}

/// The two answers a period asking Soul's Attendant twice records, on each board that asks it so.
const ATTENDANT_ANSWERS: [[MayChoiceOption; 2]; 2] = [
    [MayChoiceOption::Take, MayChoiceOption::Decline],
    [MayChoiceOption::Take, MayChoiceOption::Take],
];

/// The answer the standing offer's period recorded at each occurrence of the attendant's "may"
/// ([`asked_of_attendant`]).
fn attendant_answers(offer: &GameState) -> Vec<(u8, MayChoiceOption)> {
    let WaitingFor::LoopShortcut { period, .. } = &offer.waiting_for else {
        panic!("an offer stands");
    };
    period
        .choices()
        .iter()
        .filter_map(|pin| match pin {
            PinnedDecision::MayChoice { slot, take } if asked_of_attendant(offer, slot) => {
                Some((slot.index, *take))
            }
            _ => None,
        })
        .collect()
}

/// Board B with Soul's Attendant, the nontoken Felidar Guardian's enters trigger aimed at Preston,
/// the Vanisher and Soul's Attendant's prompts answered `answers` in turn, driven to its offer: the
/// recorded period asks Soul's Attendant twice, and holds `answers` at its two occurrences.
fn offered_asking_attendant_twice(answers: [MayChoiceOption; 2]) -> Option<Drive> {
    let mut drive = start(Board::BAttendant)?;
    let named = |state: &GameState, id: &ObjectId, name: &str| {
        state
            .objects
            .get(id)
            .is_some_and(|object| object.name == name && !object.is_token)
    };
    let mut board_policy = std::mem::replace(&mut drive.policy, Box::new(|_| None));
    let mut asked = 0;
    drive.policy = Box::new(move |state| match &state.waiting_for {
        WaitingFor::OptionalEffectChoice { source_id, .. }
            if named(state, source_id, "Soul's Attendant") =>
        {
            let accept = answers[asked % answers.len()] == MayChoiceOption::Take;
            asked += 1;
            Some(GameAction::DecideOptionalEffect { accept })
        }
        WaitingFor::TriggerTargetSelection {
            source_id: Some(source),
            ..
        } if named(state, source, "Felidar Guardian") => engine::ai_support::legal_actions(state)
            .into_iter()
            .find(|action| {
                matches!(action, GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(id)),
                } if named(state, id, "Preston, the Vanisher"))
            })
            .or_else(|| board_policy(state)),
        _ => board_policy(state),
    });
    while !is_offer(drive.state()) {
        drive.drive_to_window();
    }
    assert_eq!(
        attendant_answers(drive.state()),
        [(0, answers[1]), (1, answers[0])],
        "reach guard: the period asks Soul's Attendant twice, each its own occurrence"
    );
    Some(drive)
}

/// The standing offer's recorded declaration with Soul's Attendant's two occurrences answered
/// `answers`.
fn declaring_attendant(offer: &GameState, answers: [MayChoiceOption; 2]) -> DecisionTemplate {
    let mut template = recorded_declaration(offer, |_| false);
    for pin in &mut template.decisions {
        if let PinnedDecision::MayChoice { slot, take } = pin {
            if asked_of_attendant(offer, slot) {
                *take = answers[usize::from(slot.index)];
            }
        }
    }
    template
}

/// CR 733.2a + CR 603.5: Soul's Attendant ("Whenever another creature enters, you may gain 1
/// life.") asked twice in a period is two choices, and a declaration names each: one answering
/// either occurrence otherwise than the period did is handed back with nothing taken, and the
/// period's own answers are taken, gaining 1 life for each recorded take in each repetition.
#[test]
fn a_repeated_may_is_declared_per_occurrence() {
    use MayChoiceOption::{Decline, Take};
    const COUNT: u32 = 3;
    for recorded in ATTENDANT_ANSWERS {
        let Some(mut drive) = offered_asking_attendant_twice(recorded) else {
            return;
        };
        let offer = drive.state().clone();
        let period: [MayChoiceOption; 2] = attendant_answers(&offer)
            .iter()
            .map(|(_, take)| *take)
            .collect::<Vec<_>>()
            .try_into()
            .expect("the period asks Soul's Attendant twice");
        for declared in [
            [Take, Take],
            [Take, Decline],
            [Decline, Take],
            [Decline, Decline],
        ] {
            if declared == period {
                continue;
            }
            let mut refused = GameRunner::from_state(offer.clone());
            refused
                .act(GameAction::DeclareShortcut {
                    count: IterationCount::Fixed(COUNT),
                    template: Some(declaring_attendant(&offer, declared)),
                })
                .expect("a refused declaration hands back rather than erroring");
            assert_nothing_was_taken(
                &offer,
                refused.state(),
                &format!("recorded {recorded:?}, declared {declared:?}"),
            );
        }

        drive.take_declared(
            IterationCount::Fixed(COUNT),
            Some(declaring_attendant(&offer, period)),
        );
        let taken = drive.state();
        assert!(
            matches!(taken.waiting_for, WaitingFor::Priority { .. }),
            "{recorded:?}: the take ends at priority; got {}",
            taken.waiting_for.variant_name()
        );
        assert_eq!(
            token_count(taken),
            token_count(&offer) + COUNT as usize,
            "{recorded:?}: tokens"
        );
        let takes = period.iter().filter(|answer| **answer == Take).count();
        assert_eq!(
            taken.players[0].life,
            offer.players[0].life + (COUNT as usize * takes) as i32,
            "{recorded:?}: life"
        );
    }
}

/// CR 733.2a + CR 603.5: a recorded offer whose period asks Soul's Attendant twice is published
/// with each occurrence as its own fixed "may", and the response declares both.
#[test]
fn a_repeated_recorded_may_is_fixed_per_occurrence_at_the_interaction_ingress() {
    for recorded in ATTENDANT_ANSWERS {
        let Some(drive) = offered_asking_attendant_twice(recorded) else {
            return;
        };
        assert_recorded_mays_are_fixed_at_the_interaction_ingress(drive);
    }
}

/// CR 733.2a: two published points on one slot name no single choice, so an offer restored with
/// such points is published to its proposer without a shortcut schema or any choice.
#[test]
fn a_restored_offer_whose_points_share_a_slot_is_not_published() {
    use crate::period_confirm_rows::reloaded;
    use engine::types::interaction::InteractionOpportunityResponse;

    for recorded in ATTENDANT_ANSWERS {
        let Some(drive) = offered_asking_attendant_twice(recorded) else {
            return;
        };
        let offer = drive.state().clone();
        let mut sharing = offer.clone();
        let WaitingFor::LoopShortcut { schema, .. } = &mut sharing.waiting_for else {
            unreachable!("the drive stands on its offer");
        };
        assert!(
            schema
                .points
                .iter()
                .any(|point| point.slot.index > 0 && asked_of_attendant(&offer, &point.slot)),
            "{recorded:?}: reach guard: a published point of Soul's Attendant is a later occurrence"
        );
        for point in &mut schema.points {
            point.slot.index = 0;
        }

        for restored in reloaded(&offer) {
            assert!(
                shortcut_schema(&published_to_p0(&restored).1).is_some(),
                "{recorded:?}: reach guard: the offer as minted is published as a shortcut schema"
            );
        }
        for restored in reloaded(&sharing) {
            let (_, view) = published_to_p0(&restored);
            assert!(
                view.opportunities.iter().all(|opportunity| matches!(
                    &opportunity.response,
                    InteractionOpportunityResponse::ExactChoices { choices } if choices.is_empty()
                )),
                "{recorded:?}: no schema and no choice is published; got {:?}",
                view.opportunities
            );
        }
    }
}

/// The owners of `state`'s saved trigger orders, its persistent templates (CR 603.3b).
fn saved_order_owners(state: &GameState) -> Vec<engine::types::player::PlayerId> {
    state
        .decision_templates
        .iter()
        .filter(|template| template.key.is_persistent())
        .map(|template| template.owner)
        .collect()
}

fn clear_saved_orders() -> GameAction {
    GameAction::SetTriggerOrderTemplate {
        op: engine::types::actions::TriggerOrderTemplateOp::ClearAll,
    }
}

/// CR 603.3b: each of a performed repetition's three ordered batches records its marker's insert
/// and its removal in the repetition's journal slice, so the slice applied to its start
/// reproduces its end's templates.
#[test]
fn a_saved_order_take_records_its_marker_edits_in_each_repetition() {
    use engine::analysis::repetition_delta::slice_between;
    use engine::game::perf_counters::{arm_repetition_capture, take_repetition_captures};
    use engine::game::period_batch::{apply_slice, PerformEveryRepetition};
    use engine::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand};
    let Some((mut drive, _)) = offered(Board::A) else {
        return;
    };
    assert_eq!(saved_order_owners(drive.state()), [P0, P0]);
    take_repetition_captures();
    arm_repetition_capture();
    {
        let _every = PerformEveryRepetition::enter();
        drive.take(IterationCount::Fixed(3));
    }
    let captures = take_repetition_captures();
    let capture = captures.get(1).expect("a second performed repetition");
    let slice = slice_between(&capture.start, &capture.end).expect("one turn's slice");
    let ephemeral = |template: &Option<DecisionTemplate>| {
        template
            .as_ref()
            .map(|template| template.key.is_ephemeral())
    };
    let edits: Vec<_> = slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::LedgerEdit(command)) => match &command.edit {
                ResolvedLedgerEdit::DecisionTemplateKey {
                    expected_old,
                    resulting,
                } => Some((ephemeral(expected_old), ephemeral(resulting))),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(edits, [(None, Some(true)), (Some(true), None)].repeat(3));
    assert_eq!(
        capture.start.decision_templates,
        capture.end.decision_templates
    );
    let mut replayed = capture.start.clone();
    apply_slice(&mut replayed, &slice).expect("the slice applies to its start");
    assert_eq!(replayed.decision_templates, capture.end.decision_templates);
}

/// CR 603.3b + CR 733.2a: P0's saved orders answer each repetition's three batches as the
/// certificate holds them, so clearing them while the offer is open changes no repetition: the
/// take of 3 makes a Soldier each repetition and mills each opponent's seven cards, as far as they
/// go (CR 701.17b). The cleared orders stay cleared after it.
#[test]
fn a_cleared_saved_order_still_answers_the_take() {
    let Some((mut drive, _)) = offered(Board::A) else {
        return;
    };
    assert!(!saved_order_owners(drive.state()).is_empty());
    engine::game::engine::apply(drive.runner.state_mut(), P0, clear_saved_orders())
        .expect("P0 clears its saved orders");
    assert!(saved_order_owners(drive.state()).is_empty());
    assert_eq!(token_count(drive.state()), 1);
    drive.take(IterationCount::Fixed(3));
    let state = drive.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(token_count(state), 4);
    assert_eq!(
        state
            .players
            .iter()
            .skip(1)
            .map(|player| player.library.len())
            .collect::<Vec<_>>(),
        [0, 0, 0]
    );
    assert!(saved_order_owners(state).is_empty());
}

/// CR 603.3b + CR 733.2b: P1 controls no permanent and holds no card, so at place 1 it has no game
/// choice other than passing, whatever P0 clears of its saved orders while the offer is open (the
/// certificate answers each repetition's orders): the refusal stands across the clear at no cost,
/// and a clear made before P1's first Shorten meets the same refusal.
#[test]
fn a_cleared_saved_order_keeps_a_refused_shorten() {
    use crate::loop_shortcut::{names_no_different_choice, with_entries};
    use engine::game::scenario::P1;
    let shorten_1 = GameAction::RespondToShortcut {
        response: ShortcutResponse::Shorten { at_iteration: 1 },
    };
    let declared = |drive: &mut Drive| {
        drive.apply(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(3),
            template: None,
        });
        assert!(matches!(
            drive.state().waiting_for,
            WaitingFor::RespondToShortcut { player, .. } if player == P1
        ));
    };

    let Some((mut drive, _)) = offered(Board::A) else {
        return;
    };
    declared(&mut drive);
    let state = drive.runner.state_mut();
    let (first, cost) = with_entries(|| engine::game::engine::apply(state, P1, shorten_1.clone()));
    assert!(names_no_different_choice(&first), "{first:?}");
    assert_eq!(cost, 52);
    assert_eq!(saved_order_owners(state), [P0, P0]);
    let revision = state.state_revision;
    engine::game::engine::apply(state, P0, clear_saved_orders())
        .expect("P0 clears its saved orders");
    assert_ne!(state.state_revision, revision);
    assert!(saved_order_owners(state).is_empty());
    let (again, cost) = with_entries(|| engine::game::engine::apply(state, P1, shorten_1.clone()));
    assert!(names_no_different_choice(&again), "{again:?}");
    assert_eq!(cost, 0);
    let tokens = token_count(drive.state());
    while matches!(
        drive.state().waiting_for,
        WaitingFor::RespondToShortcut { .. }
    ) {
        drive.apply(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        });
    }
    assert!(matches!(
        drive.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(token_count(drive.state()) > tokens);

    let Some((mut drive, _)) = offered(Board::A) else {
        return;
    };
    declared(&mut drive);
    let state = drive.runner.state_mut();
    engine::game::engine::apply(state, P0, clear_saved_orders())
        .expect("P0 clears its saved orders");
    let (first, cost) = with_entries(|| engine::game::engine::apply(state, P1, shorten_1.clone()));
    assert!(names_no_different_choice(&first), "{first:?}");
    assert_eq!(cost, 52);
}

/// CR 603.3b: Altar of the Brood's and Aetherworks Marvel's triggers are put on the stack last, so
/// they resolve first.
fn altar_and_marvel_resolve_first(state: &GameState) -> Option<GameAction> {
    let WaitingFor::OrderTriggers { triggers, .. } = &state.waiting_for else {
        return None;
    };
    let (mut last, mut order): (Vec<usize>, Vec<usize>) = (0..triggers.len()).partition(|&i| {
        ["Altar of the Brood", "Aetherworks Marvel"]
            .iter()
            .any(|name| triggers[i].source_name.starts_with(name))
    });
    order.append(&mut last);
    Some(GameAction::OrderTriggers { order })
}

/// CR 733.2a + CR 733.2c + CR 104.3a + CR 800.4a + CR 101.2: each repetition Animate Dead ("When
/// this Aura leaves the battlefield, that creature's controller sacrifices it.") puts Abdel Adrian,
/// a permanent P0 controls, into P0's graveyard, and Abdel Adrian ("exile any number of other
/// nonland permanents you control until Abdel Adrian leaves the battlefield. Create a 1/1 white
/// Soldier creature token for each permanent exiled this way.") exiles Animate Dead and makes one
/// Soldier. Aetherworks Marvel ("Whenever a permanent you control is put into a graveyard, you get
/// {E} (an energy counter).") would give P0 one {E} a repetition, which Solemnity ("Players can't
/// get counters.") stops, so the offer states none. P1's concession while the offer stands takes
/// Solemnity, which P1 owns, out of the game, which changes the board the offer describes, so the
/// offer is withdrawn: a take of 5 makes no Soldier and gives no {E}. Five {E} still fit above
/// P0's `u32::MAX - 5`, and a sixth does not, so 10 and 6 are refused at the declaration. One more
/// window plays the loop once on the board left, making a Soldier and giving P0 an {E}, and the
/// loop is offered again for the four {E} left below `u32::MAX`, stating {E} +1 for P0: a take of 4
/// makes four Soldiers. Without the concession a take of 10 makes ten Soldiers and P0's energy
/// does not move.
#[test]
fn a_concession_that_lifts_a_counter_prohibition_withdraws_the_offer() {
    use engine::game::scenario::P1;
    let offer = || -> Option<Drive> {
        let built = crate::abdel_adrian_animate_dead_altar_board::build_beside(&[
            (P0, "Aetherworks Marvel"),
            (P1, "Solemnity"),
        ])?;
        let mut drive = board_a_drive(built, altar_and_marvel_resolve_first);
        drive.runner.state_mut().players[0].energy = u32::MAX - 5;
        for _ in 0..BEAT_CAP {
            if is_offer(drive.state()) {
                break;
            }
            drive.drive_to_window();
        }
        let WaitingFor::LoopShortcut { schema, .. } = &drive.state().waiting_for else {
            panic!("no offer: {}", drive.state().waiting_for.variant_name());
        };
        assert_eq!(schema.deliverable_capacity, 1000);
        assert!(!saved_order_owners(drive.state()).is_empty());
        Some(drive)
    };
    for (concede, count, taken) in [
        (true, 10, false),
        (true, 6, false),
        (true, 5, true),
        (false, 10, true),
    ] {
        let Some(mut drive) = offer() else {
            return;
        };
        let leg = format!("concede={concede} count={count}");
        let state = drive.runner.state_mut();
        if concede {
            engine::game::engine::apply(state, P1, GameAction::Concede { player_id: P1 })
                .expect("P1 concedes");
            assert!(is_offer(state), "{leg}");
        }
        engine::game::engine::apply(state, P0, clear_saved_orders())
            .expect("P0 clears its saved orders");
        assert!(saved_order_owners(state).is_empty(), "{leg}");
        let soldiers = |state: &GameState| {
            (state.battlefield.iter())
                .filter(|id| {
                    state.objects[*id].is_token && state.objects[*id].name == "Soldier Token"
                })
                .count()
        };
        let before = soldiers(drive.state());
        drive.apply(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        });
        if !taken {
            assert_eq!(
                drive.state().waiting_for,
                WaitingFor::Priority { player: P0 },
                "{leg}"
            );
            assert_eq!(drive.state().players[0].energy, u32::MAX - 5, "{leg}");
            continue;
        }
        assert!(
            matches!(
                drive.state().waiting_for,
                WaitingFor::RespondToShortcut { .. }
            ),
            "{leg}"
        );
        while matches!(
            drive.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ) {
            drive.apply(GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            });
        }
        assert!(
            matches!(drive.state().waiting_for, WaitingFor::Priority { .. }),
            "{leg}"
        );
        let made = if concede { 0 } else { 10 };
        assert_eq!(soldiers(drive.state()) - before, made, "{leg}");
        assert_eq!(drive.state().players[0].energy, u32::MAX - 5, "{leg}");
        if !concede {
            continue;
        }
        drive.drive_to_window();
        let WaitingFor::LoopShortcut {
            schema,
            certificate,
            ..
        } = &drive.state().waiting_for
        else {
            panic!(
                "{leg}: offered again: {}",
                drive.state().waiting_for.variant_name()
            );
        };
        assert_eq!(
            (
                &schema.iteration_count,
                certificate
                    .per_cycle
                    .as_ref()
                    .map(|period| period.period.delta.energy.clone()),
                soldiers(drive.state()) - before,
                drive.state().players[0].energy
            ),
            (
                &IterationCount::Fixed(4),
                Some(std::collections::BTreeMap::from([(P0, 1)])),
                1,
                u32::MAX - 4
            ),
            "{leg}: offered again"
        );
        drive.take(IterationCount::Fixed(4));
        assert_eq!(
            (
                soldiers(drive.state()) - before,
                drive.state().players[0].energy
            ),
            (5, u32::MAX),
            "{leg}: the take of the offer made again"
        );
    }
}
