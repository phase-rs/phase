//! "If one or more +1/+1 counters are moved this way, you gain that much life and
//! draw a card" (Black Panther, Wakandan King) and "If no counters were removed
//! this way" (Bounty of the Luxa). Part of phase-rs/phase#12759.
//!
//! CR 122.5: a counter is moved only if it is removed from one object and put
//! onto another. CR 608.2c: "this way" reads the preceding instruction.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

const P2: PlayerId = PlayerId(2);

const BLACK_PANTHER: &str = "First strike\nSurvey the Realm — Whenever Black Panther or another creature you control enters, put a +1/+1 counter on target land you control.\nMine Vibranium — {3}: Move all +1/+1 counters from target land you control onto target creature. If one or more +1/+1 counters are moved this way, you gain that much life and draw a card.";
const BOUNTY: &str = "At the beginning of your first main phase, remove all flood counters from this enchantment. If no counters were removed this way, put a flood counter on this enchantment and draw a card. Otherwise, add {C}{G}{U}.";
const DOUBLING_SEASON: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.\nIf an effect would put one or more counters on a permanent you control, it puts twice that many of those counters on that permanent instead.";
const HARDENED_SCALES: &str = "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.";
const CORPSEJACK_MENACE: &str = "If one or more +1/+1 counters would be put on a creature you control, twice that many +1/+1 counters are put on it instead.";
const SOLEMNITY: &str = "Players can't get counters.\nCounters can't be put on artifacts, creatures, enchantments, or lands.";
const VORINCLEX: &str = "Trample, haste\nIf you would put one or more counters on a permanent or player, put twice that many of each of those kinds of counters on that permanent or player instead.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";
const BOOMERANG: &str = "Return target permanent to its owner's hand.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const LIVING_PLANE: &str = "All lands are 1/1 creatures that are still lands.";
const PLATINUM_EMPERION: &str = "Your life total can't change. (You can't gain or lose life. You can't pay any amount of life except 0.)";

fn scenario_at(phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(phase);
    for player in [P0, P1, P2] {
        for _ in 0..5 {
            scenario.add_card_to_library_top(player, "Wastes");
        }
    }
    scenario
}

/// Black Panther, a Forest holding `counters` +1/+1 counters, and {3} in P0's pool.
fn panther_board(counters: u32) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let panther = scenario
        .add_creature_from_oracle(P0, "Black Panther, Wakandan King", 2, 2, BLACK_PANTHER)
        .id();
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    scenario.with_counter(land, CounterType::Plus1Plus1, counters);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    (scenario, panther, land)
}

fn counters(runner: &GameRunner, id: ObjectId, kind: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    counters(runner, id, &CounterType::Plus1Plus1)
}

/// Life and library size of each of the three players.
fn totals(runner: &GameRunner) -> [(i32, usize); 3] {
    [P0, P1, P2].map(|player| {
        (
            runner.life(player),
            runner.state().players[usize::from(player.0)].library.len(),
        )
    })
}

/// P0 gained `life` and drew `cards`; the other players are untouched.
fn assert_payoff(runner: &GameRunner, before: [(i32, usize); 3], life: i32, cards: usize) {
    let after = totals(runner);
    assert_eq!(after[0].0 - before[0].0, life, "P0 life gained");
    assert_eq!(before[0].1 - after[0].1, cards, "P0 cards drawn");
    assert_eq!(after[1..], before[1..], "the other players are untouched");
}

/// Answer each target slot in order with `targets`, until the action is announced.
fn choose_targets(runner: &mut GameRunner, targets: &[ObjectId]) {
    while let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for {
        let target = TargetRef::Object(targets[selection.current_slot]);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(target),
            })
            .expect("choose target");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {:?}",
        runner.state().waiting_for
    );
}

fn activate(runner: &mut GameRunner, panther: ObjectId, land: ObjectId, creature: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: panther,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Mine Vibranium");
    choose_targets(runner, &[land, creature]);
    assert_eq!(runner.state().stack.len(), 1, "the ability is on the stack");
    assert_eq!(runner.state().players[0].mana_pool.total(), 0, "{{3}} paid");
}

