//! CR 707.2 + CR 733.2a: a loop whose token copies each carry the trigger that made them is
//! offered, and its take applies the repetitions between its measured and last ones.
//!
//! Board G: Scute Swarm, Retreat to Coralhelm, Budoka Gardener and Forests under P0, Azorius
//! Chancery in hand. One repetition activates the Gardener to put Chancery onto the battlefield;
//! landfall triggers each Scute and Retreat, Chancery's entry trigger returns Chancery, Retreat
//! untaps the Gardener, and each Scute makes a copy of itself at six or more lands.

use engine::analysis::decision_template::{IterationCount, PinnedDecision};
use engine::analysis::loop_check::ShortcutResponse;
use engine::analysis::repetition_delta::{
    certified_leaf_for_tests, insert_tally_for_tests, layout_for_tests, predicted_run_for_tests,
    repetition_state_diff, GrowthLeaf, InsertTally, ObjectLaw, Placement,
};
use engine::analysis::resource::{
    ObjectGrowthVerdict, PeriodSignature, ResourceAxis, SignatureScope,
};
use engine::game::engine::{apply, certify_object_growth_frames_for_tests};
use engine::game::object_reads::Reader;
use engine::game::perf_counters::{
    arm_repetition_capture, period_batch_counters, reset_take_cost, take_cost_records,
    take_cost_snapshot, take_repetition_captures, RepetitionCapture, TakeCostRecord,
};
use engine::game::period_batch::PerformEveryRepetition;
use engine::game::period_confirm::{confirm_for_tests, OfferRefusal};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::create_object;
use engine::types::ability::{Effect, TapStateChange, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, LoopDetectionMode, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::interaction::{
    InteractionShortcutPreviewEntry, InteractionShortcutPreviewFamily,
};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::loop_period_remade_token_source::{
    names, p0_period, p0_shortcut, repetitions, take_recorded,
};
use crate::loop_period_trigger_driven_offer::recorded_declaration;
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
    built(2, Setup::G, scutes, forests, extra, mode)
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
    seats: u8,
    setup: Setup,
    scutes: usize,
    forests: usize,
    extra: &[&str],
    mode: LoopDetectionMode,
) -> Board {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new_n_player(seats, 42);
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
        self.repetition_with(order, |_| None)
    }

    /// [`Board::repetition`], with `respond` answering first wherever it gives an action.
    fn repetition_with(
        &mut self,
        order: Order,
        mut respond: impl FnMut(&GameState) -> Option<GameAction>,
    ) -> Stop {
        self.runner
            .act(GameAction::ActivateAbility {
                source_id: self.gardener,
                ability_index: 0,
                payment_mode: CastPaymentMode::default(),
            })
            .expect("Budoka Gardener activates");
        for _ in 0..BEAT_CAP {
            if let Some(action) = respond(self.runner.state()) {
                self.runner
                    .act(action)
                    .unwrap_or_else(|error| panic!("rejected: {error:?}"));
                continue;
            }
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

/// The standing offer's per-repetition signature.
fn offered_signature(state: &GameState) -> Option<&PeriodSignature> {
    let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
        panic!("no offer: {:?}", state.waiting_for)
    };
    certificate.per_cycle.as_ref()
}

/// CR 707.2 + CR 733.2a: a period whose copies multiply states no fixed repetition, so it
/// publishes no signature and no preview.
fn assert_multiplying_states_nothing(state: &GameState) {
    assert_eq!(offered_signature(state), None);
    assert!(p0_shortcut(state).1.is_empty());
}

/// CR 111.1 + CR 733.2a: one Insect token a repetition, every repetition.
fn assert_one_token_every_repetition(state: &GameState) {
    let signature = offered_signature(state).expect("the unbounded road publishes its signature");
    assert_eq!(signature.scope, SignatureScope::Unbounded);
    assert_eq!(
        signature.period.delta.tokens_created,
        std::collections::BTreeMap::from([(P0, 1)])
    );
    assert!(signature.period.growth.is_zero(), "{signature:?}");
}

/// CR 400.2 + CR 733.2a: the offer states the cards whose abilities make up one repetition, in
/// order, but not Azorius Chancery, whose return leaves it in its owner's hand, a hidden zone; and
/// `entries` as one repetition's net change.
fn assert_period_states(
    state: &GameState,
    sources: &[&str],
    entries: Option<Vec<InteractionShortcutPreviewEntry>>,
) {
    let chancery = (state.objects.values())
        .find(|object| object.name == "Azorius Chancery")
        .expect("Azorius Chancery");
    assert_eq!(chancery.zone, Zone::Hand, "reach");
    let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
        panic!("no offer: {:?}", state.waiting_for)
    };
    assert!(
        !certificate.period_objects.sources.contains(&chancery.id),
        "{:?}",
        certificate.period_objects
    );
    let period = p0_period(state).expect("the offer states its period");
    assert_eq!(names(&period.sources), sources);
    assert!(period.changes.is_empty(), "{period:?}");
    assert_eq!(period.entries, entries);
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
    let mut board = built(2, setup, scutes, forests, &[], LoopDetectionMode::Off);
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
    assert_multiplying_states_nothing(g.state());
    let copied = [SCUTE, "Retreat to Coralhelm", "Budoka Gardener", SCUTE];
    assert_period_states(g.state(), &copied, None);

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
    assert_multiplying_states_nothing(scute_first.state());
    assert_period_states(scute_first.state(), &copied, None);
    let one_insect = || {
        Some(vec![InteractionShortcutPreviewEntry {
            family: InteractionShortcutPreviewFamily::Tokens,
            player: None,
            amount: 1,
        }])
    };
    let made = [SCUTE, "Retreat to Coralhelm", "Budoka Gardener"];

    let mut chancery_first = board(1, 5, &[], LoopDetectionMode::Interactive);
    assert_eq!(chancery_first.repetition(Order::Printed), Stop::Offer);
    assert_eq!(named(chancery_first.state(), SCUTE), 1);
    assert_one_token_every_repetition(chancery_first.state());
    assert_period_states(chancery_first.state(), &made, one_insect());

    let mut g4 = board(1, 4, &[], LoopDetectionMode::Interactive);
    assert_eq!(g4.repetition(Order::Printed), Stop::Offer);
    assert_eq!(named(g4.state(), SCUTE), 1);
    assert_eq!(
        offered_axes(g4.state()),
        Some(vec![ResourceAxis::TokensCreated])
    );
    assert_one_token_every_repetition(g4.state());
    assert_period_states(g4.state(), &made, one_insect());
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
        // CR 733.2c: the take performs the record's choices; the player submitted no new order.
        assert_eq!(taken.decision_templates, offer.decision_templates);
    }
}

