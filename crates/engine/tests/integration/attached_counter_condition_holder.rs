//! An attached static's counter condition reads the object its subject names.
//!
//! CR 700.7: "this Equipment" / "this Aura" is that particular object, so its
//! counters are counted (Gavel of the Righteous, Merseine). The pronoun "it" in
//! Venarian Gold's untap line is the enchanted creature.

use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::keywords::has_keyword;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::counter::CounterType;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;

const GAVEL: &str = "At the beginning of combat on your turn, put a charge counter on this Equipment.\nEquipped creature gets +1/+1 for each counter on this Equipment.\nAs long as this Equipment has four or more counters on it, equipped creature has double strike.\nEquip—Pay {3} or remove a counter from this Equipment.";
const MERSEINE: &str = "Enchant creature\nThis Aura enters with three net counters on it.\nEnchanted creature doesn't untap during its controller's untap step if this Aura has a net counter on it.\nPay enchanted creature's mana cost: Remove a net counter from this Aura. Only the controller of the enchanted creature may activate this ability.";
const VENARIAN_GOLD: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature and put X sleep counters on it.\nEnchanted creature doesn't untap during its controller's untap step if it has a sleep counter on it.\nAt the beginning of the upkeep of enchanted creature's controller, remove a sleep counter from that creature.";

fn charge() -> CounterType {
    CounterType::Generic("charge".to_string())
}

fn add_gavel(scenario: &mut GameScenario, charge_counters: u32) -> ObjectId {
    let gavel = scenario
        .add_creature(P0, "Gavel of the Righteous", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(GAVEL)
        .id();
    scenario.with_counter(gavel, charge(), charge_counters);
    gavel
}

fn refresh_layers(runner: &mut GameRunner) {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
}

fn has_double_strike(runner: &mut GameRunner, id: ObjectId) -> bool {
    refresh_layers(runner);
    has_keyword(&runner.state().objects[&id], &Keyword::DoubleStrike)
}

struct CombatResult {
    gavel_counters: u32,
    power: Option<i32>,
    defender_life_lost: i32,
}

/// Equip a 2/2 with the Gavel, go to combat so its trigger adds a charge
/// counter, and attack P1 unblocked.
fn attack_with_gavel(gavel_counters: u32, creature_counters: u32) -> CombatResult {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creature = scenario.add_creature(P0, "Gavel Bearer", 2, 2).id();
    scenario.with_counter(creature, CounterType::Plus1Plus1, creature_counters);
    let gavel = add_gavel(&mut scenario, gavel_counters);

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), gavel, creature);
    let life_before = runner.life(P1);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(creature, AttackTarget::Player(P1))])
        .expect("the equipped creature attacks");
    runner.combat_damage();

    refresh_layers(&mut runner);
    CombatResult {
        gavel_counters: runner.state().objects[&gavel]
            .counters(Reader::Outside)
            .get(&charge())
            .copied()
            .unwrap_or(0),
        power: runner.state().objects[&creature].power(Reader::Outside),
        defender_life_lost: life_before - runner.life(P1),
    }
}

/// CR 700.7 + CR 122.1 + CR 702.4b: the Gavel's fourth counter turns double
/// strike on. Three counters after the trigger leave it off.
#[test]
fn gavel_own_counters_turn_double_strike_on() {
    let four = attack_with_gavel(3, 0);
    assert_eq!(four.gavel_counters, 4);
    assert_eq!(four.power, Some(6));
    assert_eq!(four.defender_life_lost, 12);

    let three = attack_with_gavel(2, 0);
    assert_eq!(three.gavel_counters, 3);
    assert_eq!(three.power, Some(5));
    assert_eq!(three.defender_life_lost, 5);
}

/// CR 700.7: four counters on the equipped creature do not count.
#[test]
fn gavel_ignores_counters_on_the_equipped_creature() {
    let result = attack_with_gavel(0, 4);
    assert_eq!(result.gavel_counters, 1);
    assert_eq!(result.power, Some(7));
    assert_eq!(result.defender_life_lost, 7);
}

/// CR 700.7 + CR 611.3a: each Gavel reads its own counters, on whichever
/// creature it is attached to now.
#[test]
fn each_gavel_reads_its_own_counters_after_moving() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario.add_creature(P0, "First Bearer", 2, 2).id();
    let second = scenario.add_creature(P0, "Second Bearer", 2, 2).id();
    let third = scenario.add_creature(P0, "Third Bearer", 2, 2).id();
    let charged = add_gavel(&mut scenario, 4);
    let empty = add_gavel(&mut scenario, 0);

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), charged, first);
    attach_to(runner.state_mut(), empty, second);
    assert!(has_double_strike(&mut runner, first));
    assert!(!has_double_strike(&mut runner, second));
    assert!(!has_double_strike(&mut runner, third));

    attach_to(runner.state_mut(), charged, third);
    assert!(has_double_strike(&mut runner, third));
    assert!(!has_double_strike(&mut runner, first));
    assert!(!has_double_strike(&mut runner, second));
}

#[derive(Clone, Copy, Debug)]
enum CounterOn {
    Aura,
    Creature,
}

/// Put P0's Aura on a tapped P1 creature, place one counter, and run P1's untap
/// step. Returns whether the enchanted creature is still tapped.
fn host_stays_tapped(name: &str, text: &str, kind: &str, counter_on: CounterOn) -> bool {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(P1, "Enchanted Bear", 2, 2).id();
    let free = scenario.add_creature(P1, "Free Bear", 2, 2).id();
    let aura = scenario
        .add_creature(P0, name, 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], text)
        .id();
    let holder = match counter_on {
        CounterOn::Aura => aura,
        CounterOn::Creature => host,
    };
    scenario.with_counter(holder, CounterType::Generic(kind.to_string()), 1);

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, host);
    for id in [host, free] {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
    }
    runner.advance_to_upkeep();

    let state = runner.state();
    assert_eq!(state.active_player, P1, "{name}: reached P1's turn");
    assert_eq!(state.phase, Phase::Upkeep, "{name}");
    assert_eq!(
        state.objects[&aura].attached_to,
        Some(AttachTarget::Object(host)),
        "{name}: the Aura stays on its creature"
    );
    assert!(!state.objects[&free].tapped, "{name}: the untap step ran");
    state.objects[&host].tapped
}

/// CR 502.3 + CR 700.7: Merseine's "this Aura has" reads the Aura, Venarian
/// Gold's "it has" reads the enchanted creature.
#[test]
fn untap_restriction_reads_the_counter_holder_its_subject_names() {
    assert!(host_stays_tapped(
        "Merseine",
        MERSEINE,
        "net",
        CounterOn::Aura
    ));
    assert!(!host_stays_tapped(
        "Merseine",
        MERSEINE,
        "net",
        CounterOn::Creature
    ));
    assert!(!host_stays_tapped(
        "Venarian Gold",
        VENARIAN_GOLD,
        "sleep",
        CounterOn::Aura
    ));
    assert!(host_stays_tapped(
        "Venarian Gold",
        VENARIAN_GOLD,
        "sleep",
        CounterOn::Creature
    ));
}
