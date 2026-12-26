//! CR 107.3a: an {X} commitment whose only affordable X is 0.
//!
//! The AI announces a spell before it announces X, so the waste has to be read
//! before the cast. Three readings are covered, all on candidates the engine
//! issues for real cards:
//!
//! - the veto, when every effect is proven to do nothing (Exsanguinate for 0);
//! - the penalty, when the cast buys nothing itself but some payoff elsewhere
//!   could want it (Walking Ballista, a prepared copy, Pull from Tomorrow,
//!   Worldsoul's Rage). The candidate stays in the pool, so the search can still
//!   price that payoff;
//! - no opinion, when the cast does something at X=0 or may trigger something.
//!
//! A burn spell's X=0 is judged at the `ChooseXValue` prompt instead, because a
//! larger X is affordable there.
// The auto-trait (`Send`) proof for the im-backed `GameState` exceeds the default
// recursion limit of 128 (a future-incompatibility error on newer toolchains).
#![recursion_limit = "512"]

use std::sync::{Arc, Mutex};

use engine::ai_support::build_decision_context;
use engine::game::effects::prepare::prepare_object;
use engine::game::printed_cards::snapshot_object_face;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::card::LayoutKind;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use phase_ai::config::{create_config, AiConfig, AiDifficulty, Platform};
use phase_ai::context::AiContext;
use phase_ai::score_candidates;
use phase_ai::search::emit_trace_for_candidate;
use tracing::subscriber::with_default;
use tracing::Subscriber;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::Layer;

const WALKING_BALLISTA: &str = "This creature enters with X +1/+1 counters on it.\n{4}: Put a +1/+1 counter on this creature.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target.";
const HANGARBACK_WALKER: &str = "This creature enters with X +1/+1 counters on it.\nWhen this creature dies, create a 1/1 colorless Thopter artifact creature token with flying for each +1/+1 counter on this creature.\n{1}, {T}: Put a +1/+1 counter on this creature.";
const EVOLVING_WILDS: &str = "{T}, Sacrifice this land: Search your library for a basic land card, put it onto the battlefield tapped, then shuffle.";
const GLORIOUS_ANTHEM: &str = "Creatures you control get +1/+1.";
const RHYTHM_OF_THE_WILD: &str = "Creature spells you control can't be countered.\nNontoken creatures you control have riot. (They enter with your choice of a +1/+1 counter or haste.)";
const BLOOD_ARTIST: &str = "Whenever this creature or another creature dies, target player loses 1 life and you gain 1 life.";
const PHYREXIAN_ARENA: &str = "At the beginning of your upkeep, you draw a card and lose 1 life.";
const MONASTERY_SWIFTSPEAR: &str = "Haste\nProwess (Whenever you cast a noncreature spell, this creature gets +1/+1 until end of turn.)";
const VEDALKEN_ARCHMAGE: &str = "Whenever you cast an artifact spell, draw a card.";
const CABAL_RITUAL: &str = "Add {B}{B}{B}.\nThreshold — Add {B}{B}{B}{B}{B} instead if there are seven or more cards in your graveyard.";
const GRAPESHOT: &str = "Grapeshot deals 1 damage to any target.\nStorm (When you cast this spell, copy it for each spell cast before it this turn. You may choose new targets for the copies.)";
const RECKLESS_BUSHWHACKER: &str = "Surge {1}{R} (You may cast this spell for its surge cost if you or a teammate has cast another spell this turn.)\nHaste\nWhen this creature enters, if its surge cost was paid, other creatures you control get +1/+0 and gain haste until end of turn.";
const GRAVETILLER_WURM: &str = "Trample\nMorbid — This creature enters with four +1/+1 counters on it if a creature died this turn.";
const FATAL_PUSH: &str = "Destroy target creature if it has mana value 2 or less.\nRevolt — Destroy that creature if it has mana value 4 or less instead if a permanent left the battlefield under your control this turn.";
const JADZI: &str = "Jadzi enters prepared. (While it's prepared, you may cast a copy of its spell. Doing so unprepares it.)\nWhen Jadzi enters, draw two cards, then discard two cards.";
const ORACLES_GIFT: &str = "Create X 0/0 green and blue Fractal creature tokens, then put X +1/+1 counters on each Fractal you control.";
const HARMONIZED_TRIO: &str = "{T}, Tap two untapped creatures you control: This creature becomes prepared. (While it's prepared, you may cast a copy of its spell. Doing so unprepares it.)";
const BRAINSTORM: &str =
    "Draw three cards, then put two cards from your hand on top of your library in any order.";