/// The offered count, and the take of it: the events and the end state.
fn taken_at_the_offered_count(board: &Board) -> (u32, GameState, TakeCostRecord) {
    let Some(IterationCount::Fixed(n)) = offered_count(board.state()) else {
        panic!("no count offered: {:?}", refusals(board.state()));
    };
    reset_take_cost();
    let mut taken = board.state().clone();
    take_recorded(&mut taken, n);
    let [record]: [TakeCostRecord; 1] = take_cost_records()
        .try_into()
        .unwrap_or_else(|records: Vec<_>| panic!("{} take records", records.len()));
    (n, taken, record)
}

/// O4: a split first order (CR 603.3b) leaves a repetition two runs of Scute triggers, which no
/// multiplying law certifies, so the counting replay counts it and its take performs the count:
/// each repetition doubles the four Scutes (CR 707.2). The identity order on the same board is
/// certified, so it is offered at the count its copies fit under the object ceiling:
/// 4(2^k − 1) ≤ 16 000.
#[test]
fn a_split_first_order_is_counted_by_replay_and_the_identity_order_by_its_law() {
    let mut split = board(2, 6, &[], LoopDetectionMode::Interactive);
    assert_eq!(split.repetition(Order::Split), Stop::Offer);
    assert_eq!(named(split.state(), SCUTE), 4);
    let (n, taken, record) = taken_at_the_offered_count(&split);
    assert!(n >= 2, "the offer repeats the loop: {n}");
    assert_eq!((record.delivered, record.applied), (n, 0));
    assert_eq!(named(&taken, SCUTE), 4 * 2usize.pow(n));

    let mut identity = board(2, 6, &[], LoopDetectionMode::Interactive);
    assert_eq!(identity.repetition(Order::Printed), Stop::Offer);
    assert_eq!(named(identity.state(), SCUTE), 4);
    assert_eq!(
        offered_count(identity.state()),
        Some(IterationCount::Fixed(11))
    );
}

/// Carnival of Souls ("Whenever a creature enters, you lose 1 life and add {B}.") makes the
/// period a spend, which the counting replay counts. With two Scutes and 19 life at the offer, the
/// repetitions make 2, 4 and 8 copies, and the 16 of a fourth would lose P0 the game (CR 704.5a).
#[test]
fn a_self_multiplying_period_with_a_spend_is_counted_to_the_life_it_spends() {
    let mut board = board(1, 6, &["Carnival of Souls"], LoopDetectionMode::Interactive);
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    assert_eq!(
        (named(board.state(), SCUTE), board.state().players[0].life),
        (2, 19)
    );
    // CR 733.2a: the statement's net change is the first repetition, whose objects it names: the
    // two Scutes each make a copy (CR 707.2), and each copy entering costs P0 1 life and adds {B}.
    // No multiple of it is a count's consequence, so no published count states a magnitude.
    assert_eq!(
        offered_signature(board.state()).map(|signature| signature.scope),
        Some(SignatureScope::OneRepetition)
    );
    let (_, preview, _) = p0_shortcut(board.state());
    assert!(!preview.is_empty(), "reach");
    assert!(
        preview.iter().all(|element| element.entries.is_empty()),
        "{preview:?}"
    );
    let entry = |family, player, amount| InteractionShortcutPreviewEntry {
        family,
        player,
        amount,
    };
    assert_eq!(
        p0_period(board.state()).and_then(|period| period.entries),
        Some(vec![
            entry(InteractionShortcutPreviewFamily::Mana, Some(0), 2),
            entry(InteractionShortcutPreviewFamily::Life, Some(0), -2),
            entry(InteractionShortcutPreviewFamily::Tokens, None, 2),
        ])
    );
    let (n, taken, _) = taken_at_the_offered_count(&board);
    assert_eq!(n, 3);
    assert_eq!(
        (named(&taken, SCUTE), taken.players[0].life),
        (16, 19 - (2 + 4 + 8))
    );
}

