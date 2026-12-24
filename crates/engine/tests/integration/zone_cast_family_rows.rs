//! Cast and zone-ledger writes journaled as resolved commands, re-applied from the journal.

use engine::analysis::repetition_delta::slice_between;
use engine::game::object_reads::Reader;
use engine::game::period_batch::apply_slice;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, GameState, LoopDetectionMode, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::resolved_commands::{
    PoolUnitEdit, ResolvedCopyCreationCommand, ResolvedLibraryArrangementCommand,
    ResolvedManaPoolEditCommand, ResolvedRulesCommand, ResolvedZoneRecordCommand,
    ResolvedZoneRecordEdit, ResolvedZoneRecordReplayInvariantError,
};
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Stoke the Flames ({2}{R}{R}, convoke) in P0's hand, two Mountains and three Grizzly Bears.
struct StokeBoard {
    runner: GameRunner,
    stoke: ObjectId,
    bears: Vec<ObjectId>,
}

fn stoke_board() -> StokeBoard {
    let db = shared_card_db().expect("the fixture holds Stoke the Flames");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let stoke = scenario.add_real_card(P0, "Stoke the Flames", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let bears = (0..3)
        .map(|_| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db))
        .collect();
    StokeBoard {
        runner: scenario.build(),
        stoke,
        bears,
    }
}

/// Casts Stoke at P1 and stops at its mana payment.
fn cast_stoke_at_p1(board: &mut StokeBoard) {
    let card_id = board.runner.state().objects[&board.stoke].card_id;
    board
        .runner
        .act(GameAction::CastSpell {
            object_id: board.stoke,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Stoke is castable");
    if matches!(
        board.runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        board
            .runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("P1 is a legal target");
    }
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::ManaPayment { .. }
        ),
        "Stoke stops at its mana payment"
    );
}

fn tap_for_convoke(board: &mut StokeBoard, bear: ObjectId) {
    board
        .runner
        .act(GameAction::TapForConvoke {
            object_id: bear,
            mana_type: ManaType::Colorless,
        })
        .expect("an untapped Bear convokes");
}

fn markers(state: &GameState) -> Vec<ManaUnit> {
    state.players[0]
        .mana_pool
        .units()
        .filter(ManaUnit::is_convoke_payment)
        .collect()
}

fn tapped(state: &GameState, bears: &[ObjectId]) -> Vec<bool> {
    bears
        .iter()
        .map(|bear| state.objects[bear].tapped)
        .collect()
}

fn pool_edits(from: &GameState, to: &GameState) -> Vec<ResolvedManaPoolEditCommand> {
    slice_between(from, to)
        .expect("one turn's journal extends the other")
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ManaPoolEdit(command)) => Some(command.clone()),
            _ => None,
        })
        .collect()
}

/// CR 702.51a: convoke taps pay generic mana; a tap the payment did not need is released, and
/// its marker leaves the pool as a journaled loss, never as a spend.
#[test]
fn convoke_release_is_a_journaled_loss() {
    let mut board = stoke_board();
    let start = board.runner.state().clone();
    cast_stoke_at_p1(&mut board);
    for bear in board.bears.clone() {
        tap_for_convoke(&mut board, bear);
    }
    let after_taps = board.runner.state().clone();
    assert_eq!(markers(&after_taps).len(), 3, "three convoke markers");

    // The cast's slice up to its payment re-applies, markers included.
    let mut applied = start.clone();
    let slice = slice_between(&start, &after_taps).expect("one turn");
    assert_eq!(apply_slice(&mut applied, &slice), Ok(()));
    assert_eq!(
        applied.players[0].mana_pool,
        after_taps.players[0].mana_pool
    );

    board
        .runner
        .act(GameAction::PassPriority)
        .expect("the Mountains pay {R}{R}");
    let end = board.runner.state().clone();
    assert!(markers(&end).is_empty(), "no marker is left");
    assert_eq!(
        tapped(&end, &board.bears)
            .into_iter()
            .filter(|tapped| *tapped)
            .count(),
        2,
        "two taps paid the generic {{2}}"
    );

    let edits = pool_edits(&after_taps, &end);
    assert_eq!(edits.len(), 1, "one pool edit");
    let [released] = edits[0].units.as_slice() else {
        panic!("one released unit, got {:?}", edits[0].units);
    };
    assert_eq!(released.edit, PoolUnitEdit::Lost);
    assert!(markers(&after_taps).contains(&released.old));
    let spent_pips: Vec<_> = slice_between(&after_taps, &end)
        .expect("one turn")
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ManaSpend(spend)) => Some(spend.units.clone()),
            _ => None,
        })
        .flatten()
        .map(|spent| spent.unit.pip_id)
        .collect();
    assert!(!spent_pips.is_empty(), "the payment journaled its spend");
    assert!(!spent_pips.contains(&released.old.pip_id));

    let replay = reapplied(&start, &end);
    assert_eq!(replay.players[0].mana_pool, end.players[0].mana_pool);
    assert_eq!(tapped(&replay, &board.bears), tapped(&end, &board.bears));

    board.runner.advance_until_stack_empty();
    assert_eq!(board.runner.state().players[1].life, 16);
}

/// A cast cancelled after a convoke tap returns to before the proposal, and its
/// slice re-applies the announcement stamp and its clearing to the live pool and Bear.
#[test]
fn cancelled_convoke_cast_reapplies_from_before_the_proposal() {
    let mut board = stoke_board();
    let start = board.runner.state().clone();
    cast_stoke_at_p1(&mut board);
    let bear = board.bears[0];
    tap_for_convoke(&mut board, bear);
    assert_eq!(markers(board.runner.state()).len(), 1, "one convoke marker");
    board
        .runner
        .act(GameAction::CancelCast)
        .expect("the cast cancels");
    let end = board.runner.state().clone();
    assert!(end.players[0].mana_pool.is_empty());
    assert!(!end.objects[&bear].tapped, "the Bear untaps");
    assert_eq!(end.objects[&board.stoke].spell_announcement, None);

    let mut applied = start.clone();
    let slice = slice_between(&start, &end).expect("one turn");
    assert_eq!(apply_slice(&mut applied, &slice), Ok(()));
    assert_eq!(applied.players[0].mana_pool, end.players[0].mana_pool);
    assert!(!applied.objects[&bear].tapped);
    assert_eq!(applied.objects[&board.stoke].spell_announcement, None);
}

/// A board whose Grizzly Bears moved from hand to the battlefield, with the state before.
fn bears_entered() -> (GameState, GameState, ObjectId) {
    let db = shared_card_db().expect("the fixture holds Grizzly Bears");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let mut runner = scenario.build();
    let before = runner.state().clone();
    let mut events = Vec::new();
    zones::move_to_zone(runner.state_mut(), bears, Zone::Battlefield, &mut events);
    (before, runner.state().clone(), bears)
}

fn apply_record(
    state: &mut GameState,
    after: &GameState,
    edit: ResolvedZoneRecordEdit,
) -> Result<(), ResolvedZoneRecordReplayInvariantError> {
    let cause = after
        .clone()
        .resolved_rules_journal
        .begin_proposal()
        .expect("a journal proposal opens");
    zones::apply_resolved_zone_record_edit(state, &ResolvedZoneRecordCommand { edit, cause })
}