fn cast(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
    choose_targets(runner, &[target]);
}

/// Pass priority until the stack holds `depth` objects or a prompt needs an answer.
fn resolve_down_to(runner: &mut GameRunner, depth: usize) -> Vec<GameEvent> {
    let mut events = Vec::new();
    while runner.state().stack.len() > depth
        && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
    {
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority")
                .events,
        );
    }
    events
}

fn resolved_move(events: &[GameEvent], panther: ObjectId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::MoveCounters,
                source_id,
                ..
            } if *source_id == panther
        )
    })
}

/// Activate, resolve, and require that the move instruction was reached.
fn activate_and_resolve(
    runner: &mut GameRunner,
    panther: ObjectId,
    land: ObjectId,
    creature: ObjectId,
) {
    activate(runner, panther, land, creature);
    let events = resolve_down_to(runner, 0);
    assert!(
        resolved_move(&events, panther),
        "reach guard: the move resolved"
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn moving_three_counters_gains_three_life_and_draws() {
    let (mut scenario, panther, land) = panther_board(3);
    let creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let before = totals(&runner);

    activate_and_resolve(&mut runner, panther, land, creature);

    assert_eq!(plus_counters(&runner, land), 0);
    assert_eq!(plus_counters(&runner, creature), 3);
    assert_payoff(&runner, before, 3, 1);
}

#[test]
fn moving_no_counters_gains_nothing_and_draws_nothing() {
    let (mut scenario, panther, land) = panther_board(0);
    let creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let before = totals(&runner);

    activate_and_resolve(&mut runner, panther, land, creature);

    assert_payoff(&runner, before, 0, 0);
}

/// CR 122.5: the counters a doubling effect adds were not moved.
#[test]
fn doubled_counters_do_not_raise_the_amount_moved() {
    let (mut scenario, panther, land) = panther_board(2);
    scenario.add_enchantment_from_oracle(P0, "Doubling Season", DOUBLING_SEASON);
    let creature = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let before = totals(&runner);

    activate_and_resolve(&mut runner, panther, land, creature);

    assert_eq!(plus_counters(&runner, creature), 4);
    assert_payoff(&runner, before, 2, 1);
}

/// CR 616.1: the move pauses on a replacement-order choice and still counts.
#[test]
fn move_paused_on_a_replacement_choice_still_counts() {
    let mut results = Vec::new();
    for index in [0, 1] {
        let (mut scenario, panther, land) = panther_board(2);
        scenario.add_enchantment_from_oracle(P0, "Hardened Scales", HARDENED_SCALES);
        scenario.add_creature_from_oracle(P0, "Corpsejack Menace", 4, 4, CORPSEJACK_MENACE);
        let creature = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let mut runner = scenario.build();
        let before = totals(&runner);

        activate(&mut runner, panther, land, creature);
        resolve_down_to(&mut runner, 0);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P0, .. }
            ),
            "got {:?}",
            runner.state().waiting_for
        );
        assert_payoff(&runner, before, 0, 0);

        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("order the replacements");
        resolve_down_to(&mut runner, 0);

        assert!(runner.state().stack.is_empty());
        assert_eq!(plus_counters(&runner, land), 0);
        assert_payoff(&runner, before, 2, 1);
        results.push(plus_counters(&runner, creature));
    }
    results.sort_unstable();
    assert_eq!(results, [5, 6]);
}

/// CR 122.5: counters that can't be put on the recipient are not moved.
#[test]
fn solemnity_stops_the_move_and_the_payoff() {
    let (mut scenario, panther, land) = panther_board(2);
    scenario.add_enchantment_from_oracle(P0, "Solemnity", SOLEMNITY);
    let creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let before = totals(&runner);

    activate_and_resolve(&mut runner, panther, land, creature);

    assert_eq!(plus_counters(&runner, land), 2);
    assert_eq!(plus_counters(&runner, creature), 0);
    assert_payoff(&runner, before, 0, 0);
}