/// Impact Tremors ("Whenever a creature you control enters, this enchantment deals 1 damage
/// to each opponent.") makes the period a loss whose size doubles each repetition, which neither
/// the law nor the threshold authority counts, so it is refused. P1 at 3 life is left 2 by the
/// first repetition, and the second's two copies end the game (CR 704.5a) before anything grows
/// again: that repetition is offered, and taking it wins.
#[test]
fn a_self_multiplying_period_with_a_growing_loss_is_refused_until_one_repetition_ends_the_game() {
    let tremors = |life| {
        let mut board = board(1, 6, &["Impact Tremors"], LoopDetectionMode::Interactive);
        board.runner.state_mut().players[1].life = life;
        let stop = board.repetition(Order::Printed);
        assert_eq!(
            (named(board.state(), SCUTE), board.state().players[1].life),
            (2, life - 1)
        );
        (stop, board)
    };
    let (stop, at_twenty) = tremors(20);
    assert_eq!(stop, Stop::Priority);
    let refused = refusals(at_twenty.state());
    assert!(
        refused.contains(&OfferRefusal::UncertifiedMultiplier),
        "{refused:?}"
    );

    let (stop, at_three) = tremors(3);
    assert_eq!(stop, Stop::Offer);
    let (n, taken, _) = taken_at_the_offered_count(&at_three);
    assert_eq!(n, 1);
    assert_eq!(taken.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
}

/// Kiki-Jiki ("{T}: Create a token that's a copy of target nonlegendary creature you control,
/// except it has haste. Sacrifice it at the beginning of the next end step.") makes one Scute
/// Swarm each repetition and Intruder Alarm untaps it. No land enters, so no copy copies itself
/// and the growth is linear: the period is offered at the shortcut's count and, beside Impact
/// Tremors, at the life P1 has left, one a repetition. So is Sporemound's ("Landfall — Whenever a
/// land you control enters, create a 1/1 green Saproling creature token."), whose trigger makes
/// tokens that are not copies of it.
#[test]
fn a_minted_token_maker_that_never_triggers_is_offered_as_linear() {
    let db = shared_card_db().expect("the integration card database");
    for (copied, extra, count) in [
        (SCUTE, None, 1000),
        (SCUTE, Some("Impact Tremors"), 18),
        ("Sporemound", None, 1000),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let kiki = scenario.add_real_card(P0, "Kiki-Jiki, Mirror Breaker", Zone::Battlefield, db);
        let source = scenario.add_real_card(P0, copied, Zone::Battlefield, db);
        for name in ["Intruder Alarm"].into_iter().chain(extra) {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        for _ in 0..2 {
            runner.activate(kiki, 0).target_object(source).resolve();
            if offered_count(runner.state()).is_some() {
                break;
            }
        }
        let offer = runner.state().clone();
        assert_eq!(
            (named(&offer, copied), offered_count(&offer)),
            (3, Some(IterationCount::Fixed(count))),
            "{copied} {extra:?}"
        );
        let mut taken = offer.clone();
        take_recorded(&mut taken, 5);
        assert_eq!(named(&taken, copied), 3 + 5, "{copied} {extra:?}");
        let lost = if extra.is_some() { 5 } else { 0 };
        assert_eq!(
            taken.players[1].life,
            offer.players[1].life - lost,
            "{copied} {extra:?}"
        );
    }
}

/// The cover certifies board G's frames, and the frames of a repetition that mints
/// copies and Insects, two classes whose triggers make only tokens (CR 111.1); the mixed period's
/// split runs certify no law, so its offer is the counting replay's and its take delivers both
/// classes.
#[test]
fn the_cover_admits_every_class_a_self_copying_period_mints() {
    let g = frames(1, 6, Order::Printed, 3);
    let verdict = certify_object_growth_frames_for_tests([&g[0], &g[1], &g[2]], &[], P0);
    assert_eq!(verdict, ObjectGrowthVerdict::FodderGrowth([vec![], vec![]]));

    let mixed = frames(2, 5, Order::Split, 4);
    for (before, after) in [(&mixed[1], &mixed[2]), (&mixed[2], &mixed[3])] {
        assert!(named(after, SCUTE) > named(before, SCUTE));
        assert!(named(after, "Insect Token") > named(before, "Insect Token"));
    }
    let verdict =
        certify_object_growth_frames_for_tests([&mixed[1], &mixed[2], &mixed[3]], &[], P0);
    assert_eq!(verdict, ObjectGrowthVerdict::FodderGrowth([vec![], vec![]]));

    let mut board = board(2, 5, &[], LoopDetectionMode::Interactive);
    assert_eq!(board.repetition(Order::Split), Stop::Offer);
    let before = (
        named(board.state(), SCUTE),
        named(board.state(), "Insect Token"),
    );
    assert_eq!(before, (3, 1));
    let (n, taken, record) = taken_at_the_offered_count(&board);
    assert_eq!((record.delivered, record.applied), (n, 0));
    // The record's first Scute trigger resolves last, at five lands, and makes the one Insect of
    // its repetition; each other trigger copies (CR 608.2h).
    let scutes = (0..n).fold(before.0, |scutes, _| 2 * scutes - 1);
    assert_eq!(
        (named(&taken, SCUTE), named(&taken, "Insect Token")),
        (scutes, before.1 + n as usize)
    );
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
        let mut board = built(2, setup, 1, forests, &[], LoopDetectionMode::Interactive);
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

/// CR 707.2: a period whose run doubles but that moves a quantity a later repetition would answer
/// by has no law: `board`'s offer is the counting replay's (no unbounded axis), and its take
/// resolves every Scute trigger of the `n` repetitions offered, each of which makes one copy,
/// beside `others` tokens a repetition.
fn assert_counted_by_replay(board: &Board, n: u32, others: usize) -> GameState {
    assert_eq!(
        (offered_count(board.state()), offered_axes(board.state())),
        (Some(IterationCount::Fixed(n)), Some(vec![])),
        "{:?}",
        refusals(board.state())
    );
    let scutes = named(board.state(), SCUTE);
    reset_take_cost();
    let mut taken = board.state().clone();
    let created = created_per_repetition(&take_recorded(&mut taken, n).events);
    let [record]: [TakeCostRecord; 1] = take_cost_records()
        .try_into()
        .unwrap_or_else(|records: Vec<_>| panic!("{} take records", records.len()));
    assert_eq!((record.delivered, record.applied), (n, 0));
    assert_eq!(named(&taken, SCUTE), scutes * 2usize.pow(n));
    let last = scutes * 2usize.pow(n - 1);
    assert_eq!(created.first(), Some(&(scutes + others)));
    assert_eq!(created.last(), Some(&(last + others)));
    taken
}

/// A moving condition: Leonin Vanguard ("At the beginning of combat on your turn, if you
/// control three or more creatures, …") counts the creatures each repetition adds.
#[test]
fn a_doubling_period_beside_a_moving_condition_is_counted_by_replay() {
    let mut board = board(1, 6, &["Leonin Vanguard"], LoopDetectionMode::Interactive);
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    assert_counted_by_replay(&board, 7, 0);
}

/// A moving survival margin: Vinelasher Kudzu ("Landfall — Whenever a land you control enters,
/// put a +1/+1 counter on this creature.") gains one toughness each repetition (CR 704.5f).
#[test]
fn a_doubling_period_beside_a_moving_toughness_is_counted_by_replay() {
    let mut board = board(1, 6, &["Vinelasher Kudzu"], LoopDetectionMode::Interactive);
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    assert_counted_by_replay(&board, 7, 0);
}

/// A life charge: Ob Nixilis, the Fallen ("Landfall — Whenever a land you control enters, you
/// may have target player lose 3 life. If you do, put three +1/+1 counters on Ob Nixilis.") costs
/// P0, who targets itself, 3 life each repetition (CR 119.3). Under Solemnity ("… Counters can't be
/// put on artifacts, creatures, enchantments, or lands.") the charge is all that moves.
#[test]
fn a_doubling_period_that_costs_life_is_counted_by_replay() {
    let mut board = board(
        1,
        6,
        &["Ob Nixilis, the Fallen", "Solemnity"],
        LoopDetectionMode::Interactive,
    );
    board.runner.state_mut().players[0].life = 40;
    let stop = board.repetition_with(Order::Printed, |state| match &state.waiting_for {
        WaitingFor::TriggerTargetSelection { target_slots, .. }
            if target_slots[0]
                .legal_targets
                .contains(&TargetRef::Player(P0)) =>
        {
            Some(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P0)],
            })
        }
        _ => None,
    });
    assert_eq!((stop, board.state().players[0].life), (Stop::Offer, 37));
    let taken = assert_counted_by_replay(&board, 7, 0);
    assert_eq!(taken.players[0].life, 37 - 7 * 3);
}

/// Puts `count` cards in P1's library.
fn stock_library(board: &mut Board, count: u64) {
    for card in 0..count {
        create_object(
            board.runner.state_mut(),
            CardId(9_000 + card),
            P1,
            "Forest".to_string(),
            Zone::Library,
        );
    }
}

/// CR 701.17b: Ruin Crab ("Landfall — Whenever a land you control enters, each opponent mills three
/// cards.") mills P1's last three cards in the offer's first repetition and none after it, so the
/// offer's pair has no law and every later pair has one. No repetition counts by it.
#[test]
fn a_doubling_law_of_a_later_pair_counts_nothing() {
    let mut board = board(1, 6, &["Ruin Crab"], LoopDetectionMode::Interactive);
    stock_library(&mut board, 6);
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    assert_eq!(board.state().players[1].library.len(), 3);
    let taken = assert_counted_by_replay(&board, 7, 0);
    assert_eq!(taken.players[1].library.len(), 0);
}

/// Board K's cards beside Kiki-Jiki and Dryad Arbor: Scute Swarm, Retreat to Coralhelm and four
/// Forests.
const BOARD_K: [&str; 6] = [
    SCUTE,
    "Retreat to Coralhelm",
    "Forest",
    "Forest",
    "Forest",
    "Forest",
];