const PULL_FROM_TOMORROW: &str = "Draw X cards, then discard a card.";
const FIERY_TEMPER: &str = "Fiery Temper deals 3 damage to any target.\nMadness {R} (If you discard this card, discard it into exile. When you do, cast it for its madness cost or put it into your graveyard.)";
const WORLDSOULS_RAGE: &str = "Worldsoul's Rage deals X damage to any target. Put up to X land cards from your hand and/or graveyard onto the battlefield tapped.";
const METEOR_SHOWER: &str =
    "Meteor Shower deals X plus 1 damage divided as you choose among any number of targets.";
const EXSANGUINATE: &str =
    "Each opponent loses X life. You gain life equal to the life lost this way.";
const FRACTAL_SUMMONING: &str =
    "Create a 0/0 green and blue Fractal creature token. Put X +1/+1 counters on it.";
const CRATERS_CLAWS: &str = "Crater's Claws deals X damage to any target.\nFerocious — Crater's Claws deals X plus 2 damage instead if you control a creature with power 4 or greater.";
const FIREBALL: &str = "This spell costs {1} more to cast for each target beyond the first.\nFireball deals X damage divided evenly, rounded down, among any number of targets.";
const THE_CROWD_GOES_WILD: &str = "Assist (Another player can pay up to {X} of this spell's cost. You choose the value of X.)\nSupport X. (Put a +1/+1 counter on each of up to X target creatures.)\nEach creature with a +1/+1 counter on it gains trample until end of turn.";
const CONFLAGRATE: &str = "Conflagrate deals X damage divided as you choose among any number of targets.\nFlashback—{R}{R}, Discard X cards. (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const BANQUET_GUESTS: &str = "Affinity for Foods (This spell costs {1} less to cast for each Food you control.)\nTrample\nThis creature enters with twice X +1/+1 counters on it.\n{2}, Sacrifice a Food: This creature gains indestructible until end of turn.";
const FOOD: &str = "{2}, {T}, Sacrifice this token: You gain 3 life.";
const ETHERIUM_SCULPTOR: &str = "Artifact spells you cast cost {1} less to cast.";
const GOBLIN_ELECTROMANCER: &str = "Instant and sorcery spells you cast cost {1} less to cast.";
const STROKE_OF_GENIUS: &str = "Target player draws X cards.";
const THALIA: &str = "First strike\nNoncreature spells cost {1} more to cast.";
const YOUNG_PYROMANCER: &str =
    "Whenever you cast an instant or sorcery spell, create a 1/1 red Elemental creature token.";
const GLIMPSE_OF_NATURE: &str = "Whenever you cast a creature spell this turn, draw a card.";

/// Every search tier with a distinct selection rule.
const LEVELS: [AiDifficulty; 3] = [
    AiDifficulty::VeryEasy,
    AiDifficulty::Medium,
    AiDifficulty::VeryHard,
];

/// The two-player root beam (`SearchConfig::max_branching`). A wider root may
/// drop a penalised candidate before the search sees it.
const ROOT_BEAM: usize = 5;

/// Measurement mode: the search is bounded by nodes, never by wall-clock.
fn config(difficulty: AiDifficulty) -> AiConfig {
    create_config(difficulty, Platform::Native).into_measurement(42)
}

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: shards.to_vec(),
    }
}

/// The AI's main phase, with stocked libraries, so no line ends by drawing from an empty one.
fn board(lands: &[ManaColor]) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"; 30]);
    scenario.with_library_top(P1, &["Forest"; 30]);
    for &color in lands {
        scenario.add_basic_land(P0, color);
    }
    scenario
}

/// Finishes a board.
type Extra = fn(&mut GameScenario);

fn walking_ballista(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Walking Ballista", 0, 0)
        .as_artifact_creature()
        .with_subtypes(vec!["Construct"])
        .with_mana_cost(cost(0, &[ManaCostShard::X, ManaCostShard::X]))
        .from_oracle_text(WALKING_BALLISTA)
        .id()
}

fn cast_action(state: &GameState, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: state.objects[&spell].card_id,
        targets: Vec::new(),
        payment_mode: CastPaymentMode::Auto,
    }
}

/// `spell` in the AI's hand on `scenario`, and the action that casts it.
fn casting(scenario: GameScenario, spell: ObjectId) -> (GameState, GameAction) {
    let state = scenario.build().state().clone();
    let action = cast_action(&state, spell);
    (state, action)
}

/// Walking Ballista on a board that `extra` finishes.
fn ballista_with(
    lands: &[ManaColor],
    extra: impl FnOnce(&mut GameScenario),
) -> (GameState, GameAction) {
    let mut scenario = board(lands);
    let ballista = walking_ballista(&mut scenario);
    extra(&mut scenario);
    casting(scenario, ballista)
}

