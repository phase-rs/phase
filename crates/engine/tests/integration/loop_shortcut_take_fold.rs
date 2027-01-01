//! CR 733.1b: a steady take folds the repetitions between its first and last applied one, on
//! Spike Feeder ("Remove a +1/+1 counter from this creature: You gain 2 life."), Archangel of
//! Thune ("Whenever you gain life, put a +1/+1 counter on each creature you control.") and N
//! Grizzly Bears.

use super::support::shared_card_db;
use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::game::object_reads::Reader;
use engine::game::perf_counters::{
    period_batch_counters, take_cost_records, PeriodBatchCounters, TakeCostRecord,
};
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, Effect};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, LoopDetectionMode, WaitingFor};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// The Spike Feeder board with `bears` Grizzly Bears and the `beside` cards, at its loop-shortcut
/// offer.
fn offer(bears: u32, beside: &[&str]) -> GameState {
    offer_at_life(20, bears, beside)
}

/// [`offer`] with the activating player at `life`.
fn offer_at_life(life: i32, bears: u32, beside: &[&str]) -> GameState {
    let db = shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, life);
    let feeder = scenario.add_real_card(P0, "Spike Feeder", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Archangel of Thune", Zone::Battlefield, db);
    for _ in 0..bears {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    }
    for name in beside {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    runner
        .state_mut()
        .objects
        .get_mut(&feeder)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, 2);
    let ability_index = runner.state().objects[&feeder]
        .abilities
        .iter()
        .position(|ability| {
            matches!(&*ability.effect, Effect::GainLife { .. })
                && matches!(ability.cost, Some(AbilityCost::RemoveCounter { .. }))
        })
        .expect("Spike Feeder's life ability");
    for _ in 0..8 {
        runner
            .act(GameAction::ActivateAbility {
                source_id: feeder,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        for _ in 0..20 {
            match &runner.state().waiting_for {
                WaitingFor::LoopShortcut { .. } => return runner.state().clone(),
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
                WaitingFor::Priority { .. } => {}
                other => panic!("the Spike Feeder loop prompts only for priority, not {other:?}"),
            }
            runner.act(GameAction::PassPriority).unwrap();
        }
    }
    panic!("no offer with {bears} bears");
}

/// Declares `count` from `state` and accepts until the take ends, returning its events.
fn declare_and_accept(state: &mut GameState, count: u32) -> Vec<GameEvent> {
    let mut events = engine::game::engine::apply(
        state,
        P0,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        },
    )
    .unwrap()
    .events;
    while let WaitingFor::RespondToShortcut { player, .. } = state.waiting_for.clone() {
        events.extend(
            engine::game::engine::apply(
                state,
                player,
                GameAction::RespondToShortcut {
                    response: ShortcutResponse::Accept,
                },
            )
            .unwrap()
            .events,
        );
    }
    events
}

struct Taken {
    state: GameState,
    batch: PeriodBatchCounters,
    record: TakeCostRecord,
}

fn take(offer: &GameState, count: u32) -> Taken {
    let mut runner = GameRunner::from_state(offer.clone());
    let before = period_batch_counters();
    runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        })
        .unwrap();
    while let WaitingFor::RespondToShortcut { .. } = runner.state().waiting_for {
        runner
            .act(GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            })
            .unwrap();
    }
    let batch = period_batch_counters().since(before);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    Taken {
        state: runner.state().clone(),
        batch,
        record: take_cost_records().pop().expect("a take record"),
    }
}

/// CR 733.1b: a take's work grows with the distances it plays a repetition at, each twice the one
/// before, so a take of 1000 does less than three times the work of a take of 20, and leaves as
/// many counter ledger entries.
#[test]
fn a_folded_take_of_1000_does_less_than_three_times_the_work_of_20() {
    let offer = offer(100, &[]);
    let [short, long] = [20, 1000].map(|count| {
        let taken = take(&offer, count);
        assert_eq!(taken.record.delivered, count);
        assert!(taken.batch.folded > 0, "{count}: {:?}", taken.batch);
        taken
    });
    for (short, long) in [
        (short.batch.slice_commands, long.batch.slice_commands),
        (short.batch.recorded, long.batch.recorded),
        (short.batch.settled, long.batch.settled),
    ] {
        assert!(short > 0 && long < 3 * short, "{short} against {long}");
    }
    assert_eq!(
        short.state.counter_added_this_turn.len(),
        long.state.counter_added_this_turn.len()
    );
}

