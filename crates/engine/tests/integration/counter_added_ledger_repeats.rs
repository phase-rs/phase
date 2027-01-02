//! CR 122.6: the turn's counter-placement ledger keeps identical placement events once, with a
//! repeat count, and every reader answers as if each event were recorded on its own.

use engine::game::filter::{
    matches_target_filter, matches_target_filter_on_counter_added_record, FilterContext,
};
use engine::game::keywords::has_keyword;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::perf_counters::period_batch_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityKind, Comparator, CountScope, Effect, FilterProp, PtStat, PtValueScope, QuantityExpr,
    TargetFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::counter::{CounterMatch, CounterType};
use engine::types::game_state::{
    CastPaymentMode, CounterAddedLedger, GameState, LoopDetectionMode, RecordEachCounterPlacement,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const HORNBEETLE: &str = "At the beginning of your end step, create a 1/1 green Insect creature token for each +1/+1 counter you've put on creatures under your control this turn.";
const PALADIN: &str = "As long as you've put one or more +1/+1 counters on a creature this turn, this creature has trample and lifelink.\n{1}{G}{W}: Target creature you control with a +1/+1 counter on it gains trample and lifelink until end of turn.";

fn life_gain_index(runner: &GameRunner, feeder: ObjectId) -> usize {
    runner.state().objects[&feeder]
        .abilities
        .iter()
        .position(|a| {
            a.kind == AbilityKind::Activated && matches!(*a.effect, Effect::GainLife { .. })
        })
        .expect("Spike Feeder's life gain")
}

/// Spike Feeder's "Remove a +1/+1 counter from this creature: You gain 2 life." `times` times,
/// each making Archangel of Thune put a +1/+1 counter on each creature P0 controls.
fn gain_life(runner: &mut GameRunner, feeder: ObjectId, times: usize) {
    let index = life_gain_index(runner, feeder);
    for _ in 0..times {
        runner.activate(feeder, index).resolve();
        runner.advance_until_stack_empty();
    }
}

fn has(runner: &mut GameRunner, id: ObjectId, keyword: &Keyword) -> bool {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    has_keyword(&runner.state().objects[&id], keyword)
}

fn named(runner: &GameRunner, name: &str) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .filter(|id| runner.state().objects[id].name == name)
        .count()
}

fn plus_one_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

#[derive(Debug, PartialEq)]
struct Readings {
    all_hexproof: bool,
    paladin_trample_lifelink: bool,
    beast_flying: bool,
    faeries: usize,
    trumpeter_before_end: u32,
    trumpeter_after_end: u32,
    insects: usize,
}

/// The eight-reader board after `k` life gains; returns the readings and the ledger length.
fn read_board(k: usize) -> (Readings, usize) {
    let db = shared_card_db().expect("the checked-in fixture holds the printed cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let feeder = scenario.add_real_card(P0, "Spike Feeder", Zone::Battlefield, db);
    let thune = scenario.add_real_card(P0, "Archangel of Thune", Zone::Battlefield, db);
    let trumpeter = scenario.add_real_card(P0, "Fairgrounds Trumpeter", Zone::Battlefield, db);
    let hornbeetle = scenario
        .add_creature_from_oracle(P0, "Iridescent Hornbeetle", 3, 4, HORNBEETLE)
        .id();
    let loki = scenario.add_real_card(P0, "Kid Loki", Zone::Battlefield, db);
    let la_forge =
        scenario.add_real_card(P0, "La Forge, Thoughtful as Ever", Zone::Battlefield, db);
    let paladin = scenario
        .add_creature_from_oracle(P0, "Sigardian Paladin", 4, 4, PALADIN)
        .id();
    let beast = scenario.add_real_card(P0, "Beast, Erudite Aerialist", Zone::Battlefield, db);
    let mut runner = scenario.build();
    gain_life(&mut runner, feeder, k);

    let creatures = [
        feeder, thune, trumpeter, hornbeetle, loki, la_forge, paladin, beast,
    ];
    let all_hexproof = creatures
        .iter()
        .all(|&c| has(&mut runner, c, &Keyword::Hexproof));
    let paladin_trample_lifelink = has(&mut runner, paladin, &Keyword::Trample)
        && has(&mut runner, paladin, &Keyword::Lifelink);
    let beast_flying = has(&mut runner, beast, &Keyword::Flying);
    let ledger_len = runner.state().counter_added_this_turn.len();

    let tap = runner.state().objects[&la_forge]
        .abilities
        .iter()
        .position(|a| a.kind == AbilityKind::Activated)
        .expect("La Forge's tap ability");
    runner.activate(la_forge, tap).resolve();
    runner.advance_until_stack_empty();
    let faeries = named(&runner, "Faerie Token");

    let trumpeter_before_end = plus_one_counters(&runner, trumpeter);
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End, "reach: the end step");
    runner.advance_until_stack_empty();
    let readings = Readings {
        all_hexproof,
        paladin_trample_lifelink,
        beast_flying,
        faeries,
        trumpeter_before_end,
        trumpeter_after_end: plus_one_counters(&runner, trumpeter),
        insects: named(&runner, "Insect Token"),
    };
    (readings, ledger_len)
}

