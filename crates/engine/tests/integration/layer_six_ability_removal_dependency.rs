//! CR 613.8a: an effect in layer 6 that removes all abilities from an object
//! changes the existence of the effects that object's abilities generate, so
//! those effects wait for the removal and never apply, whatever the timestamps.
//! An effect that already started in an earlier layer continues (CR 613.6).

use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;

const CHIEFTAIN: &str = "Haste\nOther Goblin creatures you control get +1/+1 and have haste.";
const HUMILITY: &str = "All creatures lose all abilities and have base power and toughness 1/1.";
const TURN_TO_FROG: &str = "Until end of turn, target creature loses all abilities and becomes a \
                            blue Frog with base power and toughness 1/1.";
const DARKSTEEL_MUTATION: &str = "Enchant creature\nEnchanted creature is an Insect artifact \
                                  creature with base power and toughness 0/1 and has \
                                  indestructible, and it loses all other abilities, card types, \
                                  and creature types.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn chieftain(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Goblin Chieftain", 2, 2)
        .with_subtypes(vec!["Goblin"])
        .from_oracle_text(CHIEFTAIN)
        .id()
}

fn piker(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Goblin Piker", 2, 1)
        .with_subtypes(vec!["Goblin"])
        .id()
}

/// Power, toughness and whether the object has haste, after a layer flush.
fn read(runner: &mut GameRunner, id: ObjectId) -> (i32, i32, bool) {
    flush_layers(runner.state_mut());
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside).expect("a creature"),
        object.toughness(Reader::Outside).expect("a creature"),
        object.has_keyword(&Keyword::Haste),
    )
}

#[test]
fn resolved_removal_ends_an_older_lords_grant() {
    let mut scenario = scenario();
    let lord = chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    let frog = scenario
        .add_spell_to_hand_from_oracle(P0, "Turn to Frog", true, TURN_TO_FROG)
        .id();
    let mut runner = scenario.build();
    assert_eq!(read(&mut runner, goblin), (3, 2, true));

    runner.cast(frog).target_object(lord).resolve();

    assert_eq!(read(&mut runner, goblin), (2, 1, false));
}

#[test]
fn removal_from_an_aura_ends_an_older_lords_grant() {
    let mut scenario = scenario();
    let lord = chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    let mutation = scenario
        .add_spell_to_hand_from_oracle(P0, "Darksteel Mutation", false, DARKSTEEL_MUTATION)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], DARKSTEEL_MUTATION)
        .id();
    let mut runner = scenario.build();

    runner.cast(mutation).target_object(lord).resolve();

    assert_eq!(read(&mut runner, goblin), (2, 1, false));
    assert_eq!(read(&mut runner, lord), (0, 1, false));
}

#[test]
fn humility_ends_an_older_lords_grant_and_its_later_layers() {
    let mut scenario = scenario();
    let _lord = chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Humility", HUMILITY);
    let mut runner = scenario.build();

    // The Chieftain's effect never starts in layer 6, so its +1/+1 does not
    // apply in layer 7 either.
    assert_eq!(read(&mut runner, goblin), (1, 1, false));
}

#[test]
fn a_creature_entering_later_gets_nothing_from_a_lord_without_abilities() {
    let mut scenario = scenario();
    let _lord = chieftain(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Humility", HUMILITY);
    let entrant = scenario
        .add_creature_to_hand(P0, "Goblin Piker", 2, 1)
        .with_subtypes(vec!["Goblin"])
        .id();
    let mut runner = scenario.build();
    flush_layers(runner.state_mut());

    runner.cast(entrant).resolve();
    assert_eq!(read(&mut runner, entrant), (1, 1, false));

    // A full layer pass agrees with the entry.
    mark_layers_full(runner.state_mut());
    assert_eq!(read(&mut runner, entrant), (1, 1, false));
}

#[test]
fn a_removal_that_misses_the_lord_leaves_its_grant() {
    let mut scenario = scenario();
    let _lord = chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    let bystander = scenario.add_creature(P0, "Bystander", 3, 3).id();
    let frog = scenario
        .add_spell_to_hand_from_oracle(P0, "Turn to Frog", true, TURN_TO_FROG)
        .id();
    let mut runner = scenario.build();

    runner.cast(frog).target_object(bystander).resolve();

    assert_eq!(read(&mut runner, goblin), (3, 2, true));
}

/// Verbatim Oracle text (Ygra, Eater of All), its layer-4 and layer-6 ability.
const YGRA: &str = "Other creatures are Food artifacts in addition to their other types and have \
                    \"{2}, {T}, Sacrifice this permanent: You gain 3 life.\"";

#[test]
fn an_effect_that_started_before_layer_six_continues() {
    let mut scenario = scenario();
    let ygra = scenario
        .add_creature_from_oracle(P0, "Ygra, Eater of All", 6, 6, YGRA)
        .id();
    let ally = scenario.add_creature(P0, "Bystander", 3, 3).id();
    let frog = scenario
        .add_spell_to_hand_from_oracle(P0, "Turn to Frog", true, TURN_TO_FROG)
        .id();
    let mut runner = scenario.build();

    runner.cast(frog).target_object(ygra).resolve();
    flush_layers(runner.state_mut());

    // CR 613.6: the layer-4 part started, so the layer-6 part still applies.
    let ally = &runner.state().objects[&ally];
    assert!(ally
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Food"));
    assert_eq!(ally.abilities.len(), 1);
}