/// CR 733.1b: a folded repetition re-appends as many kept records with 100 bears as with 50.
#[test]
fn a_folded_repetition_re_appends_as_much_with_100_bears_as_with_50() {
    let [fifty, hundred] = [50, 100].map(|bears| {
        let taken = take(&offer(bears, &[]), 50);
        assert_eq!(taken.batch.folded, 31, "{bears}: {:?}", taken.batch);
        taken.batch.reappended
    });
    assert!(fifty > 0);
    assert_eq!(fifty, hundred);
}

/// CR 733.1b + CR 733.2a: a folded take reaches the state, the events and the deliveries of
/// performing every repetition; one too short to fold neither folds nor runs the fold check.
#[test]
fn a_take_reaches_what_performing_every_repetition_reaches_folded_or_not() {
    let rows = [(3, 50, 31), (0, 12, 1), (0, 11, 0), (0, 4, 0)];
    let folds = rows.map(|(bears, count, folded)| {
        let offer = offer(bears, &[]);
        let before = period_batch_counters();
        let (_, events, records) =
            crate::loop_shortcut::taken_both_ways(&offer, |state| declare_and_accept(state, count));
        let batch = period_batch_counters().since(before);
        assert!(!events.is_empty());
        assert_eq!(
            records.iter().map(|take| take.applied).collect::<Vec<_>>(),
            [count - 3],
            "{bears} bears, count {count}"
        );
        if folded == 0 {
            assert_eq!(batch.reappended, 0, "{bears} bears, count {count}");
        }
        batch.folded
    });
    assert_eq!(folds, rows.map(|(_, _, folded)| folded));
}

/// The offer of [`offer`] and the period-batch work it took.
fn metered_offer(bears: u32, beside: &[&str]) -> (GameState, PeriodBatchCounters) {
    let before = period_batch_counters();
    let offered = offer(bears, beside);
    let batch = period_batch_counters().since(before);
    match &offered.waiting_for {
        WaitingFor::LoopShortcut { schema, .. } => {
            assert_eq!(schema.iteration_count, IterationCount::Fixed(1000), "reach")
        }
        other => panic!("reach: an offer, not {other:?}"),
    }
    (offered, batch)
}

/// CR 733.2a: with 100 Bears each watch's crossing is tested over its two distinct offset pairs,
/// at the offer and at a take of 20.
#[test]
fn a_breakpoint_read_tests_each_distinct_offset_pair_once() {
    let bears = 100;
    let (offered, at_offer) = metered_offer(bears, &[]);
    let at_take = take(&offered, 20).batch;
    for batch in [at_offer, at_take] {
        assert!(
            batch.crossings_read >= u64::from(bears) + 3,
            "reach: {batch:?}"
        );
        assert_eq!(batch.pairs_tested, 2 * batch.crossings_read, "{batch:?}");
    }
}

/// `work` per window measured in `batch`, times 1000.
fn per_window(work: u64, batch: &PeriodBatchCounters) -> u64 {
    assert!(batch.performed > 0, "reach: {batch:?}");
    1000 * work / batch.performed
}

/// CR 733.2a: certifying a window reads at most twice the margins with 100 Bears as with 50, at
/// the offer and at a take of 20.
#[test]
fn a_certification_reads_margins_linearly_in_the_creature_count() {
    let [fifty, hundred] = [50, 100].map(|bears| {
        let (offered, at_offer) = metered_offer(bears, &[]);
        let taken = take(&offered, 20);
        assert_eq!(taken.batch.folded, 6, "reach: {bears}: {:?}", taken.batch);
        [
            per_window(at_offer.margins_read, &at_offer),
            taken.batch.margins_read,
        ]
    });
    for (fifty, hundred) in fifty.into_iter().zip(hundred) {
        assert!(hundred <= 2 * fifty, "{fifty} vs {hundred}");
    }
}