/// CR 122.5: only the counters both removed and put count after halving.
#[test]
fn halved_counters_lower_the_amount_moved() {
    for (start, on_land, moved) in [(3, 0, 1), (1, 1, 0)] {
        let (mut scenario, panther, land) = panther_board(start);
        scenario.add_creature_from_oracle(P1, "Vorinclex, Monstrous Raider", 6, 6, VORINCLEX);
        let creature = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let mut runner = scenario.build();
        let before = totals(&runner);

        activate_and_resolve(&mut runner, panther, land, creature);

        assert_eq!(plus_counters(&runner, land), on_land);
        assert_eq!(plus_counters(&runner, creature), moved);
        let life = i32::from(moved > 0);
        assert_payoff(&runner, before, life, usize::from(moved > 0));
    }
}

/// CR 608.2b: with one target illegal the counters don't move.
#[test]
fn one_illegal_target_moves_nothing() {
    for bounce_land in [true, false] {
        let (mut scenario, panther, land) = panther_board(3);
        let creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let island = scenario.add_basic_land(P1, ManaColor::Blue);
        let second_island = scenario.add_basic_land(P1, ManaColor::Blue);
        let (name, text, shards, target) = if bounce_land {
            (
                "Boomerang",
                BOOMERANG,
                vec![ManaCostShard::Blue, ManaCostShard::Blue],
                land,
            )
        } else {
            ("Unsummon", UNSUMMON, vec![ManaCostShard::Blue], creature)
        };
        let spell = scenario
            .add_spell_to_hand_from_oracle(P1, name, true, text)
            .with_mana_cost(ManaCost::Cost { shards, generic: 0 })
            .id();
        let mut runner = scenario.build();
        let before = totals(&runner);

        activate(&mut runner, panther, land, creature);
        runner.act(GameAction::PassPriority).expect("P0 passes");
        cast(&mut runner, spell, target);
        assert!(
            runner.state().objects[&island].tapped || runner.state().objects[&second_island].tapped,
            "the spell was paid for"
        );
        resolve_down_to(&mut runner, 1);
        assert_eq!(runner.state().objects[&target].zone, Zone::Hand);
        let events = resolve_down_to(&mut runner, 0);

        assert!(
            resolved_move(&events, panther),
            "reach guard: the move resolved"
        );
        assert!(runner.state().stack.is_empty());
        if bounce_land {
            assert_eq!(plus_counters(&runner, creature), 0);
        } else {
            assert_eq!(plus_counters(&runner, land), 3);
        }
        assert_payoff(&runner, before, 0, 0);
    }
}