/// The ledger rows are stored as supplied, never rebuilt from the live object.
#[test]
fn zone_record_append_and_sacrifice_store_the_supplied_rows() {
    let (before, after, bears) = bears_entered();
    let record = after
        .zone_changes_this_turn
        .back()
        .expect("the move recorded a zone change")
        .clone();
    let mut entry = after
        .battlefield_entries_this_turn
        .back()
        .expect("the move recorded an entry")
        .clone();
    entry.controller = P1;
    assert_ne!(entry.controller, after.objects[&bears].controller);

    let mut applied = before.clone();
    let append = ResolvedZoneRecordEdit::Append {
        record: Box::new(record.clone()),
        battlefield_entry: Some(Box::new(entry.clone())),
        expected_index: before.zone_changes_this_turn.len(),
    };
    assert_eq!(apply_record(&mut applied, &after, append.clone()), Ok(()));
    assert_eq!(applied.zone_changes_this_turn.back(), Some(&record));
    assert_eq!(applied.battlefield_entries_this_turn.back(), Some(&entry));
    assert_eq!(
        apply_record(&mut applied, &after, append),
        Err(ResolvedZoneRecordReplayInvariantError::IndexMismatch {
            expected: before.zone_changes_this_turn.len(),
            found: before.zone_changes_this_turn.len() + 1,
        })
    );

    let sacrificed = ResolvedZoneRecordEdit::Sacrificed {
        record: Box::new(record.clone()),
        player: P0,
        expected_len: 0,
    };
    assert_eq!(
        apply_record(&mut applied, &after, sacrificed.clone()),
        Ok(())
    );
    assert_eq!(
        applied.sacrificed_permanents_this_turn.back(),
        Some(&record)
    );
    assert_eq!(
        apply_record(&mut applied, &after, sacrificed),
        Err(ResolvedZoneRecordReplayInvariantError::LengthMismatch {
            expected: 0,
            found: 1,
        })
    );
}

/// An entry row is observed once; an observed row or a row past the ledger refuses.
#[test]
fn zone_record_observation_settles_once_at_an_entry_row() {
    let (_, after, bears) = bears_entered();
    let position = after
        .zone_changes_this_turn
        .back()
        .expect("the move recorded its entry")
        .turn_zone_change_index;
    assert!(after.battlefield_entry_observations.is_empty());
    let observation =
        engine::game::triggers::trigger_source_context_for_latch(&after, &after.objects[&bears]);
    let mut applied = after.clone();

    let settle = |position| ResolvedZoneRecordEdit::ObservationSettled {
        position,
        observation: Box::new(observation.clone()),
    };
    assert_eq!(apply_record(&mut applied, &after, settle(position)), Ok(()));
    assert_eq!(
        applied
            .battlefield_entry_observations
            .values()
            .collect::<Vec<_>>(),
        [&observation]
    );
    assert_eq!(
        apply_record(&mut applied, &after, settle(position)),
        Err(ResolvedZoneRecordReplayInvariantError::AlreadyObserved(
            position
        ))
    );
    let past = after.zone_changes_this_turn.len();
    assert_eq!(
        apply_record(&mut applied, &after, settle(past)),
        Err(ResolvedZoneRecordReplayInvariantError::NotAnEntryRow(past))
    );
}

/// CR 400.7: the incarnation advances by the recorded step; zone and containers stay put.
#[test]
fn zone_record_incarnation_advances_by_its_step() {
    let (_, after, bears) = bears_entered();
    let live = ObjectIncarnationRef {
        object_id: bears,
        incarnation: after.objects[&bears].incarnation,
    };
    let mut applied = after.clone();
    let advance = |object| ResolvedZoneRecordEdit::IncarnationAdvanced { object, step: 3 };
    assert_eq!(apply_record(&mut applied, &after, advance(live)), Ok(()));
    assert_eq!(applied.objects[&bears].incarnation, live.incarnation + 3);
    assert_eq!(applied.objects[&bears].zone, Zone::Battlefield);
    assert_eq!(applied.battlefield, after.battlefield);
    assert_eq!(
        apply_record(&mut applied, &after, advance(live)),
        Err(ResolvedZoneRecordReplayInvariantError::StaleObject {
            expected: live,
            found: ObjectIncarnationRef {
                object_id: bears,
                incarnation: live.incarnation + 3,
            },
        })
    );
}

fn reapplied(from: &GameState, to: &GameState) -> GameState {
    let slice = slice_between(from, to).expect("one turn's journal extends the other");
    let mut state = from.clone();
    assert_eq!(apply_slice(&mut state, &slice), Ok(()));
    state
}

fn journaled<T>(
    from: &GameState,
    to: &GameState,
    pick: impl Fn(&ResolvedRulesCommand) -> Option<T>,
) -> Vec<T> {
    slice_between(from, to)
        .expect("one turn's journal extends the other")
        .entries
        .iter()
        .filter_map(|entry| entry.command.as_ref().and_then(&pick))
        .collect()
}

fn library(state: &GameState) -> Vec<ObjectId> {
    state.library_of(P0).iter().copied().collect()
}

fn arrangements(from: &GameState, to: &GameState) -> Vec<ResolvedLibraryArrangementCommand> {
    journaled(from, to, |command| match command {
        ResolvedRulesCommand::LibraryArrangement(command) => Some(command.clone()),
        _ => None,
    })
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}

/// Passes and answers prompts with `score` until `stop` holds.
fn settle_until(
    runner: &mut GameRunner,
    score: &dyn Fn(&GameAction) -> i32,
    stop: impl Fn(&GameState) -> bool,
) {
    for _ in 0..64 {
        if stop(runner.state()) {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority),
            _ => {
                let best = engine::ai_support::legal_actions(runner.state())
                    .into_iter()
                    .filter(|action| {
                        !matches!(action, GameAction::PassPriority | GameAction::CancelCast)
                    })
                    .max_by_key(score)
                    .unwrap_or(GameAction::PassPriority);
                runner.act(best)
            }
        }
        .expect("the drive's action is legal");
    }
    panic!("never reached: {:?}", runner.state().waiting_for);
}

/// P0's library of `count` Swamps, `cards` on P0's battlefield, `hand` in P0's hand.
fn library_board(cards: &[&str], hand: &[&str], count: usize) -> (GameRunner, Vec<ObjectId>) {
    let db = shared_card_db().expect("the fixture holds every card the rows name");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for name in cards {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let in_hand = hand
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db))
        .collect();
    for _ in 0..count {
        scenario.add_real_card(P0, "Swamp", Zone::Library, db);
    }
    (scenario.build(), in_hand)
}

fn named(state: &GameState, name: &str) -> ObjectId {
    state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == name)
        .unwrap_or_else(|| panic!("{name} is on the battlefield"))
}

