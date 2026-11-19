//! Cast and zone-ledger writes journaled as resolved commands, re-applied from the journal.

use engine::analysis::repetition_delta::slice_between;
use engine::game::period_batch::apply_slice;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::resolved_commands::{
    PoolUnitEdit, ResolvedManaPoolEditCommand, ResolvedRulesCommand, ResolvedZoneRecordCommand,
    ResolvedZoneRecordEdit, ResolvedZoneRecordReplayInvariantError,
};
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
        applied.battlefield_entry_observations.get(&position),
        Some(&observation)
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