/// V26's cards beside Kiki-Jiki and Dryad Arbor.
const BOARD_V26: [&str; 7] = [
    "Retreat to Coralhelm",
    "Sporemound",
    "Genemorph Imago",
    "Syr Konrad, the Grim",
    "Ruin Crab",
    "Forest",
    "Forest",
];

/// Kiki-Jiki ("{T}: Create a token that's a copy of target nonlegendary creature you control,
/// except it has haste. …") copying Dryad Arbor beside `cards`: each repetition's copy is a land,
/// so lands rise by one a repetition.
fn kiki_board(cards: &[&str]) -> (Board, ObjectId) {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kiki = scenario.add_real_card(P0, "Kiki-Jiki, Mirror Breaker", Zone::Battlefield, db);
    let arbor = scenario.add_real_card(P0, "Dryad Arbor", Zone::Battlefield, db);
    for name in cards {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let board = Board {
        runner,
        gardener: kiki,
        chancery: arbor,
    };
    (board, arbor)
}

/// One repetition of [`kiki_board`]: Kiki-Jiki copies `arbor` and Retreat untaps it.
fn kiki_repetition(board: &mut Board, arbor: ObjectId) -> Stop {
    board.repetition_with(Order::Printed, |state| match &state.waiting_for {
        WaitingFor::TargetSelection { .. } => Some(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(arbor)],
        }),
        _ => None,
    })
}

/// A moving count: six lands from the first copy on, one more each repetition, so every Scute
/// trigger copies (CR 608.2h) while the count its condition reads moves.
#[test]
fn a_doubling_period_whose_land_count_moves_is_counted_by_replay() {
    let (mut board, arbor) = kiki_board(&BOARD_K);
    assert_eq!(kiki_repetition(&mut board, arbor), Stop::Offer);
    assert_eq!(named(board.state(), SCUTE), 2);
    assert_counted_by_replay(&board, 7, 1);
}