/// An instant or sorcery in the AI's hand beside `lands`.
fn spell_with(
    lands: &[ManaColor],
    name: &str,
    is_instant: bool,
    mana_cost: ManaCost,
    text: &str,
) -> (GameScenario, ObjectId) {
    let mut scenario = board(lands);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, is_instant, text)
        .with_mana_cost(mana_cost)
        .id();
    (scenario, spell)
}

fn pull_from_tomorrow(lands: &[ManaColor]) -> (GameScenario, ObjectId) {
    use ManaCostShard::{Blue, X};
    let (name, mana_cost) = ("Pull from Tomorrow", cost(0, &[X, Blue, Blue]));
    spell_with(lands, name, true, mana_cost, PULL_FROM_TOMORROW)
}

fn worldsouls_rage(lands: &[ManaColor]) -> (GameScenario, ObjectId) {
    use ManaCostShard::{Green, Red, X};
    let (name, mana_cost) = ("Worldsoul's Rage", cost(0, &[X, Red, Green]));
    spell_with(lands, name, false, mana_cost, WORLDSOULS_RAGE)
}

/// What one policy says about a candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opinion {
    Rejected,
    /// A score in the critical band.
    Penalised,
    Silent,
}

/// Collects the policy breakdown the AI traces for one candidate.
#[derive(Default, Clone)]
struct Trace(Arc<Mutex<String>>);

impl tracing::field::Visit for Trace {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if matches!(field.name(), "top_policies" | "rejects") {
            let mut text = self.0.lock().expect("one thread writes the trace");
            text.push_str(&format!("{}={value:?}\n", field.name()));
        }
    }
}

impl<S: Subscriber> Layer<S> for Trace {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        event.record(&mut self.clone());
    }
}

/// The registry's verdict from `policy` on `action`, which the engine must have
/// issued. The trace lists every veto and the three largest scores, so a score in
/// the critical band is always in it.
fn opinion(
    state: &GameState,
    action: &GameAction,
    policy: &str,
    difficulty: AiDifficulty,
) -> Opinion {
    let config = config(difficulty);
    let decision = build_decision_context(state);
    let candidate = decision
        .candidates
        .iter()
        .find(|candidate| candidate.action == *action)
        .unwrap_or_else(|| panic!("reach guard: the engine must issue {action:?}"));
    let trace = Trace::default();
    let context = AiContext::empty(&config.weights);
    with_default(tracing_subscriber::registry().with(trace.clone()), || {
        emit_trace_for_candidate(state, &decision, candidate, P0, &config, &context)
    });
    let text = trace.0.lock().expect("one thread writes the trace").clone();
    let (scores, rejects) = text
        .split_once("rejects=")
        .unwrap_or_else(|| panic!("reach guard: the candidate must be traced, got {text:?}"));
    if rejects.contains(&format!("\"{policy}:")) {
        return Opinion::Rejected;
    }
    let delta = scores
        .split('"')
        .find(|entry| entry.starts_with(&format!("{policy}:")))
        .and_then(|entry| entry.split(['=', '[']).nth(1))
        .map_or(0.0, |delta| delta.parse::<f64>().expect("a traced delta"));
    match delta {
        delta if delta < -5.0 => Opinion::Penalised,
        0.0 => Opinion::Silent,
        delta => panic!("{policy} gave {delta}, outside every expected band"),
    }
}

fn assert_gate(state: &GameState, action: &GameAction, expected: Opinion) {
    for difficulty in LEVELS {
        assert_eq!(
            opinion(state, action, "XCastGate", difficulty),
            expected,
            "{difficulty:?}: {action:?}"
        );
    }
}

/// `action` has a finite score at every level, on a root the beam keeps whole.
fn assert_offered(state: &GameState, action: &GameAction) {
    let issued = build_decision_context(state).candidates.len();
    assert!(issued <= ROOT_BEAM, "reach guard: {issued} candidates");
    for difficulty in LEVELS {
        assert!(
            score_of(state, action, difficulty).is_finite(),
            "{difficulty:?}: {action:?}"
        );
    }
}

fn score_of(state: &GameState, action: &GameAction, difficulty: AiDifficulty) -> f64 {
    let scored = score_candidates(state, P0, &config(difficulty));
    scored
        .iter()
        .find(|(scored, _)| scored == action)
        .map(|&(_, score)| score)
        .unwrap_or_else(|| panic!("{difficulty:?}: {action:?} is not in {scored:?}"))
}

/// Announces `spell` and stops at the engine's X prompt.
fn at_x_prompt(scenario: GameScenario, spell: ObjectId) -> GameState {
    let mut runner = scenario.build();
    let action = cast_action(runner.state(), spell);
    runner.act(action).expect("the cast must be legal");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseXValue { max: 1.., .. }
        ),
        "reach guard: a larger X is affordable, got {:?}",
        runner.state().waiting_for
    );
    runner.state().clone()
}