/// CR 608.2b: with both targets illegal the ability doesn't resolve.
#[test]
fn both_targets_illegal_the_ability_does_not_resolve() {
    let (mut scenario, panther, land) = panther_board(3);
    let creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    for _ in 0..3 {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    let boomerang = scenario
        .add_spell_to_hand_from_oracle(P1, "Boomerang", true, BOOMERANG)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P1, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    let before = totals(&runner);

    activate(&mut runner, panther, land, creature);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    cast(&mut runner, boomerang, land);
    cast(&mut runner, unsummon, creature);
    resolve_down_to(&mut runner, 1);
    assert_eq!(runner.state().objects[&land].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Hand);
    let events = resolve_down_to(&mut runner, 0);

    assert!(!resolved_move(&events, panther));
    assert!(runner.state().stack.is_empty());
    assert_payoff(&runner, before, 0, 0);
}

/// CR 115.3 + CR 122.5: one animated land as both targets moves nothing.
#[test]
fn same_object_as_both_targets_moves_nothing() {
    let (mut scenario, panther, land) = panther_board(2);
    scenario.add_enchantment_from_oracle(P0, "Living Plane", LIVING_PLANE);
    let mut runner = scenario.build();
    engine::game::layers::evaluate_layers(runner.state_mut());
    let before = totals(&runner);

    activate_and_resolve(&mut runner, panther, land, land);

    assert_eq!(plus_counters(&runner, land), 2);
    assert_payoff(&runner, before, 0, 0);
}

/// The guard asks about counters moved, not about life gained.
#[test]
fn platinum_emperion_still_draws() {
    let (mut scenario, panther, land) = panther_board(2);
    scenario.add_creature_from_oracle(P0, "Platinum Emperion", 8, 8, PLATINUM_EMPERION);
    let creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let before = totals(&runner);

    activate_and_resolve(&mut runner, panther, land, creature);

    assert_eq!(plus_counters(&runner, creature), 2);
    assert_payoff(&runner, before, 0, 1);
}

fn flood() -> CounterType {
    CounterType::Generic("flood".to_string())
}

/// Bounty of the Luxa with `counters` flood counters, its first-main trigger on
/// the stack (the draw step's card is already drawn).
fn bounty_on_the_stack(
    counters_to_add: u32,
    boomerang: bool,
) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let mut scenario = scenario_at(Phase::Upkeep);
    let bounty = scenario
        .add_enchantment_from_oracle(P0, "Bounty of the Luxa", BOUNTY)
        .id();
    scenario.with_counter(bounty, flood(), counters_to_add);
    let spell = boomerang.then(|| {
        scenario.add_basic_land(P1, ManaColor::Blue);
        scenario.add_basic_land(P1, ManaColor::Blue);
        scenario
            .add_spell_to_hand_from_oracle(P1, "Boomerang", true, BOOMERANG)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
                generic: 0,
            })
            .id()
    });
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().stack.len(), 1, "the Bounty trigger");
    (runner, bounty, spell)
}

/// P0's mana pool as (total, colorless, green, blue).
fn pool(runner: &GameRunner) -> (usize, usize, usize, usize) {
    let pool = &runner.state().players[0].mana_pool;
    (
        pool.total(),
        pool.count_color(ManaType::Colorless),
        pool.count_color(ManaType::Green),
        pool.count_color(ManaType::Blue),
    )
}

#[test]
fn bounty_without_flood_counters_adds_one_and_draws() {
    let (mut runner, bounty, _) = bounty_on_the_stack(0, false);
    let before = totals(&runner);

    resolve_down_to(&mut runner, 0);

    assert!(runner.state().stack.is_empty());
    assert_eq!(counters(&runner, bounty, &flood()), 1);
    assert_payoff(&runner, before, 0, 1);
    assert_eq!(pool(&runner), (0, 0, 0, 0));
}

/// Bounty of the Luxa ruling: several counters still give {C}{G}{U} once.
#[test]
fn bounty_with_flood_counters_removes_them_and_adds_mana_once() {
    for start in [1, 2] {
        let (mut runner, bounty, _) = bounty_on_the_stack(start, false);
        let before = totals(&runner);

        resolve_down_to(&mut runner, 0);

        assert!(runner.state().stack.is_empty());
        assert_eq!(counters(&runner, bounty, &flood()), 0);
        assert_payoff(&runner, before, 0, 0);
        assert_eq!(pool(&runner), (3, 1, 1, 1));
    }
}

/// Bounty of the Luxa ruling: gone from the battlefield, nothing is removed or
/// put back, but its controller still draws.
#[test]
fn bounty_returned_to_hand_still_draws() {
    let (mut runner, bounty, spell) = bounty_on_the_stack(1, true);
    let spell = spell.expect("Boomerang was staged");
    let before = totals(&runner);

    runner.act(GameAction::PassPriority).expect("P0 passes");
    cast(&mut runner, spell, bounty);
    resolve_down_to(&mut runner, 1);
    assert_eq!(runner.state().objects[&bounty].zone, Zone::Hand);
    resolve_down_to(&mut runner, 0);

    assert!(runner.state().stack.is_empty());
    assert_eq!(counters(&runner, bounty, &flood()), 0);
    assert_payoff(&runner, before, 0, 1);
    assert_eq!(pool(&runner), (0, 0, 0, 0));
}