/// An ordinary action's budget: on V26's board, with 300 cards in P1's library, after a
/// delivered take of each count (about 100, 500, 1000 and 2000 permanents), one Kiki-Jiki
/// activation through its target choice of Dryad Arbor (CR 602.2b + CR 601.2c) takes at most
/// 1.0 s in `server-release`.
#[test]
#[ignore = "a server-release measurement; see the doc comment"]
fn a_kiki_jiki_target_choice_after_a_large_take_meets_its_budget() {
    let (mut board, arbor) = kiki_board(&BOARD_V26);
    stock_library(&mut board, 300);
    let kiki = board.gardener;
    let offered = (0..4).any(|_| kiki_repetition(&mut board, arbor) == Stop::Offer);
    assert!(offered, "{:?}", refusals(board.state()));
    assert_eq!(
        offered_count(board.state()),
        Some(IterationCount::Fixed(1000))
    );
    for count in [45, 245, 495, 995] {
        let mut taken = board.state().clone();
        reset_take_cost();
        take_recorded(&mut taken, count);
        let delivered = take_cost_records().last().map(|record| record.delivered);
        assert_eq!(delivered, Some(count));
        assert_eq!(taken.waiting_for, WaitingFor::Priority { player: P0 });
        let started = std::time::Instant::now();
        let activate = GameAction::ActivateAbility {
            source_id: kiki,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        };
        apply(&mut taken, P0, activate).expect("Kiki-Jiki activates");
        let choose = GameAction::SelectTargets {
            targets: vec![TargetRef::Object(arbor)],
        };
        apply(&mut taken, P0, choose).expect("Dryad Arbor is a legal target");
        let secs = started.elapsed().as_secs_f64();
        println!(
            "take={count} permanents={} activation_and_choice_secs={secs:.3}",
            taken.battlefield.len()
        );
        assert_eq!(taken.stack.len(), 1);
        assert!(
            secs <= 1.0,
            "the activation and its choice took {secs:.3} s"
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

/// Chatterfang, Squirrel General ("If one or more tokens would be created under your control,
/// those tokens plus that many 1/1 green Squirrel creature tokens are created instead.") makes a
/// Squirrel beside each copy, so a period mints two classes, and the one that multiplies itself
/// is counted by its law: with two Scutes at the offer, 2·2(2^k − 1) ≤ 16 000 gives 11. The take
/// applies its middle repetitions and reaches what performing them all reaches (CR 111.1).
#[test]
fn a_period_minting_a_second_class_is_counted_by_its_law() {
    let mut board = board(
        1,
        6,
        &["Chatterfang, Squirrel General"],
        LoopDetectionMode::Interactive,
    );
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    let offer = board.state().clone();
    assert_eq!(
        (named(&offer, SCUTE), named(&offer, "Squirrel Token")),
        (2, 1)
    );
    assert_eq!(offered_count(&offer), Some(IterationCount::Fixed(11)));
    let ([(batched, _), (performed, _)], record, _) = take_both_ways(&offer, 5);
    assert_eq!(record.applied, 2);
    assert_eq!(repetition_state_diff(&batched, &performed), vec![]);
    assert_eq!(
        (named(&batched, SCUTE), named(&batched, "Squirrel Token")),
        (64, 63)
    );
}

/// The TokenCreated events of each repetition a take's events record.
fn created_per_repetition(events: &[GameEvent]) -> Vec<usize> {
    repetitions(events)
        .iter()
        .map(|events| {
            (events.iter())
                .filter(|event| matches!(event, GameEvent::TokenCreated { .. }))
                .count()
        })
        .collect()
}

/// Both legs of [`take_both_ways`]: the end state and the TokenCreated events per recorded
/// repetition.
type Legs = [(GameState, Vec<usize>); 2];

/// A take of `count` from `offer`, batched with its performed repetitions captured, and the same
/// take performed repetition by repetition.
fn take_both_ways(offer: &GameState, count: u32) -> (Legs, TakeCostRecord, Vec<RepetitionCapture>) {
    reset_take_cost();
    take_repetition_captures();
    arm_repetition_capture();
    let mut batched = offer.clone();
    let batched_created = created_per_repetition(&take_recorded(&mut batched, count).events);
    let captures = take_repetition_captures();
    let [record]: [TakeCostRecord; 1] = take_cost_records()
        .try_into()
        .unwrap_or_else(|records: Vec<_>| panic!("{} take records", records.len()));
    let mut performed = offer.clone();
    let performed_created = {
        let _every = PerformEveryRepetition::enter();
        created_per_repetition(&take_recorded(&mut performed, count).events)
    };
    (
        [(batched, batched_created), (performed, performed_created)],
        record,
        captures,
    )
}

/// From the offer of `board`, a take of `count` measures two repetitions, applies
/// the middle `count − 3` in closed form and performs the last, and reaches what performing all
/// of them reaches. Every Scute trigger makes `factor − 1` copies that carry the trigger
/// (CR 707.2), each its own object (CR 111.1), so a repetition multiplies the Scutes by `factor`.
/// Each leg records its first and last repetition's TokenCreated events, `created`: the last
/// batched one performs members 1 and 2 of its run and tallies the rest, which emit none,
/// and only it does.
fn assert_take_applies(
    mut board: Board,
    order: Order,
    count: u32,
    factor: usize,
    created: [[usize; 2]; 2],
) {
    assert_eq!(board.repetition(order), Stop::Offer);
    let taken = take_both_ways(board.state(), count);
    assert_taken(board.state(), taken, count, factor, created);
}

/// [`assert_take_applies`]' claims about `taken`, a take of `count` from `offer`.
fn assert_taken(
    offer: &GameState,
    taken: (Legs, TakeCostRecord, Vec<RepetitionCapture>),
    count: u32,
    factor: usize,
    created: [[usize; 2]; 2],
) {
    let at_offer = named(offer, SCUTE);
    let ([(batched, batched_created), (performed, performed_created)], record, captures) = taken;
    let applied = count - 3;
    assert_eq!((record.applied, captures.len()), (applied, 3));
    let measured = &captures[1].end;
    let resumed = &captures[2].start;
    let scutes = at_offer * factor.pow(2);
    let grown = factor.pow(applied);
    assert_eq!(named(measured, SCUTE), scutes);
    assert_eq!(named(resumed, SCUTE), scutes * grown);
    assert_eq!(
        resumed.objects.len(),
        measured.objects.len() + scutes * (grown - 1)
    );
    let taken = at_offer * factor.pow(count);
    assert_eq!(
        (named(&batched, SCUTE), named(&performed, SCUTE)),
        (taken, taken)
    );
    assert_eq!(repetition_state_diff(&batched, &performed), vec![]);
    assert_eq!([batched_created, performed_created], created.map(Vec::from));
}

/// A1-G + A2-G: two Scutes at the offer, 128 after a take of six. The last repetition's run is
/// 2·2⁵ = 64 Scute triggers, each its own stack object (CR 117.4): 64 copies performed, 2 when
/// tallied. Member 1 is the newest copy, so no tallied member shares its source.
#[test]
fn a_doubling_take_applies_its_middle_repetitions() {
    use engine::types::resolved_commands::{ResolvedRulesCommand, ResolvedTriggerCollection};
    let mut board = board(1, 6, &[], LoopDetectionMode::Interactive);
    let from = board.state().resolved_rules_journal.entries().len();
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    let holds = board
        .state()
        .resolved_rules_journal
        .entries_since(from)
        .iter()
        .filter(|entry| {
            matches!(
                entry.command.as_ref(),
                Some(ResolvedRulesCommand::TriggerCollection(command))
                    if matches!(command.collection, ResolvedTriggerCollection::Hold { .. })
            )
        })
        .count();
    assert!(holds > 0, "reach: the recorded period drains a held stage");
    let taken = take_both_ways(board.state(), 6);
    assert_taken(board.state(), taken, 6, 2, [[2, 2], [2, 64]]);
}

/// S1: at three and four seats every seat passes between two Scute triggers' resolutions
/// (CR 117.3d + CR 117.4), and board G is still certified by its doubling law: offered at the
/// ceiling's count, 2(2^k − 1) ≤ 16 000 gives 12, and a take of six applies three repetitions.
#[test]
fn a_doubling_period_is_certified_at_every_seat_count() {
    let boards = [3, 4].map(|seats| {
        let mut board = built(seats, Setup::G, 1, 6, &[], LoopDetectionMode::Interactive);
        assert_eq!(board.repetition(Order::Printed), Stop::Offer, "{seats}");
        board
    });
    let offers = boards.each_ref().map(|board| {
        let state = board.state();
        (
            named(state, SCUTE),
            offered_count(state),
            offered_axes(state),
        )
    });
    let certified = (
        2,
        Some(IterationCount::Fixed(12)),
        Some(vec![ResourceAxis::TokensCreated]),
    );
    assert_eq!(offers, [certified.clone(), certified]);
    for board in &boards {
        let taken = take_both_ways(board.state(), 6);
        assert_taken(board.state(), taken, 6, 2, [[2, 2], [2, 64]]);
    }
}

/// E1 (CR 603.3b): a take's tally inserts each member's element where its list's authority puts
/// it without rescanning the list, so its element walks are at most twice the elements it sized.
/// The performed leg inserts nothing, so the tally read after `take_both_ways` is the batched
/// leg's.
#[test]
fn a_tally_inserts_each_member_without_rescanning_its_list() {
    let mut board = board(1, 6, &[], LoopDetectionMode::Interactive);
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    let offer = board.state().clone();
    insert_tally_for_tests();
    {
        let _every = PerformEveryRepetition::enter();
        take_recorded(&mut offer.clone(), 6);
    }
    assert_eq!(insert_tally_for_tests(), InsertTally::default());
    let taken = take_both_ways(&offer, 6);
    let tally = insert_tally_for_tests();
    assert!(
        tally.inserted > 0 && tally.walks <= 2 * tally.sized,
        "{tally:?}"
    );
    assert_taken(&offer, taken, 6, 2, [[2, 2], [2, 64]]);
}

/// A take reads its laid-before sums from tables, never by walking a layout per operand it moves.
#[test]
fn a_take_sums_each_layout_once() {
    let mut board = board(1, 6, &[], LoopDetectionMode::Interactive);
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    let before = take_cost_snapshot();
    take_recorded(&mut board.state().clone(), 6);
    let laid = take_cost_snapshot().since(before);
    assert!(
        laid.laid_sums_read > 0 && laid.laid_items_summed <= laid.laid_sums_read,
        "{laid:?}"
    );
}

/// In `server-release`, board G's take of 12 delivers 12 repetitions and 8192 Scutes, from its
/// declare to its last accept, within 30 s at two seats and 35 s at four.
#[test]
#[ignore = "a server-release measurement; see the doc comment"]
fn a_take_of_twelve_meets_its_budget_at_two_and_four_seats() {
    for (seats, budget) in [(2, 30.0), (4, 35.0)] {
        let mut board = built(seats, Setup::G, 1, 6, &[], LoopDetectionMode::Interactive);
        assert_eq!(board.repetition(Order::Printed), Stop::Offer);
        assert_eq!(
            offered_count(board.state()),
            Some(IterationCount::Fixed(12))
        );
        reset_take_cost();
        let started = std::time::Instant::now();
        take_recorded(board.runner.state_mut(), 12);
        let secs = started.elapsed().as_secs_f64();
        println!("seats={seats} take_of_12_secs={secs:.3}");
        let delivered = take_cost_records().last().map(|record| record.delivered);
        assert_eq!((delivered, named(board.state(), SCUTE)), (Some(12), 8192));
        assert!(
            secs <= budget,
            "the take of 12 at {seats} seats took {secs:.3} s"
        );
    }
}

/// Board G offered at two seats with `prepare` applied at the offer, P0's offered 12 declared,
/// and P1's Shorten at 11 timed: its result, seconds and the performances' counts over it.
fn shortened_to_eleven(
    prepare: fn(&mut GameState),
) -> (
    GameState,
    Result<(), engine::game::engine::EngineError>,
    f64,
    engine::game::perf_counters::PeriodBatchCounters,
) {
    let mut board = board(1, 6, &[], LoopDetectionMode::Interactive);
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    assert_eq!(named(board.state(), SCUTE), 2);
    assert_eq!(
        offered_count(board.state()),
        Some(IterationCount::Fixed(12))
    );
    let mut state = board.state().clone();
    prepare(&mut state);
    let declare = GameAction::DeclareShortcut {
        count: IterationCount::Fixed(12),
        template: None,
    };
    apply(&mut state, P0, declare).expect("P0 declares the offered 12");
    reset_take_cost();
    let counters = period_batch_counters();
    let started = std::time::Instant::now();
    let shorten = GameAction::RespondToShortcut {
        response: ShortcutResponse::Shorten { at_iteration: 11 },
    };
    let answered = apply(&mut state, P1, shorten).map(drop);
    let secs = started.elapsed().as_secs_f64();
    (
        state,
        answered,
        secs,
        period_batch_counters().since(counters),
    )
}

/// CR 733.2b + CR 733.2c: in `server-release`, P1 holding Relic of Progenitus ("{T}: Target player
/// exiles a card from their graveyard.") shortens board G's declared 12 to 11. The performance that
/// decides place 11 measures repetitions 1 and 2, applies 3 to 10 and performs 11, and the take is
/// that performance: 2·2¹¹ = 4096 Scutes, P1 holding priority on an empty stack, within 26 s
/// of the Shorten. Regenerate with `cargo test --profile server-release -p phase-engine --features
/// test-support --test integration -- --ignored --exact
/// loop_shortcut_self_multiplying::a_shorten_of_board_g_at_eleven_in_release_budget --nocapture`.
#[test]
#[ignore = "a server-release measurement; see the doc comment"]
fn a_shorten_of_board_g_at_eleven_in_release_budget() {
    let (state, answered, secs, counters) =
        shortened_to_eleven(crate::loop_shortcut::arm_responders);
    println!("shorten_at_11_secs={secs:.3}");
    answered.expect("Relic's ability is a different choice at place 11");
    assert_eq!((counters.performed, counters.applied), (3, 8));
    let [record]: [TakeCostRecord; 1] = take_cost_records()
        .try_into()
        .unwrap_or_else(|records: Vec<_>| panic!("{} take records", records.len()));
    assert_eq!(
        (record.count, record.delivered, record.applied),
        (11, 11, 0)
    );
    assert!(record.cycles.is_empty(), "{record:?}");
    assert_eq!(named(&state, SCUTE), 4096);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
    assert!(state.stack.is_empty());
    assert!(secs <= 26.0, "the Shorten at 11 took {secs:.3} s");
}

/// CR 117.1 + CR 733.2b: in `server-release`, P1 holds nothing at board G's offer, so its Shorten
/// at 11 names no different choice; the performance measures repetitions 1 and 2 and counts the
/// rest, within 1 s of the Shorten, and the board keeps its 2 Scutes. Performing every
/// repetition decides the same. Regenerate with `cargo test --profile server-release -p
/// phase-engine --features test-support --test integration -- --ignored --exact
/// loop_shortcut_self_multiplying::an_unarmed_shorten_of_board_g_is_refused_in_release_budget
/// --nocapture`.
#[test]
#[ignore = "a server-release measurement; see the doc comment"]
fn an_unarmed_shorten_of_board_g_is_refused_in_release_budget() {
    let (state, answered, secs, counters) = shortened_to_eleven(|_| {});
    println!("unarmed_shorten_at_11_secs={secs:.3}");
    assert!(
        crate::loop_shortcut::names_no_different_choice(&answered),
        "{answered:?}"
    );
    assert_eq!((counters.performed, counters.applied), (2, 0));
    assert_eq!(named(&state, SCUTE), 2);
    assert!(secs <= 1.0, "the refused Shorten at 11 took {secs:.3} s");
    let (_, answered, _, counters) = {
        let _every = PerformEveryRepetition::enter();
        shortened_to_eleven(|_| {})
    };
    assert!(
        crate::loop_shortcut::names_no_different_choice(&answered),
        "{answered:?}"
    );
    assert_eq!((counters.performed, counters.applied), (11, 0));
}

/// A1-DS + A2-DS + K3: Doubling Season makes each Scute trigger create two copies (CR 614.1a), so
/// three Scutes at the offer are 729 after a take of five. The first measured repetition's run of
/// 3 makes 6 copies on both legs; the last's run of 3·3⁴ = 243 makes 486 performed, 4 tallied.
#[test]
fn a_tripling_take_applies_its_middle_repetitions() {
    assert_take_applies(
        board(1, 6, &["Doubling Season"], LoopDetectionMode::Interactive),
        Order::Printed,
        5,
        3,
        [[6, 4], [6, 486]],
    );
}

/// CR 733.2a: a declaration that pins Retreat to Coralhelm's target may lead with the aim latched
/// before it, so its first repetition is performed by itself. The next two are measured, the middle
/// ones applied and the last performed: 2·2⁶ = 128 Scutes.
#[test]
fn a_pinned_doubling_take_applies_its_middle_repetitions() {
    let mut board = board(1, 6, &[], LoopDetectionMode::Interactive);
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    let mut taken = board.state().clone();
    let template = recorded_declaration(&taken, |_| false);
    assert!((template.decisions.iter()).any(|pin| matches!(pin, PinnedDecision::Targets { .. })));
    reset_take_cost();
    let declared = GameAction::DeclareShortcut {
        count: IterationCount::Fixed(6),
        template: Some(template),
    };
    apply(&mut taken, P0, declared).expect("the pinned offer is declared");
    while let WaitingFor::RespondToShortcut { player, .. } = taken.waiting_for.clone() {
        let accept = GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        };
        apply(&mut taken, player, accept).expect("accepted");
    }
    let [record]: [TakeCostRecord; 1] = take_cost_records()
        .try_into()
        .unwrap_or_else(|records: Vec<_>| panic!("{} take records", records.len()));
    assert_eq!((record.delivered, record.applied), (6, 2));
    assert_eq!(named(&taken, SCUTE), 128);
}

/// CR 604.3 + CR 613.4a: Adeline's power counts every creature P0 controls, so each copy moves it,
/// and the take that settles once still reaches what performing every repetition reaches.
#[test]
fn a_doubling_take_beside_a_counting_static_reaches_the_performed_state() {
    const ADELINE: &str = "Adeline, Resplendent Cathar";
    let mut board = board(1, 6, &[ADELINE], LoopDetectionMode::Interactive);
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    assert_eq!(
        offered_count(board.state()),
        Some(IterationCount::Fixed(12))
    );
    let taken = take_both_ways(board.state(), 5);
    let (legs, _, captures) = &taken;
    // The Scutes, Adeline and Budoka Gardener.
    for (reached, state, creatures) in [
        ("resumed", &captures[2].start, 32 + 2),
        ("batched", &legs[0].0, 64 + 2),
        ("performed", &legs[1].0, 64 + 2),
    ] {
        let powers: Vec<_> = (state.battlefield.iter())
            .filter_map(|id| state.objects.get(id))
            .filter(|object| object.name == ADELINE)
            .map(|object| object.power(Reader::Outside))
            .collect();
        assert_eq!(powers, vec![Some(creatures)], "{reached}");
    }
    assert_taken(board.state(), taken, 5, 2, [[2, 2], [2, 32]]);
}

/// CR 613.1 + CR 733.2c: no settle inside the applied repetitions or the tallied run is read, so
/// those points are recorded: a larger count settles no more and records more.
#[test]
fn a_multiplying_take_settles_no_more_for_a_larger_count() {
    let [five, six] = [5, 6].map(|count| {
        let before = period_batch_counters();
        take_on_g(count);
        period_batch_counters().since(before)
    });
    assert_eq!((five.applied, six.applied), (2, 3));
    assert_eq!(five.settled, six.settled);
    assert!(five.recorded < six.recorded, "{five:?} {six:?}");
}

/// A1-G5: with five Forests every Scute trigger resolves while Azorius Chancery is on the
/// battlefield, so six lands are counted as each resolves (CR 608.2h) and every member copies,
/// though the land count crosses six within each repetition.
#[test]
fn a_take_whose_copies_need_the_returning_land_applies_its_middle_repetitions() {
    assert_take_applies(
        board(1, 5, &[], LoopDetectionMode::Interactive),
        Order::ScuteFirst,
        6,
        2,
        [[2, 2], [2, 64]],
    );
}

/// L3: a Scute Swarm token sacrificed to Ashnod's Altar (CR 605.3a) while its trigger waits
/// ceases to exist (CR 704.5d), yet its trigger still copies it from last known information
/// (CR 113.7a + CR 608.2h), so the repetition's run is both triggers, one copy each.
#[test]
fn a_sacrificed_source_still_copies_and_counts_in_the_run() {
    let mut board = board(1, 6, &["Ashnod's Altar"], LoopDetectionMode::Off);
    let state = board.state();
    let altar = *state
        .battlefield
        .iter()
        .find(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.name == "Ashnod's Altar")
        })
        .expect("Ashnod's Altar");
    assert_eq!(board.repetition(Order::Grown), Stop::Priority);
    let start = board.state().clone();
    assert_eq!(named(&start, SCUTE), 2);
    let mut sacrificed = None;
    let stop = board.repetition_with(Order::Grown, |state| match &state.waiting_for {
        WaitingFor::Priority { .. } if sacrificed.is_none() => {
            let waiting: Vec<ObjectId> = state
                .stack
                .iter()
                .map(|entry| entry.source_id)
                .filter(|id| state.objects.get(id).is_some_and(|o| o.name == SCUTE))
                .collect();
            (waiting.len() >= 2).then(|| {
                sacrificed = waiting.last().copied();
                GameAction::ActivateAbility {
                    source_id: altar,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                }
            })
        }
        WaitingFor::PayCost { .. } => sacrificed.map(|victim| GameAction::SelectCards {
            cards: vec![victim],
        }),
        _ => None,
    });
    assert_eq!(stop, Stop::Priority);
    let end = board.state();
    let victim = sacrificed.expect("a Scute Swarm was sacrificed");
    assert!(start.objects[&victim].is_token);
    assert!(!end.objects.contains_key(&victim));
    assert_eq!(named(end, SCUTE), 2 - 1 + 2);
    assert_eq!(predicted_run_for_tests(&start, end), Some((2, 1)));
}