#[test]
fn every_reader_answers_alike_with_merged_and_per_event_ledgers() {
    const K: usize = 3;
    // From the cards: Spike Feeder enters with two counters, then each life gain puts one on
    // each of the eight creatures, so Hornbeetle counts 2 + 8k and Trumpeter has k before its
    // own end-step counter.
    let expected = Readings {
        all_hexproof: true,
        paladin_trample_lifelink: true,
        beast_flying: true,
        faeries: 8,
        trumpeter_before_end: K as u32,
        trumpeter_after_end: K as u32 + 1,
        insects: 2 + 8 * K,
    };
    let (merged, merged_len) = read_board(K);
    let (per_event, per_event_len) = {
        let _each = RecordEachCounterPlacement::enter();
        read_board(K)
    };
    assert_eq!(merged, expected);
    assert_eq!(per_event, expected);
    assert!(
        merged_len < per_event_len,
        "{merged_len} vs {per_event_len}"
    );
}

struct SpikeThune {
    runner: GameRunner,
    feeder: ObjectId,
    thune: ObjectId,
}

fn spike_thune_after_three_gains() -> SpikeThune {
    let db = shared_card_db().expect("the checked-in fixture holds both cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let feeder = scenario.add_real_card(P0, "Spike Feeder", Zone::Battlefield, db);
    let thune = scenario.add_real_card(P0, "Archangel of Thune", Zone::Battlefield, db);
    let mut runner = scenario.build();
    gain_life(&mut runner, feeder, 3);
    SpikeThune {
        runner,
        feeder,
        thune,
    }
}

fn entries_of(ledger: &CounterAddedLedger, id: ObjectId) -> Vec<(u32, u32)> {
    ledger
        .entries()
        .iter()
        .filter(|entry| entry.record.object_id == id)
        .map(|entry| (entry.record.count, entry.repeats.get()))
        .collect()
}

#[test]
fn identical_placements_merge_and_a_different_count_stays_apart() {
    let board = spike_thune_after_three_gains();
    let ledger = &board.runner.state().counter_added_this_turn;
    assert_eq!(entries_of(ledger, board.feeder), vec![(2, 1), (1, 3)]);
    assert_eq!(entries_of(ledger, board.thune), vec![(1, 3)]);
    assert_eq!(ledger.len(), 3);
}

fn put_this_turn(count: u32) -> TargetFilter {
    TypedFilter::creature()
        .properties(vec![FilterProp::CountersPutOnThisTurn {
            actor: CountScope::Controller,
            counters: CounterMatch::OfType(CounterType::Plus1Plus1),
            comparator: Comparator::EQ,
            count,
        }])
        .into()
}

#[test]
fn counters_put_this_turn_sums_count_times_repeats() {
    let board = spike_thune_after_three_gains();
    let state = board.runner.state();
    let ctx = FilterContext::from_source(state, board.feeder);
    assert!(matches_target_filter(
        state,
        board.feeder,
        &put_this_turn(5),
        &ctx
    ));
    assert!(!matches_target_filter(
        state,
        board.feeder,
        &put_this_turn(4),
        &ctx
    ));
}

#[test]
fn a_placement_after_a_restore_merges_with_the_identical_one_before_it() {
    let mut board = spike_thune_after_three_gains();
    let json = serde_json::to_string(board.runner.state()).expect("serialize state");
    *board.runner.state_mut() = serde_json::from_str::<GameState>(&json).expect("restore");
    gain_life(&mut board.runner, board.feeder, 1);
    let ledger = &board.runner.state().counter_added_this_turn;
    assert_eq!(entries_of(ledger, board.feeder), vec![(2, 1), (1, 4)]);
    assert_eq!(entries_of(ledger, board.thune), vec![(1, 4)]);
    assert_eq!(ledger.len(), 3);
}

/// CR 122.6: no printed ledger reader's recipient filter tests power, toughness or counters; the nearest is Iridescent Hornbeetle's "creatures under your control", so these filters are synthetic.
#[test]
fn a_record_filter_reading_power_or_counters_fails_closed() {
    let board = spike_thune_after_three_gains();
    let state = board.runner.state();
    let ctx = FilterContext::from_source(state, board.feeder);
    let record = &state
        .counter_added_this_turn
        .entries()
        .iter()
        .find(|entry| entry.record.object_id == board.feeder && entry.record.count == 2)
        .expect("Spike Feeder's entering counters")
        .record;
    let creature_with = |prop: FilterProp| -> TargetFilter {
        TypedFilter::creature().properties(vec![prop]).into()
    };
    assert!(matches_target_filter_on_counter_added_record(
        state,
        record,
        &TypedFilter::creature().into(),
        &ctx
    ));
    let power_at_most_two = creature_with(FilterProp::PtComparison {
        stat: PtStat::Power,
        scope: PtValueScope::Current,
        comparator: Comparator::LE,
        value: QuantityExpr::Fixed { value: 2 },
    });
    let counterless = creature_with(FilterProp::Counters {
        counters: CounterMatch::Any,
        comparator: Comparator::EQ,
        count: QuantityExpr::Fixed { value: 0 },
    });
    let unmodified = creature_with(FilterProp::Not {
        prop: Box::new(FilterProp::Modified),
    });
    for filter in [power_at_most_two, counterless, unmodified] {
        assert!(
            !matches_target_filter_on_counter_added_record(state, record, &filter, &ctx),
            "{filter:?}"
        );
    }
}

#[test]
fn a_saved_ledger_without_repeats_restores_one_event_per_entry() {
    let board = spike_thune_after_three_gains();
    let live = &board.runner.state().counter_added_this_turn;
    let json = serde_json::to_value(live).expect("serialize ledger");
    let roundtrip: CounterAddedLedger = serde_json::from_value(json.clone()).expect("roundtrip");
    assert_eq!(&roundtrip, live);

    let mut legacy = json.clone();
    for entry in legacy.as_array_mut().expect("entries") {
        let entry = entry.as_object_mut().expect("entry object");
        entry.remove("repeats");
        entry.insert("power".into(), serde_json::json!(3));
        entry.insert("toughness".into(), serde_json::json!(3));
        entry.insert("counters".into(), serde_json::json!({ "P1P1": 2 }));
    }
    let restored: CounterAddedLedger = serde_json::from_value(legacy).expect("legacy loads");
    assert_eq!(restored.len(), live.len());
    for (restored, live) in restored.entries().iter().zip(live.entries()) {
        assert_eq!(restored.repeats.get(), 1);
        assert_eq!(restored.record, live.record);
    }

    let mut zero = json;
    zero[0]["repeats"] = serde_json::json!(0);
    assert!(serde_json::from_value::<CounterAddedLedger>(zero).is_err());
}

/// Viscera Seer ("Sacrifice a creature: Scry 1.") sacrifices Kitchen Finks, which persists past
/// Vizier of Remedies and gains 2 life on entering, so Archangel of Thune puts a +1/+1 counter on
/// each creature, the returned Finks included.
fn sacrifice_finks(runner: &mut GameRunner, seer: ObjectId, finks: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: seer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Viscera Seer activates");
    for _ in 0..64 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::PayCost { .. } => GameAction::SelectCards { cards: vec![finks] },
            WaitingFor::ScryChoice { cards, .. } => GameAction::SelectCards { cards },
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the loop's answer is legal");
    }
    panic!("the sacrifice never settled");
}