/// CR 701.22a: Opt ("Scry 1. ... / Draw a card.") putting the top card on the bottom journals one
/// arrangement, and the cast re-applies to the live library and hand.
#[test]
fn a_scry_to_the_bottom_replays_as_one_arrangement() {
    let (mut runner, hand) = library_board(&["Island"], &["Opt"], 3);
    let start = runner.state().clone();
    let [a, b, c]: [ObjectId; 3] = library(&start).try_into().expect("three cards");
    crate::play_trace::cast(&mut runner, hand[0], vec![], CastPaymentMode::Auto);
    settle_until(&mut runner, &|_| 0, |state| {
        matches!(state.waiting_for, WaitingFor::ScryChoice { .. })
    });
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("the card goes to the bottom");
    runner.advance_until_stack_empty();
    let end = runner.state().clone();
    assert_eq!(library(&end), [c, a]);
    assert!(end.players[0].hand.contains(&b));

    let [arrangement] = arrangements(&start, &end)
        .try_into()
        .expect("one arrangement");
    assert_eq!(arrangement.precondition_order, [a, b, c]);
    assert_eq!(arrangement.resulting_order, [b, c, a]);
    let replay = reapplied(&start, &end);
    assert_eq!(library(&replay), [c, a]);
    assert!(replay.players[0].hand.contains(&b));
}

/// A dig keeping one card on top and sending the rest away, from `start` (whose library is four
/// cards) to the end of its resolution, keeping the second card looked at.
fn dig_keeps_second(
    runner: &mut GameRunner,
    start: &GameState,
    rest: Zone,
) -> (GameState, [ObjectId; 4]) {
    let cards: [ObjectId; 4] = library(start).try_into().expect("four cards");
    let kept = cards[1];
    let score = move |action: &GameAction| match action {
        GameAction::SelectCards { cards } => i32::from(cards.as_slice() == [kept]) * 10,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(seat)),
        } => i32::from(*seat == P0),
        _ => 0,
    };
    settle_until(runner, &score, |state| {
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    let end = runner.state().clone();
    let [a, b, c, d] = cards;
    assert_eq!(
        library(&end),
        [b, d],
        "the kept card on top of the untouched one"
    );
    for gone in [a, c] {
        assert_eq!(end.objects[&gone].zone, rest);
    }
    let [arrangement] = arrangements(start, &end)
        .try_into()
        .expect("one arrangement");
    assert_eq!(arrangement.precondition_order, cards);
    assert_eq!(
        sorted(arrangement.resulting_order.clone()),
        sorted(cards.to_vec())
    );
    assert_eq!(arrangement.resulting_order[0], b);
    (end, cards)
}

fn assert_dig_reapplies(start: &GameState, end: &GameState, rest: Zone, cards: [ObjectId; 4]) {
    let replay = reapplied(start, end);
    assert_eq!(library(&replay), library(end));
    for gone in [cards[0], cards[2]] {
        assert_eq!(replay.objects[&gone].zone, rest);
    }
}

/// Ashnod's Cylix ("{3}, {T}: Target player looks at the top three cards of their library, puts
/// one of them back on top of their library, then exiles the rest."): the arrangement keeps the
/// exiled cards in the library until their own moves take them.
#[test]
fn a_dig_exiling_the_rest_replays() {
    let (mut runner, _) = library_board(&["Ashnod's Cylix", "Swamp", "Swamp", "Swamp"], &[], 4);
    let start = runner.state().clone();
    let cylix = named(&start, "Ashnod's Cylix");
    crate::play_trace::activate(
        &mut runner,
        cylix,
        crate::play_trace::ability(&start, cylix, false),
    );
    let (end, cards) = dig_keeps_second(&mut runner, &start, Zone::Exile);
    assert_dig_reapplies(&start, &end, Zone::Exile, cards);
}

/// Sage of Days ("When this creature enters, look at the top three cards of your library. You may
/// put one of those cards back on top of your library. Put the rest into your graveyard.").
#[test]
fn a_dig_milling_the_rest_replays() {
    let (mut runner, hand) = library_board(&["Island", "Island", "Island"], &["Sage of Days"], 4);
    let start = runner.state().clone();
    crate::play_trace::cast(&mut runner, hand[0], vec![], CastPaymentMode::Auto);
    let (end, cards) = dig_keeps_second(&mut runner, &start, Zone::Graveyard);
    assert_dig_reapplies(&start, &end, Zone::Graveyard, cards);
}

/// Sensei's Divining Top ("{T}: Draw a card, then put this artifact on top of its owner's
/// library.") beside Bolas's Citadel and Aetherflux Reservoir, five Swamps in the library.
fn top_board() -> (GameRunner, ObjectId) {
    let (runner, _) = library_board(
        &[
            "Sensei's Divining Top",
            "Bolas's Citadel",
            "Aetherflux Reservoir",
        ],
        &[],
        5,
    );
    let top = named(runner.state(), "Sensei's Divining Top");
    (runner, top)
}

/// CR 401.1 + CR 400.7: Top goes onto the top of its owner's library as a new object, and the
/// activation and the recast from the library top under Citadel re-apply.
#[test]
fn a_top_activation_and_recast_replay_the_positioned_move() {
    let (mut runner, top) = top_board();
    let start = runner.state().clone();
    let swamps = library(&start);
    let draw = start.objects[&top]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, ability)| ability.kind == engine::types::ability::AbilityKind::Activated)
        .nth(1)
        .map(|(index, _)| index)
        .expect("Top's second activated ability");
    crate::play_trace::activate(&mut runner, top, draw);
    runner.advance_until_stack_empty();
    let activated = runner.state().clone();
    assert_eq!(library(&activated)[0], top);
    assert_eq!(library(&activated)[1..], swamps[1..]);
    assert_eq!(
        activated.objects[&top].incarnation,
        start.objects[&top].incarnation + 1
    );
    let moves: Vec<_> = journaled(&start, &activated, |command| match command {
        ResolvedRulesCommand::ZoneChange(change)
            if change.object.object_id == top && change.to == Zone::Library =>
        {
            Some((change.from, change.destination_position))
        }
        _ => None,
    });
    assert_eq!(moves, [(Zone::Battlefield, 0)]);
    let replay = reapplied(&start, &activated);
    assert_eq!(library(&replay), library(&activated));
    assert_eq!(
        replay.objects[&top].incarnation,
        activated.objects[&top].incarnation
    );

    crate::play_trace::cast(&mut runner, top, vec![], CastPaymentMode::Auto);
    settle_until(&mut runner, &|_| 0, |state| {
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    let end = runner.state().clone();
    assert_eq!(end.objects[&top].zone, Zone::Battlefield);
    assert_eq!(end.players[0].life, 20, "Citadel's 1 life, Aetherflux's 1");
    let replay = reapplied(&start, &end);
    assert_eq!(library(&replay), library(&end));
    assert_eq!(replay.objects[&top].zone, Zone::Battlefield);
    assert_eq!(
        replay.objects[&top].incarnation,
        end.objects[&top].incarnation
    );
    assert_eq!(replay.players[0].life, 20);
}

/// Displacer Kitten and six Mountains, Blazing Firesinger cast and its copy cast until the period
/// is offered.
fn firesinger_offered() -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("the fixture holds the Firesinger board");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Displacer Kitten", Zone::Battlefield, db);
    let firesinger = scenario.add_real_card(P0, "Blazing Firesinger", Zone::Hand, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    crate::play_trace::cast(&mut runner, firesinger, vec![], CastPaymentMode::Auto);
    let ids = [firesinger];
    let score = crate::play_trace::names(&ids);
    for _ in 0..8 {
        crate::play_trace::settle(&mut runner, &score);
        if crate::play_trace::is_offer(runner.state()) {
            return (runner, firesinger);
        }
        runner
            .act(GameAction::CastPreparedCopy { source: firesinger })
            .expect("the prepared copy is castable");
    }
    panic!("the Firesinger period was never offered");
}

fn copy_births(from: &GameState, to: &GameState) -> Vec<ResolvedCopyCreationCommand> {
    journaled(from, to, |command| match command {
        ResolvedRulesCommand::CopyCreation(command) => Some(command.as_ref().clone()),
        _ => None,
    })
}

/// CR 722.3c: each repetition creates one prepared Seething Song copy in exile, journaled as its
/// birth and re-applied with it.
#[test]
fn each_firesinger_repetition_journals_its_copy_birth() {
    let (mut runner, firesinger) = firesinger_offered();
    engine::game::perf_counters::take_repetition_captures();
    engine::game::perf_counters::arm_repetition_capture();
    {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        crate::loop_period_remade_token_source::take_recorded(runner.state_mut(), 4);
    }
    let captures = engine::game::perf_counters::take_repetition_captures();
    assert_eq!(captures.len(), 4);

    let mut births = Vec::new();
    for capture in &captures {
        let [birth] = copy_births(&capture.start, &capture.end)
            .try_into()
            .expect("one copy birth per repetition");
        let body = &birth.body;
        assert_eq!(body.name, "Seething Song");
        assert_eq!(body.zone, Zone::Exile);
        assert!(body.is_copy && !body.is_token);
        assert_eq!(body.prepared_copy_source, Some(firesinger));
        let replay = reapplied(&capture.start, &capture.end);
        let copy = &replay.objects[&body.id];
        assert_eq!(
            (copy.zone, copy.is_copy, copy.prepared_copy_source),
            (Zone::Exile, true, Some(firesinger))
        );
        assert!(replay.exile.contains(&body.id));
        births.push(birth);
    }

    // The births advance by the strides measured over the first three repetitions.
    let starts: Vec<&GameState> = captures.iter().map(|capture| &capture.start).collect();
    let predicted = engine::analysis::repetition_delta::predicted_slices_for_tests(
        [starts[0], starts[1], starts[2]],
        GameState::clone,
        P0,
        &[starts[2], starts[3]],
    )
    .expect("the repetitions measure");
    for (slice, birth) in predicted.iter().zip(&births[2..]) {
        let advanced: Vec<_> = slice
            .entries
            .iter()
            .filter_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::CopyCreation(command)) => Some(command.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(advanced, [birth]);
    }
}

/// A Mountain ("{T}: Add {R}.") beside `cards`, tapped for {R} in P0's precombat main, and the
/// state after the step ends.
fn mountain_mana_across_step_end(cards: &[&str]) -> (GameState, GameState) {
    let (mut runner, _) = library_board(&[&["Mountain"][..], cards].concat(), &[], 0);
    let mountain = named(runner.state(), "Mountain");
    let index = crate::play_trace::ability(runner.state(), mountain, true);
    crate::play_trace::activate(&mut runner, mountain, index);
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "reach: {{R}}"
    );
    let before = runner.state().clone();
    settle_until(&mut runner, &|_| 0, |state| {
        state.phase != Phase::PreCombatMain
    });
    (before, runner.state().clone())
}

