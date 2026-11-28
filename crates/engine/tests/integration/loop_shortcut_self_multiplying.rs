//! CR 707.2 + CR 732.2a: a loop whose token copies each carry the trigger that made them is
//! offered, and its take performs every repetition.
//!
//! Board G: Scute Swarm, Retreat to Coralhelm, Budoka Gardener and Forests under P0, Azorius
//! Chancery in hand. One repetition activates the Gardener to put Chancery onto the battlefield;
//! landfall triggers each Scute and Retreat, Chancery's entry trigger returns Chancery, Retreat
//! untaps the Gardener, and each Scute makes a copy of itself at six or more lands.

use engine::analysis::resource::{ObjectGrowthVerdict, ResourceAxis};
use engine::game::engine::certify_object_growth_frames_for_tests;
use engine::game::perf_counters::{reset_take_cost, take_cost_records};
use engine::game::period_confirm::{confirm_for_tests, OfferRefusal};
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TapStateChange, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, LoopDetectionMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::loop_period_remade_token_source::take_recorded;
use crate::support::shared_card_db;

const SCUTE: &str = "Scute Swarm";

/// Bounds a runaway drive; no assertion reads it.
const BEAT_CAP: usize = 4000;

/// How the drive answers a landfall ordering prompt. `GameAction::OrderTriggers` places index 0
/// first, at the bottom, so it resolves last (CR 603.3b + CR 405.5).
#[derive(Clone, Copy, Debug)]
enum Order {
    /// The prompt's own order: Chancery's return resolves before every landfall trigger.
    Printed,
    /// Every Scute trigger on top, resolving while Chancery is still on the battlefield.
    ScuteFirst,
    /// The first Scute trigger at the bottom and the rest on top, Chancery's return between.
    Split,
}

impl Order {
    fn answer(self, names: &[&str]) -> Vec<usize> {
        let (scutes, others): (Vec<usize>, Vec<usize>) =
            (0..names.len()).partition(|&i| names[i] == SCUTE);
        match self {
            Order::Printed => (0..names.len()).collect(),
            Order::ScuteFirst => others.into_iter().chain(scutes).collect(),
            Order::Split if scutes.len() >= 2 => std::iter::once(scutes[0])
                .chain(others)
                .chain(scutes[1..].iter().copied())
                .collect(),
            Order::Split => (0..names.len()).collect(),
        }
    }
}

struct Board {
    runner: GameRunner,
    gardener: ObjectId,
    chancery: ObjectId,
}