// ---------------------------------------------------------------------------
// Creatures that enter with X counters
// ---------------------------------------------------------------------------

/// CR 704.5f: Ballista for 0 is put into the graveyard before anyone can act.
#[test]
fn walking_ballista_without_mana_is_penalised_below_passing() {
    let bare = ballista_with(&[], |_| {});
    let fetch_only = ballista_with(&[], |scenario| {
        scenario.add_land_from_oracle(P0, "Evolving Wilds", EVOLVING_WILDS);
    });
    for (state, action) in [bare, fetch_only] {
        assert_gate(&state, &action, Opinion::Penalised);
        for difficulty in LEVELS {
            let pass = score_of(&state, &GameAction::PassPriority, difficulty);
            let cast = score_of(&state, &action, difficulty);
            assert!(pass > cast, "{difficulty:?}: pass {pass}, cast {cast}");
        }
    }
}

/// The gate says nothing once X=1 is affordable. Which X is then announced is left
/// to the search: the levels without one tie X=0 with X=1, and Hard prefers X=0, so
/// only the two levels that get it right are pinned.
#[test]
fn walking_ballista_with_two_lands_is_cast_for_one() {
    let mut scenario = board(&[ManaColor::Red, ManaColor::Red]);
    let ballista = walking_ballista(&mut scenario);
    let state = at_x_prompt(scenario, ballista);
    for difficulty in [AiDifficulty::Medium, AiDifficulty::VeryHard] {
        let one = score_of(&state, &GameAction::ChooseX { value: 1 }, difficulty);
        let zero = score_of(&state, &GameAction::ChooseX { value: 0 }, difficulty);
        assert!(one > zero, "{difficulty:?}: X=1 {one}, X=0 {zero}");
    }
    let (state, action) = ballista_with(&[ManaColor::Red, ManaColor::Red], |_| {});
    assert_gate(&state, &action, Opinion::Silent);
}

/// A toughness bonus, a different entry, a death trigger or a cast trigger can each
/// make the cast worth it.
#[test]
fn ballista_is_not_penalised_when_the_board_may_want_it() {
    let boards: [(&str, Extra); 4] = [
        ("Glorious Anthem", |scenario| {
            scenario.add_enchantment_from_oracle(P0, "Glorious Anthem", GLORIOUS_ANTHEM);
        }),
        ("Rhythm of the Wild", |scenario| {
            scenario.add_enchantment_from_oracle(P0, "Rhythm of the Wild", RHYTHM_OF_THE_WILD);
        }),
        ("Blood Artist", |scenario| {
            scenario.add_creature_from_oracle(P0, "Blood Artist", 0, 1, BLOOD_ARTIST);
        }),
        ("Vedalken Archmage", |scenario| {
            scenario.add_creature_from_oracle(P0, "Vedalken Archmage", 0, 2, VEDALKEN_ARCHMAGE);
        }),
    ];
    for (name, extra) in boards {
        let (state, action) = ballista_with(&[], extra);
        assert_eq!(
            opinion(&state, &action, "XCastGate", AiDifficulty::Medium),
            Opinion::Silent,
            "{name}"
        );
        assert_gate(&state, &action, Opinion::Silent);
    }
}

/// CR 603.7a: once Glimpse of Nature has resolved, its delayed trigger draws a card
/// for Ballista. The same board before that is the control.
#[test]
fn ballista_is_not_penalised_after_glimpse_of_nature() {
    let mut scenario = board(&[ManaColor::Green]);
    let ballista = walking_ballista(&mut scenario);
    let glimpse = scenario
        .add_spell_to_hand_from_oracle(P0, "Glimpse of Nature", false, GLIMPSE_OF_NATURE)
        .with_mana_cost(cost(0, &[ManaCostShard::Green]))
        .id();
    let mut runner = scenario.build();
    let action = cast_action(runner.state(), ballista);
    assert_gate(runner.state(), &action, Opinion::Penalised);

    runner.cast(glimpse).resolve();
    assert_gate(runner.state(), &action, Opinion::Silent);

    let hand = runner.state().players[0].hand.len();
    runner.act(action).expect("the cast is legal");
    if matches!(runner.state().waiting_for, WaitingFor::ChooseXValue { .. }) {
        runner.act(GameAction::ChooseX { value: 0 }).expect("X=0");
    }
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand,
        "reach guard: Ballista left the hand and a card was drawn"
    );
}