fn pool_edit_units(from: &GameState, to: &GameState) -> Vec<PoolUnitEdit> {
    pool_edits(from, to)
        .into_iter()
        .flat_map(|command| command.units)
        .map(|unit| unit.edit)
        .collect()
}

fn assert_pool_reapplies(before: &GameState, after: &GameState) {
    assert_eq!(
        reapplied(before, after).players[0].mana_pool,
        after.players[0].mana_pool
    );
}

/// CR 500.5 + CR 106.4: unspent mana empties as the step ends.
#[test]
fn unspent_mana_lost_at_a_step_end_replays() {
    let (before, after) = mountain_mana_across_step_end(&[]);
    assert!(after.players[0].mana_pool.is_empty());
    assert_eq!(pool_edit_units(&before, &after), [PoolUnitEdit::Lost]);
    assert_pool_reapplies(&before, &after);
}

/// Horizon Stone: "If you would lose unspent mana, that mana becomes colorless instead."
#[test]
fn unspent_mana_recolored_at_a_step_end_replays() {
    let (before, after) = mountain_mana_across_step_end(&["Horizon Stone"]);
    let [unit]: [ManaUnit; 1] = after.players[0]
        .mana_pool
        .units()
        .collect::<Vec<_>>()
        .try_into()
        .expect("one unit");
    assert_eq!(unit.color, ManaType::Colorless);
    let edits: [PoolUnitEdit; 1] = pool_edit_units(&before, &after)
        .try_into()
        .expect("one edited unit");
    let [PoolUnitEdit::Reshaped(reshaped)] = edits else {
        panic!("the unit is reshaped");
    };
    assert_eq!(reshaped, unit);
    assert_pool_reapplies(&before, &after);
}

/// Upwelling: "Players don't lose unspent mana as steps and phases end."
#[test]
fn unspent_mana_kept_at_a_step_end_journals_no_edit() {
    let (before, after) = mountain_mana_across_step_end(&["Upwelling"]);
    assert_eq!(after.players[0].mana_pool, before.players[0].mana_pool);
    assert_eq!(pool_edit_units(&before, &after), []);
    assert_pool_reapplies(&before, &after);
}