/// CR 122.6 + CR 400.7: each returned Kitchen Finks is a new object, so recording Archangel of
/// Thune's counters on it compares at most twice the ledger entries over 2k returns as over k.
#[test]
fn counters_on_a_re_entered_recipient_record_in_work_linear_in_its_returns() {
    let [few, many] = [8u32, 16].map(|returns| {
        let db = shared_card_db().expect("the checked-in fixture holds the printed cards");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let finks = scenario.add_real_card(P0, "Kitchen Finks", Zone::Battlefield, db);
        let seer = scenario.add_real_card(P0, "Viscera Seer", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Vizier of Remedies", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Archangel of Thune", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Off;
        sacrifice_finks(&mut runner, seer, finks);
        let incarnation = runner.state().objects[&finks].incarnation;
        let entries = runner.state().counter_added_this_turn.len();
        let before = period_batch_counters();
        for _ in 0..returns {
            sacrifice_finks(&mut runner, seer, finks);
        }
        let compares = period_batch_counters().since(before).ledger_compares;
        let state = runner.state();
        assert_eq!(
            state.objects[&finks].incarnation - incarnation,
            2 * u64::from(returns),
            "reach: each sacrifice moves Finks out and back"
        );
        assert_eq!(
            state.counter_added_this_turn.len() - entries,
            returns as usize,
            "one new entry per returned Finks"
        );
        assert!(compares >= 3 * u64::from(returns), "reach: {compares}");
        compares
    });
    assert!(many <= 2 * few, "{few} vs {many}");
}
