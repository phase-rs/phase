//! Jared Carthalion (phase-rs/phase#6868) through the real activation pipeline.
//!
//! The −3 clause "equal to the number of colors it is" was not supported, so no creature got
//! counters. The −6 rider "If that card was all colors" was dropped, so it always applied.

use engine::game::object_reads::Reader;
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const PASS_LIMIT: usize = 10;

// Verbatim Oracle text.
const JARED: &str = "[+1]: Create a 3/3 Kavu creature token with trample that's all colors.\n\
    [−3]: Choose up to two target creatures. For each of them, put a number of +1/+1 counters \
    on it equal to the number of colors it is.\n\
    [−6]: Return target multicolored card from your graveyard to your hand. If that card was \
    all colors, draw a card and create two Treasure tokens.\n\
    Jared Carthalion can be your commander.";
const MURDER: &str = "Destroy target creature.";
const MOONLACE: &str = "Target spell or permanent becomes colorless.";

const MINUS_THREE: usize = 1;
const MINUS_SIX: usize = 2;

/// The printed name, mana cost, power and toughness of a creature.
type Printed = (&'static str, &'static [ManaCostShard], u32, i32, i32);

const GRIZZLY_BEARS: Printed = ("Grizzly Bears", &[ManaCostShard::Green], 1, 2, 2);
const WATCHWOLF: Printed = (
    "Watchwolf",
    &[ManaCostShard::Green, ManaCostShard::White],
    0,
    3,
    3,
);
const ORNITHOPTER: Printed = ("Ornithopter", &[], 0, 0, 2);
const FUSION_ELEMENTAL: Printed = (
    "Fusion Elemental",
    &[
        ManaCostShard::White,
        ManaCostShard::Blue,
        ManaCostShard::Black,
        ManaCostShard::Red,
        ManaCostShard::Green,
    ],
    0,
    8,
    8,
);
const YORE_TILLER_NEPHILIM: Printed = (
    "Yore-Tiller Nephilim",
    &[
        ManaCostShard::White,
        ManaCostShard::Blue,
        ManaCostShard::Black,
        ManaCostShard::Red,
    ],
    0,
    2,
    2,
);

fn cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 6868);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn jared(scenario: &mut GameScenario, loyalty: u32) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(P0, "Jared Carthalion", "Jared", loyalty, JARED)
        .with_mana_cost(cost(FUSION_ELEMENTAL.1, 0))
        .id()
}

fn creature(scenario: &mut GameScenario, player: PlayerId, printed: Printed) -> ObjectId {
    let (name, shards, generic, power, toughness) = printed;
    scenario
        .add_creature(player, name, power, toughness)
        .with_mana_cost(cost(shards, generic))
        .id()
}

fn plus_counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn assert_completed(state: &GameState) {
    assert!(state.stack.is_empty(), "the ability has left the stack");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
        "no prompt is pending, got {:?}",
        state.waiting_for
    );
}

fn assert_loyalty(state: &GameState, jared: ObjectId, expected: u32) {
    assert_eq!(
        state.objects[&jared].loyalty(Reader::Outside),
        Some(expected)
    );
}

/// CR 105.2: each target gets counters for its own colors, not the first target's or Jared's.
#[test]
fn minus_three_counts_each_targets_own_colors() {
    let mut scenario = scenario();
    let jared = jared(&mut scenario, 5);
    let bears = creature(&mut scenario, P1, GRIZZLY_BEARS);
    let elemental = creature(&mut scenario, P0, FUSION_ELEMENTAL);
    let watchwolf = creature(&mut scenario, P2, WATCHWOLF);
    let mut runner = scenario.build();

    let outcome = runner
        .activate(jared, MINUS_THREE)
        .target_objects(&[bears, elemental])
        .resolve();

    let state = outcome.state();
    assert_completed(state);
    assert_loyalty(state, jared, 2);
    assert_eq!(plus_counters(state, bears), 1);
    assert_eq!(plus_counters(state, elemental), 5);
    assert_eq!(plus_counters(state, watchwolf), 0);
}

/// CR 105.2c: a colorless creature has no color, so it gets no counters.
#[test]
fn minus_three_gives_a_colorless_creature_nothing() {
    let mut scenario = scenario();
    let jared = jared(&mut scenario, 5);
    let ornithopter = creature(&mut scenario, P1, ORNITHOPTER);
    let watchwolf = creature(&mut scenario, P2, WATCHWOLF);
    let mut runner = scenario.build();

    let outcome = runner
        .activate(jared, MINUS_THREE)
        .target_objects(&[ornithopter, watchwolf])
        .resolve();

    let state = outcome.state();
    assert_completed(state);
    assert_eq!(plus_counters(state, ornithopter), 0);
    assert_eq!(plus_counters(state, watchwolf), 2);
}

/// CR 115.6: "up to two" also allows no target. Passes without the fix; it guards the empty case.
#[test]
fn minus_three_with_no_targets_puts_no_counters() {
    let mut scenario = scenario();
    let jared = jared(&mut scenario, 5);
    let bears = creature(&mut scenario, P1, GRIZZLY_BEARS);
    let watchwolf = creature(&mut scenario, P2, WATCHWOLF);
    let mut runner = scenario.build();

    let outcome = runner.activate(jared, MINUS_THREE).resolve();

    let state = outcome.state();
    assert_completed(state);
    assert_loyalty(state, jared, 2);
    for id in [jared, bears, watchwolf] {
        assert_eq!(plus_counters(state, id), 0);
    }
}