/// The take of `count` from `board`'s offer: the offer, the end state, the take's record as
/// `(count, delivered, cycles, applied)`, and its per-repetition TokenCreated events.
fn take_from(
    mut board: Board,
    count: u32,
) -> (GameState, GameState, (u32, u32, usize, u32), Vec<usize>) {
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    let offer = board.state().clone();
    reset_take_cost();
    let mut taken = offer.clone();
    let created = created_per_repetition(&take_recorded(&mut taken, count).events);
    let records = take_cost_records();
    let record = records.last().expect("the take is recorded");
    let record = (
        record.count,
        record.delivered,
        record.cycles.len(),
        record.applied,
    );
    (offer, taken, record, created)
}

/// The take of `count` on board G from its offer of two Scutes: Scutes and objects gained, the
/// take's record, and its per-repetition TokenCreated events.
fn take_on_g(count: u32) -> (usize, usize, (u32, u32, usize, u32), Vec<usize>) {
    let (offer, taken, record, created) =
        take_from(board(1, 6, &[], LoopDetectionMode::Interactive), count);
    assert_eq!(named(&offer, SCUTE), 2);
    (
        named(&taken, SCUTE),
        taken.objects.len() - offer.objects.len(),
        record,
        created,
    )
}

/// D6a: three Scutes on four Forests never see six lands, Azorius Chancery being the fifth, so
/// each Scute trigger makes one Insect (CR 111.1) and the leaf is not self-multiplying: the
/// applied take's last repetition resolves its whole run, recording all three TokenCreated.
#[test]
fn a_take_of_insect_making_triggers_tallies_nothing() {
    let (offer, taken, record, created) =
        take_from(board(3, 4, &[], LoopDetectionMode::Interactive), 6);
    assert_eq!(
        (named(&offer, SCUTE), offered_count(&offer)),
        (3, Some(IterationCount::Fixed(1000)))
    );
    assert_eq!(record, (6, 6, 3, 3));
    assert_eq!(created, vec![3, 3]);
    let gained: Vec<_> = (taken.objects.values())
        .filter(|object| !offer.objects.contains_key(&object.id))
        .collect();
    assert_eq!(gained.len(), 6 * 3);
    assert!(
        gained
            .iter()
            .all(|object| object.is_token && object.name == "Insect Token"),
        "{:?}",
        gained.iter().map(|object| &object.name).collect::<Vec<_>>()
    );
}