/// CR 603.2b: an upkeep trigger doesn't care about the cast. CR 702.108a: prowess
/// doesn't trigger on a creature spell. CR 113.6: a Rhythm of the Wild that is still
/// in the library does nothing.
#[test]
fn unrelated_cards_do_not_hide_the_waste() {
    let (state, action) = ballista_with(&[], |scenario| {
        scenario.add_enchantment_from_oracle(P0, "Phyrexian Arena", PHYREXIAN_ARENA);
        scenario
            .add_creature(P0, "Monastery Swiftspear", 1, 2)
            .from_oracle_text_with_keywords(&["Haste", "Prowess"], MONASTERY_SWIFTSPEAR);
        scenario
            .add_spell_to_library_top(P0, "Rhythm of the Wild", false)
            .as_enchantment()
            .from_oracle_text(RHYTHM_OF_THE_WILD);
    });
    assert_gate(&state, &action, Opinion::Penalised);
}

/// Hangarback Walker's own trigger is not read here.
#[test]
fn hangarback_walker_is_not_penalised() {
    let mut scenario = board(&[]);
    let walker = scenario
        .add_creature_to_hand(P0, "Hangarback Walker", 0, 0)
        .as_artifact_creature()
        .with_subtypes(vec!["Construct"])
        .with_mana_cost(cost(0, &[ManaCostShard::X, ManaCostShard::X]))
        .from_oracle_text(HANGARBACK_WALKER)
        .id();
    let (state, action) = casting(scenario, walker);
    assert_gate(&state, &action, Opinion::Silent);
}

/// A spell count, a death this turn, or a seventh graveyard card can want the
/// cast. The penalty leaves it to the search.
#[test]
fn a_penalised_ballista_is_still_offered() {
    use ManaCostShard::{Black, Green, Red};
    let hands: [Extra; 4] = [
        |scenario| {
            scenario.with_graveyard(P0, &["Forest"; 6]);
            scenario
                .add_spell_to_hand_from_oracle(P0, "Cabal Ritual", true, CABAL_RITUAL)
                .with_mana_cost(cost(1, &[Black]));
        },
        |scenario| {
            scenario
                .add_spell_to_hand(P0, "Grapeshot", false)
                .with_mana_cost(cost(1, &[Red]))
                .from_oracle_text_with_keywords(&["Storm"], GRAPESHOT);
        },
        |scenario| {
            scenario
                .add_creature_to_hand(P0, "Reckless Bushwhacker", 2, 1)
                .with_mana_cost(cost(2, &[Red]))
                .from_oracle_text_with_keywords(&["Haste", "Surge"], RECKLESS_BUSHWHACKER);
        },
        |scenario| {
            scenario
                .add_creature_to_hand(P0, "Gravetiller Wurm", 4, 4)
                .with_mana_cost(cost(5, &[Green]))
                .from_oracle_text_with_keywords(&["Trample"], GRAVETILLER_WURM);
        },
    ];
    for hand in hands {
        let (state, action) = ballista_with(&[], hand);
        assert_gate(&state, &action, Opinion::Penalised);
        assert_offered(&state, &action);
    }
}

/// Ballista for 0 turns on revolt, so Fatal Push can destroy a creature that costs four.
fn fatal_push_board() -> (GameState, GameAction, ObjectId, ObjectId) {
    let mut scenario = board(&[ManaColor::Black]);
    let ballista = walking_ballista(&mut scenario);
    let push = scenario
        .add_spell_to_hand_from_oracle(P0, "Fatal Push", true, FATAL_PUSH)
        .with_mana_cost(cost(0, &[ManaCostShard::Black]))
        .id();
    let giant = scenario
        .add_creature(P1, "Hill Giant", 3, 3)
        .with_mana_cost(cost(3, &[ManaCostShard::Red]))
        .id();
    let (state, action) = casting(scenario, ballista);
    (state, action, push, giant)
}

#[test]
fn ballista_for_revolt_is_still_offered() {
    let (state, action, push, giant) = fatal_push_board();
    assert_gate(&state, &action, Opinion::Penalised);
    assert_offered(&state, &action);
    let [pass, cast] = [&GameAction::PassPriority, &action]
        .map(|action| score_of(&state, action, AiDifficulty::VeryHard));
    assert!(cast > pass, "the search sees revolt: {cast}, {pass}");

    let mut runner = GameRunner::from_state(state);
    runner.act(action).expect("the cast is legal");
    if matches!(runner.state().waiting_for, WaitingFor::ChooseXValue { .. }) {
        runner.act(GameAction::ChooseX { value: 0 }).expect("X=0");
    }
    runner.advance_until_stack_empty();
    runner.cast(push).target_object(giant).resolve();
    assert_eq!(
        runner.state().objects[&giant].zone,
        Zone::Graveyard,
        "reach guard: the line the candidate is kept for works"
    );
}

// ---------------------------------------------------------------------------
// Cost reductions
// ---------------------------------------------------------------------------

