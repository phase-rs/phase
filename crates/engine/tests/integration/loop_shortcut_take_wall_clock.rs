//! Wall clock of loop-shortcut takes of 10 and 1000, printed and never asserted: the Spike Feeder
//! board with 100 Grizzly Bears, whose take folds, and Sprout Swarm, whose take does not.

use super::support::shared_card_db;
use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::game::object_reads::Reader;
use engine::game::perf_counters::take_cost_records;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, Effect};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, GameState, LoopDetectionMode, WaitingFor};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use std::time::Instant;

const COUNTS: [u32; 2] = [10, 1000];
const TAKES: usize = 7;

fn spike_offer(bears: u32) -> GameState {
    spike_offer_timed(bears).0
}

/// The offer state and the seconds the action that produced it took.
fn spike_offer_timed(bears: u32) -> (GameState, f64) {
    let db = shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    let feeder = scenario.add_real_card(P0, "Spike Feeder", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Archangel of Thune", Zone::Battlefield, db);
    for _ in 0..bears {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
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
        let mut started = Instant::now();
        runner
            .act(GameAction::ActivateAbility {
                source_id: feeder,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        for _ in 0..20 {
            match &runner.state().waiting_for {
                WaitingFor::LoopShortcut { .. } => {
                    return (runner.state().clone(), started.elapsed().as_secs_f64());
                }
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
                WaitingFor::Priority { .. } => {}
                other => panic!("the Spike Feeder loop prompts only for priority, not {other:?}"),
            }
            started = Instant::now();
            runner.act(GameAction::PassPriority).unwrap();
        }
    }
    panic!("no offer with {bears} bears");
}

fn sprout_offer() -> GameState {
    let (mut runner, sprout, fodder) = crate::loop_shortcut::sprout_swarm_scenario(4);
    runner
        .cast(sprout)
        .accept_optional()
        .convoke_with(&[fodder[0]])
        .commit()
        .resolve();
    let offer = runner.state().clone();
    assert!(matches!(offer.waiting_for, WaitingFor::LoopShortcut { .. }));
    offer
}

fn take_secs(offer: &GameState, count: u32) -> f64 {
    let mut runner = GameRunner::from_state(offer.clone());
    let started = Instant::now();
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
    let secs = started.elapsed().as_secs_f64();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        take_cost_records().pop().map(|take| take.delivered),
        Some(count)
    );
    secs
}

fn report(board: &str, offer: &GameState) {
    for count in COUNTS {
        let mut secs: Vec<f64> = (0..TAKES).map(|_| take_secs(offer, count)).collect();
        secs.sort_by(f64::total_cmp);
        println!(
            "take {board} count={count} median={:.4} min={:.4} max={:.4}",
            secs[TAKES / 2],
            secs[0],
            secs[TAKES - 1]
        );
    }
}

#[test]
#[ignore = "wall-clock report; run with --ignored --nocapture"]
fn take_wall_clock() {
    report("spike_thune_100_bears", &spike_offer(100));
    report("sprout_swarm", &sprout_offer());
}

const OFFER_BEARS: [u32; 2] = [100, 200];
const OFFERS: usize = 5;

#[test]
#[ignore = "wall-clock report; run with --ignored --nocapture"]
fn offer_wall_clock() {
    for bears in OFFER_BEARS {
        let mut secs: Vec<f64> = (0..OFFERS).map(|_| spike_offer_timed(bears).1).collect();
        secs.sort_by(f64::total_cmp);
        println!(
            "offer spike_thune_{bears}_bears median={:.4} min={:.4} max={:.4}",
            secs[OFFERS / 2],
            secs[0],
            secs[OFFERS - 1]
        );
    }
}