/// CR 122.6: recording the counters Archangel of Thune puts compares at most twice the ledger
/// entries with 100 Bears as with 50, at the offer and at a take of 20.
#[test]
fn a_repetition_records_its_counters_in_work_linear_in_the_creature_count() {
    let [fifty, hundred] = [50, 100].map(|bears| {
        let (offered, at_offer) = metered_offer(bears, &[]);
        let taken = take(&offered, 20);
        assert_eq!(taken.batch.folded, 6, "reach: {bears}: {:?}", taken.batch);
        [
            per_window(at_offer.ledger_compares, &at_offer),
            taken.batch.ledger_compares,
        ]
    });
    for (fifty, hundred) in fifty.into_iter().zip(hundred) {
        assert!(fifty >= 50, "reach: {fifty}");
        assert!(hundred <= 2 * fifty, "{fifty} vs {hundred}");
    }
}

/// CR 120.6 + CR 613.11: beside Zilortha, Strength Incarnate ("Lethal damage dealt to creatures
/// you control is determined by their power rather than their toughness.") every survival margin
/// is read at every boundary, so the margins a window reads grow faster than the creature count.
#[test]
fn a_power_basis_board_reads_every_survival_at_every_boundary() {
    let [fifty, hundred] = [50u32, 100].map(|bears| {
        let (_, batch) = metered_offer(bears, &["Zilortha, Strength Incarnate"]);
        let windows = batch.crossings_read / (u64::from(bears) + 4);
        assert!(windows > 0, "reach: {bears}: {batch:?}");
        assert_eq!(
            batch.crossings_read,
            windows * (u64::from(bears) + 4),
            "reach: {bears}: {batch:?}"
        );
        batch.margins_read / windows
    });
    assert!(hundred > 2 * fifty, "{fifty} vs {hundred}");
}

/// CR 733.2a: certifying the period finds each counter balance's growth in work linear in the
/// creature count, at the offer and at a take of 20.
#[test]
fn a_certification_finds_balance_growth_in_work_linear_in_the_creature_count() {
    let [fifty, hundred] = [50, 100].map(|bears| {
        let (offered, at_offer) = metered_offer(bears, &[]);
        let taken = take(&offered, 20);
        assert_eq!(taken.batch.folded, 6, "reach: {bears}: {:?}", taken.batch);
        [
            per_window(at_offer.balance_lookups, &at_offer),
            taken.batch.balance_lookups,
        ]
    });
    for (fifty, hundred) in fifty.into_iter().zip(hundred) {
        assert!(fifty >= 50, "reach: {fifty}");
        assert!(hundred <= 2 * fifty, "{fifty} vs {hundred}");
    }
}

/// CR 119.3: beside Burning-Tree Shaman ("Whenever a player activates an ability that isn't a
/// mana ability, this creature deals 1 damage to that player.") each repetition loses 1 life and
/// gains 2; a take near the life limit reaches what performing every repetition reaches, and
/// folds only while its summed gains cannot reach the limit.
#[test]
fn a_take_near_the_life_limit_reaches_what_performing_every_repetition_reaches() {
    let rows = [
        (20, 39, 20, 60),
        (i32::MAX - 40, 22, 6, i32::MAX - 17),
        (i32::MAX - 40, 39, 6, i32::MAX),
    ];
    let folds = rows.map(|(life, count, _, end)| {
        let offer = offer_at_life(life, 0, &["Burning-Tree Shaman"]);
        let before = period_batch_counters();
        let (state, _, _) =
            crate::loop_shortcut::taken_both_ways(&offer, |state| declare_and_accept(state, count));
        let batch = period_batch_counters().since(before);
        assert_eq!(state.players[0].life, end, "{life}, {count}");
        batch.folded
    });
    assert_eq!(folds, rows.map(|(_, _, folded, _)| folded));
}
