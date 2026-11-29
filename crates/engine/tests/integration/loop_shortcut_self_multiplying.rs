//! CR 707.2 + CR 732.2a: a loop whose token copies each carry the trigger that made them is
//! offered, and its take performs every repetition.
//!
//! Board G: Scute Swarm, Retreat to Coralhelm, Budoka Gardener and Forests under P0, Azorius
//! Chancery in hand. One repetition activates the Gardener to put Chancery onto the battlefield;
//! landfall triggers each Scute and Retreat, Chancery's entry trigger returns Chancery, Retreat
//! untaps the Gardener, and each Scute makes a copy of itself at six or more lands.

use engine::analysis::decision_template::IterationCount;
use engine::analysis::repetition_delta::{
    certified_leaf_for_tests, layout_for_tests, GrowthLeaf, ObjectLaw, Placement,
};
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
    /// The period replay's answer to a `Printed` record (CR 603.3b): every further Scute trigger
    /// directly after the first.
    Grown,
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
            Order::Grown => (0..names.len())
                .filter(|&i| names[i] != SCUTE || Some(&i) == scutes.first())
                .flat_map(|i| match scutes.first() {
                    Some(&first) if i == first => scutes.clone(),
                    _ => vec![i],
                })
                .collect(),
        }
    }
}

struct Board {
    runner: GameRunner,
    gardener: ObjectId,
    chancery: ObjectId,
}

fn board(scutes: usize, forests: usize, extra: &[&str], mode: LoopDetectionMode) -> Board {
    built(Setup::G, scutes, forests, extra, mode)
}

/// Which variant of board G is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Setup {
    G,
    /// Gc: Azorius Chancery created first, so its id is below every other card's.
    ChanceryFirst,
    /// Gb: Scute Swarm created first in hand and cast with three Forests before the loop, so its
    /// id is below Budoka Gardener's while its battlefield place follows the Gardener's.
    ScuteCast,
}