struct Response {
    runner: GameRunner,
    elemental: ObjectId,
    watchwolf: ObjectId,
    bears: ObjectId,
}

/// P0 activates the −3 on Fusion Elemental and then Watchwolf, and P1 responds with `spell`
/// targeting Fusion Elemental. Returns once the response has resolved, with the −3 still waiting.
fn respond_to_minus_three(
    name: &str,
    text: &str,
    spell_cost: ManaCost,
    mana: Vec<ManaType>,
) -> Response {
    let mut scenario = scenario();
    let jared = jared(&mut scenario, 5);
    let elemental = creature(&mut scenario, P0, FUSION_ELEMENTAL);
    let watchwolf = creature(&mut scenario, P2, WATCHWOLF);
    let bears = creature(&mut scenario, P1, GRIZZLY_BEARS);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P1, name, true, text)
        .with_mana_cost(spell_cost)
        .id();
    let pool = mana
        .into_iter()
        .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(P1, pool);
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: jared,
            ability_index: MINUS_THREE,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 can activate the −3");
    for target in [elemental, watchwolf] {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { player: P0, .. }
            ),
            "expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("the creature is a legal target");
    }
    assert_eq!(runner.state().stack.len(), 1);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 can pass priority");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "P1 must be able to respond, got {:?}",
        runner.state().waiting_for
    );

    runner.cast(spell).target_object(elemental).commit();
    assert_eq!(runner.state().stack.len(), 2);
    pass_until_stack_len(&mut runner, 1);

    Response {
        runner,
        elemental,
        watchwolf,
        bears,
    }
}

fn pass_until_stack_len(runner: &mut GameRunner, len: usize) {
    for _ in 0..PASS_LIMIT {
        if runner.state().stack.len() == len {
            break;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "unexpected prompt: {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::PassPriority)
            .expect("a player with priority can pass");
    }
    assert_eq!(runner.state().stack.len(), len);
}

/// CR 608.2b: the illegal target gets nothing and the other one keeps its own count.
#[test]
fn minus_three_skips_a_destroyed_target() {
    let mut board = respond_to_minus_three(
        "Murder",
        MURDER,
        cost(&[ManaCostShard::Black, ManaCostShard::Black], 1),
        vec![ManaType::Black; 3],
    );
    assert_eq!(
        board.runner.state().objects[&board.elemental].zone,
        Zone::Graveyard,
        "Murder resolves while the −3 waits"
    );

    pass_until_stack_len(&mut board.runner, 0);

    let state = board.runner.state();
    assert_completed(state);
    assert_eq!(plus_counters(state, board.elemental), 0);
    assert_eq!(plus_counters(state, board.watchwolf), 2);
    assert_eq!(plus_counters(state, board.bears), 0);
}

/// CR 608.2h: colors are counted on resolution, not on activation.
#[test]
fn minus_three_reads_colors_on_resolution() {
    let mut board = respond_to_minus_three(
        "Moonlace",
        MOONLACE,
        cost(&[ManaCostShard::Blue], 0),
        vec![ManaType::Blue],
    );
    let elemental = &board.runner.state().objects[&board.elemental];
    assert_eq!(elemental.zone, Zone::Battlefield);
    assert_eq!(elemental.color, Vec::<ManaColor>::new());

    pass_until_stack_len(&mut board.runner, 0);

    let state = board.runner.state();
    assert_completed(state);
    assert_eq!(plus_counters(state, board.elemental), 0);
    assert_eq!(plus_counters(state, board.watchwolf), 2);
}

/// Activates the −6 on `printed` in P0's graveyard, with three cards in P0's library.
fn minus_six(printed: Printed) -> (CastOutcome, ObjectId) {
    let (name, shards, generic, power, toughness) = printed;
    let mut scenario = scenario();
    let jared = jared(&mut scenario, 6);
    let card = scenario
        .add_creature_to_graveyard(P0, name, power, toughness)
        .with_mana_cost(cost(shards, generic))
        .id();
    scenario.with_library_top(P0, &["Plains", "Island", "Swamp"]);
    let mut runner = scenario.build();

    let outcome = runner
        .activate(jared, MINUS_SIX)
        .target_object(card)
        .resolve();
    (outcome, card)
}

fn p0_treasures(state: &GameState) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            let object = &state.objects[*id];
            object.is_token && object.name == "Treasure Token" && object.controller == P0
        })
        .count()
}

/// CR 105.1: four colors are not all colors, so the card returns and nothing else happens.
#[test]
fn minus_six_on_a_four_color_card_only_returns_it() {
    let (outcome, card) = minus_six(YORE_TILLER_NEPHILIM);

    let state = outcome.state();
    assert_completed(state);
    assert_eq!(state.objects[&card].zone, Zone::Hand);
    assert_eq!(state.players[0].library.len(), 3, "no card is drawn");
    assert_eq!(p0_treasures(state), 0);
}

/// CR 608.2h: the card has moved to a hidden zone, so its graveyard exit record is read.
#[test]
fn minus_six_on_an_all_color_card_draws_and_makes_treasures() {
    let (outcome, card) = minus_six(FUSION_ELEMENTAL);

    let state = outcome.state();
    assert_completed(state);
    assert_eq!(state.objects[&card].zone, Zone::Hand);
    assert_eq!(state.players[0].library.len(), 2, "one card is drawn");
    assert_eq!(p0_treasures(state), 2);
}