/// A board where a cost reduction pays for X=1, then the same board without it.
fn assert_reduction_lifts(
    make: impl Fn(bool) -> (GameScenario, ObjectId),
    without_reduction: Opinion,
) {
    let (scenario, spell) = make(true);
    let (state, action) = casting(scenario, spell);
    assert_gate(&state, &action, Opinion::Silent);
    let (scenario, spell) = make(true);
    at_x_prompt(scenario, spell);

    let (scenario, spell) = make(false);
    let (state, action) = casting(scenario, spell);
    assert_gate(&state, &action, without_reduction);
}

/// CR 702.41a: three Foods pay for X=3.
#[test]
fn banquet_guests_is_not_penalised_when_foods_pay_for_x() {
    use ManaCostShard::{Green, White, X};
    assert_reduction_lifts(
        |foods| {
            let mut scenario = board(&[ManaColor::Green, ManaColor::White]);
            if foods {
                for _ in 0..3 {
                    scenario
                        .add_artifact_from_oracle(P0, "Food", FOOD)
                        .with_subtypes(vec!["Food"]);
                }
            }
            let guests = scenario
                .add_creature_to_hand(P0, "Banquet Guests", 0, 0)
                .with_subtypes(vec!["Halfling", "Citizen"])
                .with_mana_cost(cost(0, &[X, Green, White]))
                .from_oracle_text_with_keywords(&["Affinity", "Trample"], BANQUET_GUESTS)
                .id();
            (scenario, guests)
        },
        Opinion::Penalised,
    );
}

/// CR 601.2f: Etherium Sculptor pays for half of {X}{X}.
#[test]
fn ballista_is_not_penalised_when_a_cost_reducer_pays_for_x() {
    assert_reduction_lifts(
        |sculptor| {
            let mut scenario = board(&[ManaColor::Red]);
            if sculptor {
                scenario.add_creature_from_oracle(P0, "Etherium Sculptor", 1, 2, ETHERIUM_SCULPTOR);
            }
            let ballista = walking_ballista(&mut scenario);
            (scenario, ballista)
        },
        Opinion::Penalised,
    );
}

/// An opponent's Goblin Electromancer is the control: it reduces only their spells.
fn assert_own_electromancer_lifts(
    spell: impl Fn() -> (GameScenario, ObjectId),
    without_reduction: Opinion,
) {
    assert_reduction_lifts(
        |own| {
            let (mut scenario, spell) = spell();
            let controller = if own { P0 } else { P1 };
            scenario.add_creature_from_oracle(
                controller,
                "Goblin Electromancer",
                2,
                2,
                GOBLIN_ELECTROMANCER,
            );
            (scenario, spell)
        },
        without_reduction,
    );
}

#[test]
fn pull_from_tomorrow_is_not_penalised_when_a_cost_reducer_pays_for_x() {
    assert_own_electromancer_lifts(
        || pull_from_tomorrow(&[ManaColor::Blue; 2]),
        Opinion::Penalised,
    );
}

#[test]
fn exsanguinate_is_not_rejected_when_a_cost_reducer_pays_for_x() {
    use ManaCostShard::{Black, X};
    assert_own_electromancer_lifts(
        || {
            let (lands, mana_cost) = (&[ManaColor::Black; 2], cost(0, &[X, Black, Black]));
            spell_with(lands, "Exsanguinate", false, mana_cost, EXSANGUINATE)
        },
        Opinion::Rejected,
    );
}

/// CR 601.2f: Thalia's tax takes the third Swamp, so X can only be 0. Without her
/// X=1 would be affordable.
fn taxed_exsanguinate(extra: Extra) -> (GameState, GameAction) {
    use ManaCostShard::{Black, X};
    let (lands, mana_cost) = (&[ManaColor::Black; 3], cost(0, &[X, Black, Black]));
    let (mut scenario, spell) = spell_with(lands, "Exsanguinate", false, mana_cost, EXSANGUINATE);
    scenario
        .add_creature(P1, "Thalia, Guardian of Thraben", 2, 1)
        .from_oracle_text_with_keywords(&["First strike"], THALIA);
    extra(&mut scenario);
    casting(scenario, spell)
}

#[test]
fn a_taxed_exsanguinate_is_penalised_and_still_offered() {
    let (state, action) = taxed_exsanguinate(|_| {});
    assert_gate(&state, &action, Opinion::Penalised);
    assert_offered(&state, &action);
}

#[test]
fn a_taxed_exsanguinate_that_makes_an_elemental_is_not_penalised() {
    let (state, action) = taxed_exsanguinate(|scenario| {
        scenario.add_creature_from_oracle(P0, "Young Pyromancer", 2, 1, YOUNG_PYROMANCER);
    });
    assert_gate(&state, &action, Opinion::Silent);
    assert_offered(&state, &action);
}