/// K2: a take of nine on board G delivers every repetition, though its last one's run is
/// 2·2⁸ = 512 Scute triggers (CR 117.4): 2·2⁹ = 1 024 Scutes, each copy its own object
/// (CR 707.2, CR 111.1). Two repetitions are measured, six applied and the last performed with
/// members 3..512 tallied, so its record carries 2 TokenCreated. The offered `Fixed(12)` is not
/// taken here for its debug cost; the derivation is the same.
#[test]
fn a_large_doubling_take_delivers_every_repetition() {
    let (scutes, gained, record, created) = take_on_g(9);
    assert_eq!(
        (scutes, gained, record),
        (1024, 2 * (2usize.pow(9) - 1), (9, 9, 3, 6))
    );
    assert_eq!(created, vec![2, 2]);
}

/// K2-P: the same board's take of eight with every repetition performed (no tally guard
/// (`TallyingOccurrences`); the take guard holds) drains its last run of 2·2⁷ = 256 Scute triggers
/// whole, each resolving when both seats pass (CR 117.4): 2·2⁸ = 512 Scutes.
#[test]
fn a_performed_doubling_take_drains_its_last_run() {
    let (scutes, gained, record, created) = {
        let _every = PerformEveryRepetition::enter();
        take_on_g(8)
    };
    assert_eq!(
        (scutes, gained, record),
        (512, 2 * (2usize.pow(8) - 1), (8, 8, 8, 0))
    );
    assert_eq!(created, vec![2, 256]);
}