/// Azula, Ruthless Firebender's "Firebending 1 (Whenever this creature attacks, add {R}. This
/// mana lasts until end of combat.)": as combat ends the {R} loses its marker, then empties.
#[test]
fn combat_retained_mana_loses_its_marker_as_combat_ends() {
    let db = shared_card_db().expect("the fixture holds Azula");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::BeginCombat);
    let azula = scenario.add_real_card(P0, "Azula, Ruthless Firebender", Zone::Battlefield, db);
    let mut runner = scenario.build();
    settle_until(&mut runner, &|_| 0, |state| {
        matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. })
    });
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(azula, engine::game::combat::AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("Azula attacks");
    let decline = |action: &GameAction| {
        i32::from(matches!(
            action,
            GameAction::DecideOptionalEffect { accept: false }
        ))
    };
    settle_until(&mut runner, &decline, |state| {
        state.phase == Phase::EndCombat && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    let before = runner.state().clone();
    let [retained]: [ManaUnit; 1] = before.players[0]
        .mana_pool
        .units()
        .collect::<Vec<_>>()
        .try_into()
        .expect("reach: Firebending's {R}");
    assert!(retained.expiry.is_some());
    settle_until(&mut runner, &decline, |state| {
        state.phase == Phase::PostCombatMain
    });
    let after = runner.state().clone();
    assert!(after.players[0].mana_pool.is_empty());
    let cleared = ManaUnit {
        expiry: None,
        ..retained.clone()
    };
    assert_eq!(
        pool_edit_units(&before, &after),
        [PoolUnitEdit::Reshaped(cleared), PoolUnitEdit::Lost]
    );
    assert_pool_reapplies(&before, &after);
}

/// Squee, the Immortal ("You may cast this card from your graveyard or from exile.") as P0's
/// commander on the battlefield beside Phyrexian Altar, Birgi, God of Storytelling, Goblin
/// Warchief and a Mountain.
fn squee_board() -> (GameRunner, ObjectId, ObjectId) {
    let db = shared_card_db().expect("the fixture holds the Squee board");
    let mut scenario =
        GameScenario::new_with_format(engine::types::format::FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let squee = scenario.add_real_card(P0, "Squee, the Immortal", Zone::Battlefield, db);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    for name in ["Birgi, God of Storytelling", "Goblin Warchief", "Mountain"] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&squee)
        .expect("Squee")
        .is_commander = true;
    (runner, squee, altar)
}

fn declines(from: &GameState, to: &GameState) -> usize {
    journaled(from, to, |command| match command {
        ResolvedRulesCommand::LedgerEdit(edit)
            if matches!(
                edit.edit,
                engine::types::resolved_commands::ResolvedLedgerEdit::CommanderZoneReturnDeclined { .. }
            ) =>
        {
            Some(())
        }
        _ => None,
    })
    .len()
}

/// CR 903.9a: a declined command-zone return is journaled, and the recast from the graveyard
/// clears it, both re-applied.
#[test]
fn a_declined_commander_return_replays() {
    let (mut runner, squee, altar) = squee_board();
    let start = runner.state().clone();
    let index = crate::play_trace::ability(&start, altar, true);
    crate::play_trace::activate(&mut runner, altar, index);
    let score = |action: &GameAction| match action {
        GameAction::DecideOptionalEffect { accept: false } => 10,
        _ => {
            crate::play_trace::names(&[squee])(action)
                + crate::play_trace::chooses_color(ManaType::Red)(action)
        }
    };
    settle_until(&mut runner, &score, |state| {
        state.objects[&squee].zone == Zone::Graveyard
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    let declined = runner.state().clone();
    assert!(declined.commander_declined_zone_return.contains(&squee));
    assert_eq!(declines(&start, &declined), 1);
    assert!(reapplied(&start, &declined)
        .commander_declined_zone_return
        .contains(&squee));

    crate::play_trace::cast(&mut runner, squee, vec![], CastPaymentMode::Auto);
    settle_until(&mut runner, &score, |state| {
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    let recast = runner.state().clone();
    assert_eq!(recast.objects[&squee].zone, Zone::Battlefield);
    assert!(!recast.commander_declined_zone_return.contains(&squee));
    assert!(!reapplied(&start, &recast)
        .commander_declined_zone_return
        .contains(&squee));
}

/// CR 400.7: Llanowar Elves ("{T}: Add {G}.") activated, then sacrificed to Phyrexian Altar
/// ("Sacrifice a creature: Add one mana of any color."): its activation follows it out of play
/// through the move's applier.
#[test]
fn a_departed_activation_replays_through_the_zone_change() {
    let db = shared_card_db().expect("the fixture holds Llanowar Elves");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let start = runner.state().clone();
    crate::play_trace::activate(
        &mut runner,
        elves,
        crate::play_trace::ability(&start, elves, true),
    );
    crate::play_trace::activate(
        &mut runner,
        altar,
        crate::play_trace::ability(&start, altar, true),
    );
    let ids = [elves];
    settle_until(&mut runner, &crate::play_trace::names(&ids), |state| {
        state.objects[&elves].zone == Zone::Graveyard
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    let end = runner.state().clone();
    assert!(
        !end.departed_activated_abilities_this_turn.is_empty(),
        "reach"
    );
    let replay = reapplied(&start, &end);
    assert_eq!(
        replay.departed_activated_abilities_this_turn,
        end.departed_activated_abilities_this_turn
    );
    assert_eq!(
        replay.departed_activated_abilities_this_game,
        end.departed_activated_abilities_this_game
    );
}

const SKULLBRIAR: &str = "Haste\nWhenever Skullbriar deals combat damage to a player, put a +1/+1 counter on it.\nCounters remain on Skullbriar as it moves to any zone other than a player's hand or library.";
const SPARK_DOUBLE: &str = "You may have this creature enter as a copy of a creature or planeswalker you control, except it enters with an additional +1/+1 counter on it if it's a creature, it enters with an additional loyalty counter on it if it's a planeswalker, and it isn't legendary.";

/// CR 122.2 + CR 707.2: Spark Double copying Skullbriar, the Walking Grave, sacrificed to
/// Phyrexian Altar, has the copied counter-keeping ability as it moves: its counter stays, live
/// and re-applied from before the sacrifice.
#[test]
fn a_copied_counter_keeper_keeps_its_counters_as_it_dies() {
    let db = shared_card_db().expect("the fixture holds Phyrexian Altar");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let skullbriar = scenario
        .add_creature_from_oracle(P0, "Skullbriar, the Walking Grave", 1, 1, SKULLBRIAR)
        .id();
    let spark = scenario
        .add_creature_to_hand_from_oracle(P0, "Spark Double", 0, 0, SPARK_DOUBLE)
        .id();
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let mut runner = scenario.build();
    crate::play_trace::cast(&mut runner, spark, vec![], CastPaymentMode::Auto);
    let copies = [skullbriar];
    let accept_copy = |action: &GameAction| match action {
        GameAction::ChooseReplacement { index: 0 } => 1,
        _ => crate::play_trace::names(&copies)(action),
    };
    crate::play_trace::settle(&mut runner, &accept_copy);

    let start = runner.state().clone();
    let copy = &start.objects[&spark];
    let keeps_counters =
        |mode: &StaticMode| matches!(mode, StaticMode::CountersPersistAcrossZones { .. });
    assert_eq!(copy.zone, Zone::Battlefield);
    assert!(copy
        .static_definitions
        .iter_all()
        .any(|definition| keeps_counters(&definition.mode)));
    assert!(!copy
        .base_static_definitions
        .iter()
        .any(|definition| keeps_counters(&definition.mode)));
    assert_eq!(
        copy.counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied(),
        Some(1)
    );

    crate::play_trace::activate(
        &mut runner,
        altar,
        crate::play_trace::ability(&start, altar, true),
    );
    let sacrificed = [spark];
    settle_until(
        &mut runner,
        &|action: &GameAction| {
            crate::play_trace::names(&sacrificed)(action)
                + crate::play_trace::chooses_color(ManaType::Black)(action)
        },
        |state| {
            state.objects[&spark].zone == Zone::Graveyard
                && matches!(state.waiting_for, WaitingFor::Priority { .. })
        },
    );
    let end = runner.state().clone();
    assert_eq!(
        end.objects[&spark]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied(),
        Some(1)
    );
    assert_eq!(
        reapplied(&start, &end).objects[&spark].counters(Reader::Outside),
        end.objects[&spark].counters(Reader::Outside)
    );
}

/// Phyrexian Altar recurring Gravecrawler beside Walking Corpse and `payoffs`, P1 at 200 life,
/// driven to its offer.
fn altar_offer(payoffs: &[&str]) -> GameState {
    altar_offer_at(payoffs, None)
}

/// [`altar_offer`] with P0 set to `life` first, when given.
fn altar_offer_at(payoffs: &[&str], life: Option<i32>) -> GameState {
    let db = shared_card_db().expect("the fixture holds the Altar boards");
    let (mut runner, altar, gravecrawler) = crate::play_trace::altar_board(None, db);
    for payoff in payoffs {
        crate::play_trace::place(runner.state_mut(), P0, payoff, db);
    }
    runner.state_mut().players[1].life = 200;
    if let Some(life) = life {
        runner.state_mut().players[0].life = life;
    }
    let ids = [gravecrawler];
    let score = |action: &GameAction| {
        2 * crate::play_trace::names(&ids)(action)
            + crate::play_trace::chooses_color(ManaType::Black)(action)
    };
    for _ in 0..4 {
        crate::play_trace::cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        crate::play_trace::settle(&mut runner, &score);
        if crate::play_trace::is_offer(runner.state()) {
            return runner.state().clone();
        }
        let index = crate::play_trace::ability(runner.state(), altar, true);
        crate::play_trace::activate(&mut runner, altar, index);
        crate::play_trace::settle(&mut runner, &score);
        if crate::play_trace::is_offer(runner.state()) {
            return runner.state().clone();
        }
    }
    panic!("{payoffs:?}: no offer");
}

fn scourge_offer() -> GameState {
    crate::period_confirm_rows::board_c_offered(
        crate::food_chain_board::BoardCMember::C1EternalScourge,
    )
    .expect("the fixture holds the Food Chain board")
    .runner
    .state()
    .clone()
}

/// The repetitions a take of `count` performs one by one from `offer`.
fn performed_repetitions(
    offer: &GameState,
    count: u32,
) -> Vec<engine::game::perf_counters::RepetitionCapture> {
    let mut state = offer.clone();
    engine::game::perf_counters::take_repetition_captures();
    engine::game::perf_counters::arm_repetition_capture();
    {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        crate::loop_period_remade_token_source::take_recorded(&mut state, count);
    }
    let captures = engine::game::perf_counters::take_repetition_captures();
    assert_eq!(
        captures.len(),
        count as usize,
        "reach: every repetition captured"
    );
    captures
}

/// The class boards: each repetition casts a spell and moves, creates or deletes an object.
fn class_boards() -> Vec<(&'static str, GameState)> {
    vec![
        ("Zulaport", altar_offer(&["Zulaport Cutthroat"])),
        (
            "Brood",
            altar_offer(&["Altar of the Brood", "Blood Artist"]),
        ),
        (
            "Aetherflux",
            altar_offer(&["Genesis Chamber", "Aetherflux Reservoir"]),
        ),
        (
            "two Reservoirs",
            altar_offer(&[
                "Genesis Chamber",
                "Aetherflux Reservoir",
                "Aetherflux Reservoir",
            ]),
        ),
        ("Scourge", scourge_offer()),
    ]
}

/// CR 732.2a: every captured repetition of each class board re-applies from its own start.
#[test]
fn every_class_repetition_reapplies() {
    for (label, offer) in class_boards() {
        for (index, capture) in performed_repetitions(&offer, 4).iter().enumerate() {
            let slice = slice_between(&capture.start, &capture.end).expect("one turn");
            let mut state = capture.start.clone();
            assert_eq!(
                apply_slice(&mut state, &slice),
                Ok(()),
                "{label} repetition {index}"
            );
        }
    }
}

/// What condition 2 of certification leaves differing over the first three repetitions.
fn condition_two_residual(
    captures: &[engine::game::perf_counters::RepetitionCapture],
) -> Vec<String> {
    let frames = [&captures[0].start, &captures[1].start, &captures[2].start];
    engine::analysis::repetition_delta::condition_two_residual_for_tests(
        frames,
        GameState::clone,
        P0,
    )
    .expect("the repetitions measure and re-apply")
    .iter()
    .map(ToString::to_string)
    .collect()
}

/// The class boards leave no condition-2 residual: the sacrifice rows, the mana spent, the cast
/// fields, last known information and trigger occurrences are routed.
#[test]
fn the_class_residual_is_empty() {
    for (label, offer) in class_boards() {
        let residual = condition_two_residual(&performed_repetitions(&offer, 3));
        assert!(residual.is_empty(), "{label}: {residual:?}");
    }
}

/// Aggravated Assault ("{3}{R}{R}: Untap all creatures you control. After this main phase, there
/// is an additional combat phase followed by an additional main phase. Activate only as a
/// sorcery."), Old Gnawbone ("Whenever a creature you control deals combat damage to a player,
/// create that many Treasure tokens."), Spined Wurm and five Treasures, driven to its offer.
fn assault_offer() -> GameState {
    let db = shared_card_db().expect("the fixture holds the Assault board");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    scenario.with_life(P1, 200);
    scenario.with_library_top(P0, &["Island"; 25]);
    scenario.with_library_top(P1, &["Island"; 25]);
    let assault = scenario.add_real_card(P0, "Aggravated Assault", Zone::Battlefield, db);
    let gnawbone = scenario.add_real_card(P0, "Old Gnawbone", Zone::Battlefield, db);
    let wurm = scenario.add_real_card(P0, "Spined Wurm", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    for id in [gnawbone, wurm] {
        let object = state.objects.get_mut(&id).expect("placed");
        object.entered_battlefield_turn = Some(state.turn_number.saturating_sub(1));
        object.summoning_sick = false;
    }
    crate::loop_period_remade_token_source::make_treasures(state, P0, 5);
    state.loop_detection = LoopDetectionMode::Interactive;
    let mut activated_at = None;
    for _ in 0..4000 {
        let state = runner.state();
        if crate::play_trace::is_offer(state) {
            return state.clone();
        }
        let combats = state.steps_started_this_turn.count(Phase::BeginCombat);
        let action = match &state.waiting_for {
            WaitingFor::Priority { player }
                if *player == P0
                    && state.stack.is_empty()
                    && matches!(state.phase, Phase::PreCombatMain | Phase::PostCombatMain)
                    && activated_at != Some(combats) =>
            {
                activated_at = Some(combats);
                GameAction::ActivateAbility {
                    source_id: assault,
                    ability_index: crate::play_trace::ability(state, assault, false),
                    payment_mode: CastPaymentMode::Auto,
                }
            }
            WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                GameAction::PassPriority
            }
            WaitingFor::ChooseManaColor { .. } => GameAction::ChooseManaColor {
                choice: engine::types::game_state::ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            },
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: if state.objects[&wurm].tapped {
                    vec![]
                } else {
                    vec![(wurm, engine::game::combat::AttackTarget::Player(P1))]
                },
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("the Assault drive has no answer to {other:?}"),
        };
        runner
            .act(action)
            .expect("the Assault drive's action is legal");
    }
    panic!("the Assault period was never offered");
}

/// CR 701.21a + CR 732.2a: the Assault period's Treasure sacrifices leave no residual; each
/// repetition leaves one more pending additional phase (CR 500.8), so condition 1 refuses.
#[test]
fn the_assault_residual_holds_no_sacrifice() {
    let captures = performed_repetitions(&assault_offer(), 3);
    let (s1, s2) = (&captures[0].start, &captures[0].end);
    let residual: Vec<String> =
        engine::analysis::repetition_delta::repetition_state_diff(&reapplied(s1, s2), s2)
            .iter()
            .map(ToString::to_string)
            .collect();
    assert!(
        !residual
            .iter()
            .any(|field| field == "sacrificed_permanents_this_turn"),
        "{residual:?}"
    );
    let probe = engine::analysis::repetition_delta::probe_certification_for_tests(
        [&captures[0].start, &captures[1].start, &captures[2].start],
        GameState::clone,
        P0,
        |_| {},
    )
    .expect("one shape");
    assert!(!probe.condition_one);
}

/// The take of `count` from `offer`, batched and performed one by one, with the take's cost record.
fn take_both_ways(
    offer: &GameState,
    count: u32,
) -> (
    GameState,
    GameState,
    engine::game::perf_counters::TakeCostRecord,
) {
    let mut batched = offer.clone();
    let from = engine::game::perf_counters::take_cost_records().len();
    crate::loop_period_remade_token_source::take_recorded(&mut batched, count);
    let record = engine::game::perf_counters::take_cost_records()
        .into_iter()
        .nth(from)
        .expect("the take recorded its cost");
    let mut performed = offer.clone();
    {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        crate::loop_period_remade_token_source::take_recorded(&mut performed, count);
    }
    (batched, performed, record)
}

/// CR 608.2h: Phyrexian Altar's sacrifice captures last known information each repetition through
/// a routed command, so each class take applies every repetition past the three it measures and
/// reaches what performing it reaches.
#[test]
fn class_takes_apply_their_middle_repetitions() {
    for (label, lives) in [("Aetherflux", [30, 65]), ("two Reservoirs", [40, 110])] {
        let (_, offer) = class_boards()
            .into_iter()
            .find(|(board, _)| *board == label)
            .expect("the board");
        for (count, life) in [3, 8].into_iter().zip(lives) {
            let (batched, performed, record) = take_both_ways(&offer, count);
            assert_eq!(record.applied, count - 3, "{label} n={count}");
            assert_eq!(
                engine::analysis::repetition_delta::repetition_state_diff(&batched, &performed),
                vec![],
                "{label} n={count}"
            );
            assert_eq!(batched.players[0].life, life, "{label} n={count}");
        }
    }
}

/// Ajani's Pridemate ("Whenever you gain life, put a +1/+1 counter on this creature.") beside
/// Zulaport Cutthroat grows each repetition, and certification carries the growth.
#[test]
fn a_growing_pridemate_period_is_certified() {
    let offer = altar_offer(&["Ajani's Pridemate", "Zulaport Cutthroat"]);
    let captures = performed_repetitions(&offer, 3);
    let frames = [&captures[0].start, &captures[1].start, &captures[2].start];
    assert!(engine::analysis::repetition_delta::certify(frames, GameState::clone, P0).is_some());
    assert_eq!(condition_two_residual(&captures), Vec::<String>::new());
}

fn state_round_trip(state: &GameState) -> GameState {
    serde_json::from_str(&serde_json::to_string(state).expect("the state serializes"))
        .expect("the state deserializes")
}

/// CR 400.3 under Dandân: a card cast from exile by the other seat is rebound to its caster, and
/// the rebinding round-trips with the state; under Standard the owner stays.
#[test]
fn an_exile_cast_round_trips_its_rebound_owner() {
    use engine::types::ability::{
        CardPlayMode, CastingPermission, Duration, PlayFromExileProvenance,
    };
    let db = shared_card_db().expect("the fixture holds Lightning Bolt");
    for format in [
        crate::dandan_filter_owner_axis::dandan(),
        engine::types::format::FormatConfig::standard(),
    ] {
        let shared = format == crate::dandan_filter_owner_axis::dandan();
        let mut scenario = crate::dandan_filter_owner_axis::scenario(format);
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Exile, db);
        let mut runner = crate::dandan_filter_owner_axis::start(scenario, P1);
        runner
            .state_mut()
            .objects
            .get_mut(&bolt)
            .expect("Bolt")
            .casting_permissions
            .push(CastingPermission::PlayFromExile {
                provenance: PlayFromExileProvenance::Impulse,
                duration: Duration::UntilEndOfTurn,
                granted_to: P1,
                mode: CardPlayMode::Cast,
                frequency: engine::types::statics::CastFrequency::Unlimited,
                source_id: None,
                source_name: None,
                invalidation: None,
                exiled_by_ability_controller: None,
                mana_spend_permission: None,
                graveyard_replacement: None,
                card_filter: None,
                play_window: None,
                single_use_group: None,
                single_use: false,
                cast_cost_modifier: None,
                alt_ability_cost: None,
                without_paying_mana_cost: false,
                land_enter_tapped: engine::types::zones::EtbTapState::Unspecified,
            });
        let before = runner.state().clone();
        let commit = runner.cast(bolt).target_player(P0).commit();
        let after = commit.state().clone();
        let owner = if shared { P1 } else { P0 };
        let restored = state_round_trip(&after);
        assert_eq!(restored.objects[&bolt].zone, Zone::Stack);
        assert_eq!(restored.objects[&bolt].owner, owner);
        let rebound: Vec<_> = journaled(&before, &after, |command| match command {
            ResolvedRulesCommand::ZoneChange(change) if change.object.object_id == bolt => {
                Some(change.rebound_from)
            }
            _ => None,
        });
        assert_eq!(rebound, [shared.then_some(P0)]);
    }
}

/// CR 701.67a + CR 733.1: Geyser Leaper's "Waterbend {4}: Draw a card, then discard a card."
/// cancelled after a Grizzly Bears tap: the activation has no cast reversal, so its marker leaves
/// the pool as a journaled loss, re-applied with the Bears untapped.
#[test]
fn a_cancelled_waterbend_activation_loses_its_marker() {
    let db = shared_card_db().expect("the fixture holds Geyser Leaper");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let leaper = scenario.add_real_card(P0, "Geyser Leaper", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    let start = runner.state().clone();
    let index = crate::play_trace::ability(&start, leaper, false);
    runner
        .act(GameAction::ActivateAbility {
            source_id: leaper,
            ability_index: index,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("the waterbend activation is announced");
    runner
        .act(GameAction::TapForConvoke {
            object_id: bears,
            mana_type: ManaType::Colorless,
        })
        .expect("the Bears tap for the waterbend cost");
    assert_eq!(markers(runner.state()).len(), 1, "reach: one marker");
    runner
        .act(GameAction::CancelCast)
        .expect("the activation cancels");
    let end = runner.state().clone();
    assert!(markers(&end).is_empty());
    assert!(!end.objects[&bears].tapped);
    assert_eq!(pool_edit_units(&start, &end), [PoolUnitEdit::Lost]);
    let replay = reapplied(&start, &end);
    assert_eq!(replay.players[0].mana_pool, end.players[0].mana_pool);
    assert!(!replay.objects[&bears].tapped);
}

/// CR 730.3 + CR 400.7: Gemrazer cast for its mutate cost under Grizzly Bears; when the pile
/// dies, the Gemrazer card reaches the graveyard as a new object with no record of its cast.
#[test]
fn a_mutated_pile_component_forgets_its_cast_as_it_dies() {
    let db = shared_card_db().expect("the fixture holds Gemrazer");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db);
    let host = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let offered = engine::ai_support::legal_actions(runner.state())
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == gemrazer)
        })
        .expect("the mutate cast is offered");
    runner.act(offered).expect("the mutate cast is accepted");
    assert!(runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.id == gemrazer));
    runner.advance_until_stack_empty();
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: engine::game::merge::MergeSide::Bottom,
        })
        .expect("the merge placement is accepted");
    runner.advance_until_stack_empty();
    assert!(runner.state().objects[&host]
        .merged_components
        .contains(&gemrazer));
    assert_eq!(
        runner.state().objects[&gemrazer].cast_from_zone,
        Some(Zone::Hand)
    );

    let mut events = Vec::new();
    zones::move_to_zone(runner.state_mut(), host, Zone::Graveyard, &mut events);
    let card = &runner.state().objects[&gemrazer];
    assert_eq!(card.zone, Zone::Graveyard);
    assert_eq!(card.cast_from_zone, None);
    assert_eq!(card.cast_controller, None);
    assert!(card.cast_spell_keywords.is_empty());
    assert_eq!(card.colors_spent_to_cast.green, 0);
    assert_eq!(card.mana_spent_to_cast_amount, 0);
    assert_eq!(
        (
            card.layer_base_power(Reader::Outside),
            card.layer_base_toughness(Reader::Outside)
        ),
        (Some(4), Some(4))
    );
}

/// CR 400.7: Adorable Kitten enters under Dr. Julius Jumblemorph, which combines Monkey- from
/// P0's graveyard with it; the card leaves the graveyard as a new object, so this turn's
/// discard mark stays with the card that was discarded.
#[test]
fn an_augmenting_card_forgets_its_discard_as_it_combines() {
    let db = shared_card_db().expect("the fixture holds Dr. Julius Jumblemorph");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Dr. Julius Jumblemorph", Zone::Battlefield, db);
    let monkey = scenario.add_real_card(P0, "Monkey-", Zone::Graveyard, db);
    let kitten = scenario.add_real_card(P0, "Adorable Kitten", Zone::Hand, db);
    scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let turn = runner.state().turn_number;
    runner
        .state_mut()
        .objects
        .get_mut(&monkey)
        .expect("Monkey- is in the graveyard")
        .discarded_turn = Some(turn);

    crate::play_trace::cast(&mut runner, kitten, vec![], CastPaymentMode::Auto);
    let ids = [monkey];
    let combine = |action: &GameAction| {
        crate::play_trace::names(&ids)(action)
            + i32::from(matches!(
                action,
                GameAction::DecideOptionalEffect { accept: true }
            ))
    };
    crate::play_trace::settle(&mut runner, &combine);
    let state = runner.state();
    assert!(state.objects[&kitten].merged_components.contains(&monkey));
    assert_eq!(state.objects[&monkey].discarded_turn, None);
}

/// CR 611.3c: a Forest played beside Nature's Revolt ("All lands are 2/2 creatures that are still
/// lands.") enters as a creature, so the battlefield-entry row Gyome, Master Chef counts ("the
/// number of nontoken creatures you had enter the battlefield under your control this turn") reads
/// Creature, live and replayed from the journal.
#[test]
fn an_entry_row_takes_its_entry_time_types_live_and_replayed() {
    use engine::types::card_type::CoreType;
    let db = shared_card_db().expect("the fixture holds Nature's Revolt and Forest");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Nature's Revolt", Zone::Battlefield, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let mut runner = scenario.build();
    let before = runner.state().clone();
    let card_id = before.objects[&forest].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: forest,
            card_id,
        })
        .expect("the Forest is played");
    let after = runner.state().clone();
    let entry_types = |state: &GameState| {
        let entry = state
            .battlefield_entries_this_turn
            .back()
            .expect("the Forest's entry row");
        assert_eq!(entry.object_id, forest);
        entry.core_types.clone()
    };

    assert!(entry_types(&after).contains(&CoreType::Creature), "live");
    assert_eq!(
        entry_types(&reapplied(&before, &after)),
        entry_types(&after),
        "replayed"
    );
    let rewrites = journaled(&before, &after, |command| match command {
        ResolvedRulesCommand::ZoneRecord(command) => match &command.edit {
            ResolvedZoneRecordEdit::Rewrite {
                battlefield_entry: Some(row),
                ..
            } => Some(row.clone()),
            _ => None,
        },
        _ => None,
    });
    assert!(
        matches!(rewrites.as_slice(), [row]
            if !row.expected_old.core_types.contains(&CoreType::Creature)
                && row.resulting.core_types.contains(&CoreType::Creature)),
        "the rewrite is journaled once: {rewrites:?}"
    );
}

/// CR 119.3 + CR 614.1a + CR 608.2c: Zulaport Cutthroat ("Whenever this creature or another
/// creature you control dies, each opponent loses 1 life and you gain 1 life.") beside Phial of
/// Galadriel ("If you would gain life while you have 5 or less life, you gain twice that much life
/// instead."): each sacrifice gains P0 1 life, doubled at 5 or less. A resolution's leftover "that
/// much" is not a precondition of the next, so a take applies every repetition past its measured
/// ones and its doubled ones. From 3 the loop is offered at 5 (P1 at 199), so 15 repetitions leave
/// P0 at 5 + 2 + 14 = 21 and P1 at 184.
#[test]
fn a_resolutions_leftover_amount_does_not_refuse_the_next_repetition() {
    let payoffs = ["Zulaport Cutthroat", "Phial of Galadriel"];
    for (life, applied, p1) in [(3, 10, Some(184)), (5, 12, None), (1, 9, None)] {
        let offer = altar_offer_at(&payoffs, Some(life));
        let (batched, performed, record) = take_both_ways(&offer, 15);
        assert!(record.applied > 0, "reach: P0 at {life}");
        assert_eq!(record.applied, applied, "P0 at {life}");
        assert_eq!(
            engine::analysis::repetition_delta::repetition_state_diff(&batched, &performed),
            vec![],
            "P0 at {life}"
        );
        if let Some(p1) = p1 {
            assert_eq!(offer.players[0].life, 5, "the offer stands at 5");
            assert_eq!(batched.players[0].life, 21);
            assert_eq!(batched.players[1].life, p1);
        }
    }
}