/// A reduction that only pays for the {2} in {X}{2}{U} leaves nothing for X.
#[test]
fn a_reduction_that_leaves_nothing_for_x_keeps_the_veto() {
    use ManaCostShard::{Blue, X};
    for (islands, expected) in [(2, Opinion::Rejected), (3, Opinion::Silent)] {
        let lands = vec![ManaColor::Blue; islands];
        let mana_cost = cost(2, &[X, Blue]);
        let (mut scenario, spell) = spell_with(
            &lands,
            "Stroke of Genius",
            true,
            mana_cost,
            STROKE_OF_GENIUS,
        );
        scenario.add_creature_from_oracle(P0, "Goblin Electromancer", 2, 2, GOBLIN_ELECTROMANCER);
        let (state, action) = casting(scenario, spell);
        assert_gate(&state, &action, expected);
    }
}

// ---------------------------------------------------------------------------
// Prepared copies
// ---------------------------------------------------------------------------

/// The spell face of a prepare card, parsed in a scenario of its own.
fn prepare_face(
    name: &str,
    is_instant: bool,
    mana_cost: ManaCost,
    text: &str,
) -> engine::game::game_object::BackFaceData {
    let (scenario, spell) = spell_with(&[], name, is_instant, mana_cost, text);
    let mut face = snapshot_object_face(&scenario.build().state().objects[&spell]);
    face.layout_kind = Some(LayoutKind::Prepare);
    face
}

/// Jadzi and Harmonized Trio, both prepared, with `islands` Islands.
fn prepared_jadzi_and_trio(islands: usize) -> (GameState, GameAction, GameAction) {
    use ManaCostShard::{Blue, X};
    let mut scenario = board(&vec![ManaColor::Blue; islands]);
    let trio = scenario
        .add_creature_from_oracle(P0, "Harmonized Trio", 1, 1, HARMONIZED_TRIO)
        .id();
    let jadzi = scenario
        .add_creature_from_oracle(P0, "Jadzi, Steward of Fate", 2, 4, JADZI)
        .id();
    let mut state = scenario.build().state().clone();
    for (permanent, face) in [
        (
            trio,
            prepare_face("Brainstorm", true, cost(0, &[Blue]), BRAINSTORM),
        ),
        (
            jadzi,
            prepare_face("Oracle's Gift", false, cost(0, &[X, X, Blue]), ORACLES_GIFT),
        ),
    ] {
        state
            .objects
            .get_mut(&permanent)
            .expect("the permanent is in play")
            .back_face = Some(face);
        prepare_object(&mut state, permanent, &mut Vec::new());
    }
    (
        state,
        GameAction::CastPreparedCopy { source: jadzi },
        GameAction::CastPreparedCopy { source: trio },
    )
}

/// CR 722.3c: each copy is read through its own prepared permanent.
#[test]
fn only_the_prepared_copy_that_does_nothing_is_penalised() {
    let (state, gift, brainstorm) = prepared_jadzi_and_trio(1);
    assert_gate(&state, &gift, Opinion::Penalised);
    assert_gate(&state, &brainstorm, Opinion::Silent);
    assert_offered(&state, &gift);
}

#[test]
fn a_prepared_copy_with_mana_for_x_is_not_penalised() {
    let (state, gift, _) = prepared_jadzi_and_trio(3);
    assert_gate(&state, &gift, Opinion::Silent);
}

// ---------------------------------------------------------------------------
// What a spell does at X=0
// ---------------------------------------------------------------------------

#[test]
fn pull_from_tomorrow_for_zero_is_penalised() {
    let (scenario, spell) = pull_from_tomorrow(&[ManaColor::Blue; 2]);
    let (state, action) = casting(scenario, spell);
    assert_gate(&state, &action, Opinion::Penalised);
}

#[test]
fn pull_from_tomorrow_is_not_penalised_when_it_draws_or_casts_a_madness_card() {
    let (scenario, spell) = pull_from_tomorrow(&[ManaColor::Blue; 4]);
    let (state, action) = casting(scenario, spell);
    assert_gate(&state, &action, Opinion::Silent);

    let (mut scenario, spell) = pull_from_tomorrow(&[ManaColor::Blue; 2]);
    scenario
        .add_spell_to_hand(P0, "Fiery Temper", true)
        .with_mana_cost(cost(1, &[ManaCostShard::Red, ManaCostShard::Red]))
        .from_oracle_text_with_keywords(&["Madness"], FIERY_TEMPER);
    let (state, action) = casting(scenario, spell);
    assert_gate(&state, &action, Opinion::Silent);
}

/// CR 601.2c: "up to X land cards" is none at X=0.
#[test]
fn worldsouls_rage_is_penalised_only_when_x_can_only_be_zero() {
    use ManaColor::{Green, Red};
    for (lands, expected) in [
        (&[Red, Green][..], Opinion::Penalised),
        (&[Red, Green, Green][..], Opinion::Silent),
    ] {
        let (scenario, spell) = worldsouls_rage(lands);
        let (state, action) = casting(scenario, spell);
        assert_gate(&state, &action, expected);
    }
}