/// CR 733.2a + CR 401.2: board G beside Carnival of Souls ("Whenever a creature enters, you lose 1
/// life and add {B}.") and Liliana the Repentant ("Whenever another creature or planeswalker you
/// control enters, mill two cards."), P1's Syr Konrad, the Grim ("Whenever another creature dies,
/// or a creature card is put into a graveyard from anywhere other than the battlefield, ...,
/// Syr Konrad deals 1 damage to each opponent.") opposite, P0 at 100 over 80 Swamps. The counted
/// offer states its first repetition and charges the hidden cards milled: repetition k makes 2^k
/// Scutes, Carnival takes 2^k and Liliana mills 2^(k+1), so a take of 4 leaves P0 at 69 with 32
/// Scutes. Six Grizzly Bears four cards down mill in repetition 2, whose charge grows with the
/// mill, and Konrad's 6 is delivered within it: P0 63.
#[test]
fn a_counted_take_whose_charge_grows_with_its_mill_delivers_the_hidden_damage() {
    for (bears, life) in [(0, 69), (6, 63)] {
        let (mut board, placed) = milling_board(80, bears);
        assert_eq!(board.repetition(Order::Printed), Stop::Offer, "{bears}");
        let library = &mut board.runner.state_mut().players[0].library;
        for (depth, id) in placed.iter().enumerate() {
            let at = library.index_of(id).expect("in the library");
            library.remove(at);
            library.insert(4 + depth, *id);
        }
        let signature = offered_signature(board.state()).expect("the offer's period");
        assert_eq!(
            (
                offered_count(board.state()),
                signature.scope,
                signature.period.delta.life.clone(),
                signature.period.hidden_charge,
                named(board.state(), SCUTE),
            ),
            (
                Some(IterationCount::Fixed(4)),
                SignatureScope::OneRepetition,
                std::collections::BTreeMap::from([(P0, -6)]),
                4,
                2,
            ),
            "{bears}"
        );
        reset_take_cost();
        let mut taken = board.state().clone();
        take_recorded(&mut taken, 4);
        assert_eq!(
            (
                take_cost_records().last().map(|record| record.delivered),
                taken.players[0].life,
                named(&taken, SCUTE),
            ),
            (Some(4), life, 32),
            "{bears}"
        );
    }
}

/// Board G beside Carnival of Souls and Liliana the Repentant with P1's Syr Konrad, the Grim, P0 at
/// 100 over `swamps` Swamps and `bears` Grizzly Bears, P1 over 10 Swamps.
fn milling_board(swamps: usize, bears: usize) -> (Board, Vec<ObjectId>) {
    let db = shared_card_db().expect("the integration card database");
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for name in [
        SCUTE,
        "Retreat to Coralhelm",
        "Carnival of Souls",
        "Liliana the Repentant",
    ] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let gardener = scenario.add_real_card(P0, "Budoka Gardener", Zone::Battlefield, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let chancery = scenario.add_real_card(P0, "Azorius Chancery", Zone::Hand, db);
    scenario.add_real_card(P1, "Syr Konrad, the Grim", Zone::Battlefield, db);
    for _ in 0..swamps {
        scenario.add_real_card(P0, "Swamp", Zone::Library, db);
    }
    let placed: Vec<ObjectId> = (0..bears)
        .map(|_| scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db))
        .collect();
    for _ in 0..10 {
        scenario.add_real_card(P1, "Swamp", Zone::Library, db);
    }
    scenario.with_life(P0, 100);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let board = Board {
        runner,
        gardener,
        chancery,
    };
    (board, placed)
}

/// CR 121.4 + CR 504.1 + CR 704.5b: a counted offer whose mill doubles each repetition is declared
/// at the most repetitions after which the proposer keeps the card its next draw step takes, read
/// from the counting replay's performance.
#[test]
fn a_counted_growing_mill_declares_the_count_that_keeps_its_next_draw() {
    let (mut board, _) = milling_board(50, 0);
    assert_eq!(board.repetition(Order::Printed), Stop::Offer);
    let state = board.state().clone();
    let signature = offered_signature(&state).expect("the offer's period");
    assert_eq!(signature.scope, SignatureScope::OneRepetition);
    assert_eq!(signature.period.delta.library_delta.get(&P0), Some(&-4));
    assert_eq!(offered_count(&state), Some(IterationCount::Fixed(4)));
    assert_eq!(state.library_of(P0).len(), 48);
    assert_eq!(
        (state.phase, state.active_player),
        (Phase::PreCombatMain, P0)
    );
    let template = match &state.waiting_for {
        WaitingFor::LoopShortcut {
            schema,
            declaration,
            ..
        } => schema.suggestion(declaration.as_ref()).cloned(),
        _ => unreachable!("offered_signature read the offer"),
    };
    let take = |count: u32| {
        let mut taken = state.clone();
        apply(
            &mut taken,
            P0,
            GameAction::DeclareShortcut {
                count: IterationCount::Fixed(count),
                template: template.clone(),
            },
        )
        .expect("the declaration is dispatched");
        while let WaitingFor::RespondToShortcut { player, .. } = taken.waiting_for.clone() {
            apply(
                &mut taken,
                player,
                GameAction::RespondToShortcut {
                    response: ShortcutResponse::Accept,
                },
            )
            .expect("each opponent accepts");
        }
        assert!(!taken.players[0].is_eliminated, "{count}");
        taken.library_of(P0).len()
    };
    assert_eq!(take(4), 0);

    let declares = |state: &GameState| -> Vec<IterationCount> {
        engine::ai_support::legal_actions(state)
            .into_iter()
            .filter_map(|action| match action {
                GameAction::DeclareShortcut { count, .. } => Some(count),
                _ => None,
            })
            .collect()
    };
    assert_eq!(declares(&state), vec![IterationCount::Fixed(3)]);
    assert_eq!(take(3), 20);

    let restored = serde_json::from_value::<engine::types::game_state::PersistedGameState>(
        serde_json::to_value(&state).expect("the offer state serializes"),
    )
    .expect("the offer state deserializes")
    .into_game_state()
    .expect("the offer state restores");
    let restored_actions = engine::ai_support::legal_actions(&restored);
    assert!(
        matches!(
            restored_actions.as_slice(),
            [
                GameAction::DeclareShortcut {
                    count: IterationCount::Fixed(3),
                    ..
                },
                GameAction::DeclineShortcut
            ]
        ),
        "{restored_actions:?}"
    );
}