fn built(
    setup: Setup,
    scutes: usize,
    forests: usize,
    extra: &[&str],
    mode: LoopDetectionMode,
) -> Board {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let early_chancery = (setup == Setup::ChanceryFirst)
        .then(|| scenario.add_real_card(P0, "Azorius Chancery", Zone::Hand, db));
    let cast =
        (setup == Setup::ScuteCast).then(|| scenario.add_real_card(P0, SCUTE, Zone::Hand, db));
    for _ in 0..scutes - usize::from(cast.is_some()) {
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
    let chancery = early_chancery
        .unwrap_or_else(|| scenario.add_real_card(P0, "Azorius Chancery", Zone::Hand, db));
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = mode;
    if let Some(scute) = cast {
        let card_id = runner.state().objects[&scute].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: scute,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Scute Swarm is cast");
        while !runner.state().stack.is_empty() {
            runner
                .act(GameAction::PassPriority)
                .expect("the cast resolves");
        }
        assert!(runner.state().battlefield.contains(&scute));
    }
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

/// The offered count, or `None` when nothing is offered.
fn offered_count(state: &GameState) -> Option<IterationCount> {
    match &state.waiting_for {
        WaitingFor::LoopShortcut { schema, .. } => Some(schema.iteration_count.clone()),
        _ => None,
    }
}

/// Frames after each of `count` repetitions driven with detection off.
fn frames(scutes: usize, forests: usize, order: Order, count: usize) -> Vec<GameState> {
    setup_frames(Setup::G, scutes, forests, order, count)
}

fn setup_frames(
    setup: Setup,
    scutes: usize,
    forests: usize,
    order: Order,
    count: usize,
) -> Vec<GameState> {
    let mut board = built(setup, scutes, forests, &[], LoopDetectionMode::Off);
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

/// O4: a split first order (CR 603.3b) leaves a repetition two runs of Scute triggers, which no
/// multiplying law certifies, so it is not offered; the identity order on the same board is,
/// at the count its four Scutes' copies fit under the object ceiling: 4(2^k − 1) ≤ 16 000.
#[test]
fn a_split_first_order_is_refused_and_the_identity_order_offered() {
    let mut split = board(2, 6, &[], LoopDetectionMode::Interactive);
    assert_eq!(split.repetition(Order::Split), Stop::Priority);
    assert_eq!(named(split.state(), SCUTE), 4);
    let refused = refusals(split.state());
    assert!(
        refused.contains(&OfferRefusal::UncertifiedMultiplier),
        "{refused:?}"
    );

    let mut identity = board(2, 6, &[], LoopDetectionMode::Interactive);
    assert_eq!(identity.repetition(Order::Printed), Stop::Offer);
    assert_eq!(named(identity.state(), SCUTE), 4);
    assert_eq!(
        offered_count(identity.state()),
        Some(IterationCount::Fixed(11))
    );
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

/// The leaf and object law `certify` gives three consecutive repetition starts.
fn leaf(frames: &[GameState]) -> Option<(GrowthLeaf, Option<ObjectLaw>)> {
    certified_leaf_for_tests([&frames[0], &frames[1], &frames[2]], GameState::clone, P0)
}

/// CR 707.2: each copy carries the landfall trigger, so a repetition whose run is two Scute
/// triggers is followed by one of four. Every Scute is a token copy but the first, and each
/// repetition adds one object per copy.
const DOUBLING: ObjectLaw = ObjectLaw {
    first: 2,
    factor: 2,
    remainder: 0,
    member: 1,
};

/// L1: the multiplying pair certifies on boards G, Gc and Gb, whose trigger lists put the members
/// in collection, answer and battlefield order; G4's Scute never copies, so its pair is steady.
#[test]
fn a_doubling_pair_certifies_self_multiplying() {
    for setup in [Setup::G, Setup::ChanceryFirst, Setup::ScuteCast] {
        let frames = setup_frames(setup, 1, 6, Order::Grown, 3);
        assert_eq!(
            (named(&frames[0], SCUTE), named(&frames[1], SCUTE)),
            (2, 4),
            "{setup:?}"
        );
        assert_eq!(
            leaf(&frames),
            Some((GrowthLeaf::SelfMultiplying, Some(DOUBLING))),
            "{setup:?}"
        );
    }
    let g4 = frames(1, 4, Order::Printed, 3);
    assert_eq!(named(&g4[2], SCUTE), 1);
    let steady = leaf(&g4).expect("G4's pair certifies");
    assert!(
        matches!(steady, (GrowthLeaf::Constant | GrowthLeaf::Linear, None)),
        "{steady:?}"
    );
}

/// P1: condition 3 certifies the layout on the measured slice, so only the ordering authorities
/// rebuild every board's lists; each mutant rule misplaces some board's members.
#[test]
fn only_the_ordering_authorities_lay_out_the_members() {
    let boards = [
        ("G", setup_frames(Setup::G, 1, 6, Order::Grown, 3)),
        (
            "Gc",
            setup_frames(Setup::ChanceryFirst, 1, 6, Order::Grown, 3),
        ),
        ("G5", setup_frames(Setup::G, 1, 5, Order::ScuteFirst, 3)),
        ("Gb", setup_frames(Setup::ScuteCast, 1, 6, Order::Grown, 3)),
    ];
    let certifies = |placement, board: &str| {
        layout_for_tests(placement);
        let frames = &boards
            .iter()
            .find(|(name, _)| *name == board)
            .expect("a board")
            .1;
        let leafed = leaf(frames).map(|(leaf, _)| leaf);
        layout_for_tests(Placement::Authority);
        leafed == Some(GrowthLeaf::SelfMultiplying)
    };
    for (board, _) in &boards {
        assert!(certifies(Placement::Authority, board), "{board}");
    }
    for (placement, board) in [
        (Placement::AfterMemberOne, "G"),
        (Placement::AscendingId, "Gc"),
        (Placement::CollectionKeyOnly, "G5"),
        (Placement::BattlefieldById, "Gb"),
    ] {
        assert!(!certifies(placement, board), "{placement:?} on {board}");
    }
}

/// K1 + O3: the offer carries the doubling law, so its count is the ceiling's: with two Scutes
/// at the offer, 2(2^k − 1) ≤ 16 000 gives 12, on G, Gc, Gb and G5 Scute-first. G4 and G5
/// Chancery-first make no copy, so their counts stay the shortcut's.
#[test]
fn a_self_multiplying_offer_is_counted_under_the_object_ceiling() {
    for (setup, forests, order) in [
        (Setup::G, 6, Order::Printed),
        (Setup::ChanceryFirst, 6, Order::Printed),
        (Setup::ScuteCast, 6, Order::Printed),
        (Setup::G, 5, Order::ScuteFirst),
    ] {
        let mut board = built(setup, 1, forests, &[], LoopDetectionMode::Interactive);
        assert_eq!(board.repetition(order), Stop::Offer, "{setup:?} {forests}");
        assert_eq!(named(board.state(), SCUTE), 2);
        assert_eq!(
            offered_count(board.state()),
            Some(IterationCount::Fixed(12)),
            "{setup:?} {forests}"
        );
    }
    for (forests, order) in [(4, Order::Printed), (5, Order::Printed)] {
        let mut board = board(1, forests, &[], LoopDetectionMode::Interactive);
        assert_eq!(board.repetition(order), Stop::Offer);
        assert_eq!(named(board.state(), SCUTE), 1);
        assert_eq!(
            offered_count(board.state()),
            Some(IterationCount::Fixed(1000)),
            "{forests}"
        );
    }
}

/// K1 under Doubling Season: each Scute trigger makes two copies (CR 614.1a), read off the slice,
/// so with three Scutes at the offer, 3(3^k − 1) ≤ 16 000 gives 7.
#[test]
fn a_doubled_self_copy_is_counted_from_the_copies_it_made() {
    let mut board = board(1, 6, &["Doubling Season"], LoopDetectionMode::Interactive);
    assert_eq!(
        board.repetition(Order::Printed),
        Stop::Offer,
        "{:?}",
        refusals(board.state())
    );
    assert_eq!(named(board.state(), SCUTE), 3);
    assert_eq!(offered_count(board.state()), Some(IterationCount::Fixed(7)));
}