/// X plus 1 is 1 at X=0.
#[test]
fn meteor_shower_for_one_damage_is_offered() {
    use ManaCostShard::{Red, X};
    let (name, mana_cost) = ("Meteor Shower", cost(0, &[X, X, Red]));
    let (scenario, spell) = spell_with(&[ManaColor::Red], name, false, mana_cost, METEOR_SHOWER);
    let (state, action) = casting(scenario, spell);
    assert_gate(&state, &action, Opinion::Silent);
    assert_offered(&state, &action);
}

#[test]
fn spells_proven_to_do_nothing_are_still_rejected() {
    use ManaCostShard::{Black, GreenBlue, Red, X};
    for (lands, name, shards, text) in [
        (
            &[ManaColor::Black; 2][..],
            "Exsanguinate",
            &[X, Black, Black][..],
            EXSANGUINATE,
        ),
        (
            &[ManaColor::Blue; 2][..],
            "Fractal Summoning",
            &[X, GreenBlue, GreenBlue][..],
            FRACTAL_SUMMONING,
        ),
        (
            &[ManaColor::Red][..],
            "Crater's Claws",
            &[X, Red][..],
            CRATERS_CLAWS,
        ),
        (&[ManaColor::Red][..], "Fireball", &[X, Red][..], FIREBALL),
    ] {
        let (scenario, spell) = spell_with(lands, name, false, cost(0, shards), text);
        let (state, action) = casting(scenario, spell);
        assert_gate(&state, &action, Opinion::Rejected);
    }
}

/// Ruling: with X=0 creatures that already have a +1/+1 counter still gain trample.
#[test]
fn the_crowd_goes_wild_is_not_penalised() {
    let mut scenario = board(&[ManaColor::Green]);
    let spell = scenario
        .add_spell_to_hand(P0, "The Crowd Goes Wild", false)
        .with_mana_cost(cost(0, &[ManaCostShard::X, ManaCostShard::Green]))
        .from_oracle_text_with_keywords(&["Assist", "Support"], THE_CROWD_GOES_WILD)
        .id();
    let (state, action) = casting(scenario, spell);
    assert_gate(&state, &action, Opinion::Silent);
}

// ---------------------------------------------------------------------------
// X=0 for a burn spell, when more is affordable
// ---------------------------------------------------------------------------

fn fireball_with_three_lands() -> (GameScenario, ObjectId) {
    use ManaCostShard::{Red, X};
    let mana_cost = cost(0, &[X, Red]);
    spell_with(&[ManaColor::Red; 3], "Fireball", false, mana_cost, FIREBALL)
}

fn assert_zero(state: &GameState, expected: Opinion) {
    let zero = GameAction::ChooseX { value: 0 };
    for difficulty in LEVELS {
        assert_eq!(
            opinion(state, &zero, "XValue", difficulty),
            expected,
            "{difficulty:?}"
        );
    }
}

#[test]
fn fireball_for_zero_scores_below_every_other_amount() {
    let (scenario, spell) = fireball_with_three_lands();
    let state = at_x_prompt(scenario, spell);
    assert_zero(&state, Opinion::Penalised);
    for difficulty in LEVELS {
        let [zero, one, two] =
            [0, 1, 2].map(|value| score_of(&state, &GameAction::ChooseX { value }, difficulty));
        assert!(
            zero < one && zero < two,
            "{difficulty:?}: {zero}, {one}, {two}"
        );
    }
}

/// CR 702.108a: Fireball for 0 still grows Swiftspear. CR 702.34a: Conflagrate for 0
/// is in the graveyard for its flashback.
#[test]
fn a_burn_spell_worth_casting_for_zero_is_not_penalised() {
    let (mut scenario, spell) = fireball_with_three_lands();
    scenario
        .add_creature(P0, "Monastery Swiftspear", 1, 2)
        .from_oracle_text_with_keywords(&["Haste", "Prowess"], MONASTERY_SWIFTSPEAR);
    assert_zero(&at_x_prompt(scenario, spell), Opinion::Silent);

    let mut scenario = board(&[ManaColor::Red; 3]);
    let conflagrate = scenario
        .add_spell_to_hand(P0, "Conflagrate", false)
        .with_mana_cost(cost(
            0,
            &[ManaCostShard::X, ManaCostShard::X, ManaCostShard::Red],
        ))
        .from_oracle_text_with_keywords(&["Flashback"], CONFLAGRATE)
        .id();
    assert_zero(&at_x_prompt(scenario, conflagrate), Opinion::Silent);
}