fn board(scutes: usize, forests: usize, extra: &[&str], mode: LoopDetectionMode) -> Board {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..scutes {
        scenario.add_real_card(P0, SCUTE, Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Retreat to Coralhelm", Zone::Battlefield, db);
    for name in extra {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let gardener = scenario.add_real_card(P0, "Budoka Gardener", Zone::Battlefield, db);
    for _ in 0..forests {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let chancery = scenario.add_real_card(P0, "Azorius Chancery", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = mode;
    Board {
        runner,
        gardener,
        chancery,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Stop {
    Priority,
    Offer,
    Over,
}

impl Board {
    /// One repetition through `apply()`: the activation and every prompt it raises.
    fn repetition(&mut self, order: Order) -> Stop {
        self.runner
            .act(GameAction::ActivateAbility {
                source_id: self.gardener,
                ability_index: 0,
                payment_mode: CastPaymentMode::default(),
            })
            .expect("Budoka Gardener activates");
        for _ in 0..BEAT_CAP {
            let action = match self.runner.state().waiting_for.clone() {
                WaitingFor::LoopShortcut { .. } => return Stop::Offer,
                WaitingFor::GameOver { .. } => return Stop::Over,
                WaitingFor::Priority { .. } if self.runner.state().stack.is_empty() => {
                    return Stop::Priority
                }
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::OrderTriggers { triggers, .. } => {
                    let names: Vec<&str> =
                        triggers.iter().map(|t| t.source_name.as_str()).collect();
                    GameAction::OrderTriggers {
                        order: order.answer(&names),
                    }
                }
                WaitingFor::AbilityModeChoice { .. } => {
                    GameAction::SelectModes { indices: vec![0] }
                }
                WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                    let gardener = TargetRef::Object(self.gardener);
                    assert!(target_slots[0].legal_targets.contains(&gardener));
                    GameAction::SelectTargets {
                        targets: vec![gardener],
                    }
                }
                WaitingFor::ChooseOneOfBranch { branches, .. } => GameAction::ChooseBranch {
                    index: branches
                        .iter()
                        .position(|branch| {
                            matches!(
                                *branch.effect,
                                Effect::SetTapState {
                                    state: TapStateChange::Untap,
                                    ..
                                }
                            )
                        })
                        .expect("an untap branch"),
                },
                WaitingFor::OptionalEffectChoice { .. } => {
                    GameAction::DecideOptionalEffect { accept: true }
                }
                WaitingFor::EffectZoneChoice { cards, .. } => {
                    assert!(cards.contains(&self.chancery));
                    GameAction::SelectCards {
                        cards: vec![self.chancery],
                    }
                }
                other => panic!("the drive has no answer to {other:?}"),
            };
            self.runner
                .act(action)
                .unwrap_or_else(|error| panic!("rejected: {error:?}"));
        }
        panic!("the repetition did not end");
    }

    fn state(&self) -> &GameState {
        self.runner.state()
    }
}

fn named(state: &GameState, name: &str) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects.get(id).is_some_and(|o| o.name == name))
        .count()
}

/// The offer's unbounded axes, or `None` when nothing is offered.
fn offered_axes(state: &GameState) -> Option<Vec<ResourceAxis>> {
    match &state.waiting_for {
        WaitingFor::LoopShortcut { certificate, .. } => Some(certificate.unbounded.clone()),
        _ => None,
    }
}

/// Every refusal the confirmer gives the spans the trace names at `state`.
fn refusals(state: &GameState) -> Vec<OfferRefusal> {
    confirm_for_tests(state)
        .into_iter()
        .filter_map(|(_, verdict)| verdict.err())
        .collect()
}

/// Frames after each of `count` repetitions driven with detection off.
fn frames(scutes: usize, forests: usize, order: Order, count: usize) -> Vec<GameState> {
    let mut board = board(scutes, forests, &[], LoopDetectionMode::Off);
    (0..count)
        .map(|_| {
            assert_eq!(board.repetition(order), Stop::Priority);
            board.state().clone()
        })
        .collect()
}

/// O1 + O3: board G is offered after its first repetition, Scute triggers on top or not; a board
/// that never reaches six lands while a Scute resolves keeps one Scute and is offered too.
#[test]
fn a_self_multiplying_landfall_loop_is_offered_after_its_first_repetition() {
    let mut g = board(1, 6, &[], LoopDetectionMode::Interactive);
    assert_eq!(
        g.repetition(Order::Printed),
        Stop::Offer,
        "{:?}",
        refusals(g.state())
    );
    // CR 707.2: the copy has the landfall trigger.
    assert_eq!(named(g.state(), SCUTE), 2);
    assert_eq!(
        offered_axes(g.state()),
        Some(vec![ResourceAxis::TokensCreated])
    );

    // CR 603.3b: with five Forests, lands are six only while Chancery is on the battlefield, so
    // the recorded order decides whether the Scute triggers copy.
    let mut scute_first = board(1, 5, &[], LoopDetectionMode::Interactive);
    assert_eq!(
        scute_first.repetition(Order::ScuteFirst),
        Stop::Offer,
        "{:?}",
        refusals(scute_first.state())
    );
    assert_eq!(named(scute_first.state(), SCUTE), 2);

    let mut chancery_first = board(1, 5, &[], LoopDetectionMode::Interactive);
    assert_eq!(chancery_first.repetition(Order::Printed), Stop::Offer);
    assert_eq!(named(chancery_first.state(), SCUTE), 1);

    let mut g4 = board(1, 4, &[], LoopDetectionMode::Interactive);
    assert_eq!(g4.repetition(Order::Printed), Stop::Offer);
    assert_eq!(named(g4.state(), SCUTE), 1);
    assert_eq!(
        offered_axes(g4.state()),
        Some(vec![ResourceAxis::TokensCreated])
    );
}

/// T1 + O3: the take of three performs every repetition through the fallback replay; each
/// repetition doubles the Scutes (CR 707.2), and the replay saves no ordering preference.
#[test]
fn the_take_of_a_self_multiplying_loop_performs_every_repetition() {
    for (forests, order) in [(6, Order::Printed), (5, Order::ScuteFirst)] {
        let mut board = board(1, forests, &[], LoopDetectionMode::Interactive);
        assert_eq!(
            board.repetition(order),
            Stop::Offer,
            "{forests} Forests, {order:?}"
        );
        let offer = board.state().clone();
        assert_eq!(named(&offer, SCUTE), 2);
        reset_take_cost();
        take_recorded(board.runner.state_mut(), 3);
        let taken = board.state();
        assert_eq!(named(taken, SCUTE), 2 * 2usize.pow(3), "{forests} Forests");
        assert_eq!(
            taken.objects.len(),
            offer.objects.len() + 2 * (2usize.pow(3) - 1)
        );
        let records = take_cost_records();
        let record = records.last().expect("the take is recorded");
        assert_eq!(
            (
                record.count,
                record.delivered,
                record.cycles.len(),
                record.applied
            ),
            (3, 3, 3, 0)
        );
        // CR 732.2c: the take performs the record's choices; the player submitted no new order.
        assert_eq!(taken.decision_templates, offer.decision_templates);
    }
}

/// O4 at this tip: a split first order (CR 603.3b) is still offered, and its take makes every copy.
#[test]
fn a_split_first_order_is_offered_and_taken() {
    let mut g2 = board(2, 6, &[], LoopDetectionMode::Interactive);
    assert_eq!(
        g2.repetition(Order::Split),
        Stop::Offer,
        "{:?}",
        refusals(g2.state())
    );
    assert_eq!(named(g2.state(), SCUTE), 4);
    take_recorded(g2.runner.state_mut(), 3);
    assert_eq!(named(g2.state(), SCUTE), 4 * 2usize.pow(3));
}

/// O5: a self-multiplying period the counting replay would count is refused; the refusal is the
/// road's, not the cover's.
#[test]
fn a_self_multiplying_period_with_a_spend_is_refused() {
    let mut board = board(1, 6, &["Carnival of Souls"], LoopDetectionMode::Interactive);
    assert_eq!(board.repetition(Order::Printed), Stop::Priority);
    assert_eq!(named(board.state(), SCUTE), 2);
    let refused = refusals(board.state());
    assert!(
        refused.contains(&OfferRefusal::UncertifiedMultiplier),
        "{refused:?}"
    );
    assert!(
        !refused
            .iter()
            .any(|refusal| matches!(refusal, OfferRefusal::Cover(_))),
        "{refused:?}"
    );
}

/// C1 + C3: the cover certifies board G's frames, and a repetition that mints copies and Insects
/// is still refused by the single-class check.
#[test]
fn the_cover_admits_self_copies_of_one_class_only() {
    let g = frames(1, 6, Order::Printed, 3);
    let verdict = certify_object_growth_frames_for_tests([&g[0], &g[1], &g[2]], &[], P0);
    assert_eq!(verdict, ObjectGrowthVerdict::FodderGrowth([vec![], vec![]]));

    let mixed = frames(2, 5, Order::Split, 3);
    for (before, after) in [(&mixed[0], &mixed[1]), (&mixed[1], &mixed[2])] {
        assert!(named(after, SCUTE) > named(before, SCUTE));
        assert!(named(after, "Insect") > named(before, "Insect"));
    }
    let verdict =
        certify_object_growth_frames_for_tests([&mixed[0], &mixed[1], &mixed[2]], &[], P0);
    assert!(!verdict.certifies(), "{verdict:?}");
}
