//! CR 613.8a: an effect in layer 6 that removes all abilities from an object
//! changes the existence of the effects that object's abilities generate, so
//! those effects wait for the removal and never apply, whatever the timestamps.
//! An effect that already started in an earlier layer continues (CR 613.6).

use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ContinuousModification, StaticDefinition, TargetFilter, TypedFilter};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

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
    chieftain_of(scenario, P0)
}

fn chieftain_of(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Goblin Chieftain", 2, 2)
        .with_subtypes(vec!["Goblin"])
        .from_oracle_text(CHIEFTAIN)
        .id()
}

fn piker(scenario: &mut GameScenario) -> ObjectId {
    piker_of(scenario, P0)
}

fn piker_of(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Goblin Piker", 2, 1)
        .with_subtypes(vec!["Goblin"])
        .id()
}

fn aura(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], text)
        .id()
}

fn turn_to_frog(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Turn to Frog", true, TURN_TO_FROG)
        .id()
}

fn next_upkeep(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("no attackers");
    runner.advance_to_upkeep();
    assert!(runner.state().turn_number > turn, "the turn ended");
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

const KENRITHS_TRANSFORMATION: &str =
    "Enchant creature\nWhen this Aura enters, draw a card.\nEnchanted creature loses all \
     abilities and is a green Elk creature with base power and toughness 3/3. (It loses all \
     other card types and creature types.)";
const CONTROL_MAGIC: &str = "Enchant creature\nYou control enchanted creature.";
const NATURALIZE: &str = "Destroy target artifact or enchantment.";
const OPALESCENCE: &str = "Each other non-Aura enchantment is a creature in addition to its \
                           other types and has base power and base toughness each equal to \
                           its mana value.";
const CLONE: &str = "You may have this creature enter as a copy of any creature on the \
                     battlefield.";

#[test]
fn every_printed_removal_aura_ends_the_grant() {
    for (name, text) in [
        ("Kenrith's Transformation", KENRITHS_TRANSFORMATION),
        ("Darksteel Mutation", DARKSTEEL_MUTATION),
    ] {
        let mut scenario = scenario();
        scenario.add_creature_to_library_top(P0, "Card", 1, 1);
        let lord = chieftain(&mut scenario);
        let goblin = piker(&mut scenario);
        let removal = aura(&mut scenario, name, text);
        let mut runner = scenario.build();
        assert_eq!(read(&mut runner, goblin), (3, 2, true), "{name}");

        runner.cast(removal).target_object(lord).resolve();

        assert_eq!(read(&mut runner, goblin), (2, 1, false), "{name}");
    }
}

/// The lord becomes a land (layer 4), and loses its abilities in layer 6.
#[test]
fn imprisoned_in_the_moon_ends_the_grant() {
    let db = shared_card_db().expect("the committed card fixture must load");
    let mut scenario = scenario();
    let lord = chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    let moon = scenario.add_real_card(P0, "Imprisoned in the Moon", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    runner.cast(moon).target_object(lord).resolve();

    assert_eq!(runner.state().objects[&moon].zone, Zone::Battlefield);
    assert_eq!(read(&mut runner, goblin), (2, 1, false));
}

#[test]
fn the_grant_returns_when_a_temporary_removal_wears_off() {
    let mut scenario = scenario();
    let lord = chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    let frog = turn_to_frog(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(frog).target_object(lord).resolve();
    assert_eq!(read(&mut runner, goblin), (2, 1, false));

    next_upkeep(&mut runner);

    assert_eq!(read(&mut runner, goblin), (3, 2, true));
}

#[test]
fn the_grant_returns_when_the_removal_leaves() {
    let mut scenario = scenario();
    let lord = chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    let mutation = aura(&mut scenario, "Darksteel Mutation", DARKSTEEL_MUTATION);
    let naturalize = scenario
        .add_spell_to_hand_from_oracle(P0, "Naturalize", true, NATURALIZE)
        .id();
    let mut runner = scenario.build();
    runner.cast(mutation).target_object(lord).resolve();
    assert_eq!(read(&mut runner, goblin), (2, 1, false));

    runner.cast(naturalize).target_object(mutation).resolve();

    assert_eq!(read(&mut runner, goblin), (3, 2, true));
}

#[test]
fn a_removal_ends_only_the_lord_it_reaches() {
    let mut scenario = scenario();
    let first = chieftain(&mut scenario);
    let _second = chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    let frog = turn_to_frog(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(read(&mut runner, goblin), (4, 3, true));

    runner.cast(frog).target_object(first).resolve();

    assert_eq!(read(&mut runner, goblin), (3, 2, true));
}

/// The lord's owner, its controller and the other player's Goblins all differ.
#[test]
fn a_stolen_lord_without_abilities_grants_to_neither_player() {
    let mut scenario = scenario();
    let lord = chieftain_of(&mut scenario, P1);
    let mine = piker_of(&mut scenario, P0);
    let theirs = piker_of(&mut scenario, P1);
    let steal = aura(&mut scenario, "Control Magic", CONTROL_MAGIC);
    let mutation = aura(&mut scenario, "Darksteel Mutation", DARKSTEEL_MUTATION);
    let mut runner = scenario.build();
    runner.cast(steal).target_object(lord).resolve();
    assert_eq!(read(&mut runner, mine), (3, 2, true));
    assert_eq!(read(&mut runner, theirs), (2, 1, false));

    runner.cast(mutation).target_object(lord).resolve();

    assert_eq!(read(&mut runner, mine), (2, 1, false));
    assert_eq!(read(&mut runner, theirs), (2, 1, false));
}

#[test]
fn a_lord_entering_under_humility_grants_nothing() {
    let mut scenario = scenario();
    let goblin = piker(&mut scenario);
    scenario.add_enchantment_from_oracle(P1, "Humility", HUMILITY);
    let lord = scenario
        .add_creature_to_hand_from_oracle(P0, "Goblin Chieftain", 2, 2, CHIEFTAIN)
        .with_subtypes(vec!["Goblin"])
        .id();
    let mut runner = scenario.build();

    runner.cast(lord).resolve();

    assert_eq!(read(&mut runner, goblin), (1, 1, false));
    mark_layers_full(runner.state_mut());
    assert_eq!(read(&mut runner, goblin), (1, 1, false));
}

/// The copy keeps its abilities when the original loses them.
#[test]
fn a_copy_of_the_lord_still_grants_when_the_original_cannot() {
    let mut scenario = scenario();
    let lord = chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    let clone = scenario
        .add_creature_to_hand_from_oracle(P0, "Clone", 0, 0, CLONE)
        .id();
    let frog = turn_to_frog(&mut scenario);
    let mut runner = scenario.build();
    runner
        .cast(clone)
        .replacement_choice(0)
        .copy_target(lord)
        .resolve();
    assert_eq!(read(&mut runner, goblin), (4, 3, true));

    runner.cast(frog).target_object(lord).resolve();

    assert_eq!(read(&mut runner, goblin), (3, 2, true));
}

/// CR 613.6: Humility removes its own ability and still applies, also to a
/// creature that enters.
#[test]
fn humility_made_a_creature_still_applies_to_an_entrant() {
    let mut scenario = scenario();
    let _lord = chieftain(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Opalescence", OPALESCENCE);
    scenario.add_enchantment_from_oracle(P0, "Humility", HUMILITY);
    let entrant = scenario
        .add_creature_to_hand(P0, "Goblin Piker", 2, 1)
        .with_subtypes(vec!["Goblin"])
        .id();
    let mut runner = scenario.build();
    flush_layers(runner.state_mut());

    runner.cast(entrant).resolve();

    assert_eq!(read(&mut runner, entrant), (1, 1, false));
    mark_layers_full(runner.state_mut());
    assert_eq!(read(&mut runner, entrant), (1, 1, false));
}

/// CR 613.8a: Humility, made a creature, loses its ability to Turn to Frog
/// before it applies, so the Chieftain keeps its own.
#[test]
fn turning_an_animated_humility_into_a_frog_restores_the_lord() {
    let mut scenario = scenario();
    let _lord = chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Opalescence", OPALESCENCE);
    let humility = scenario
        .add_enchantment_from_oracle(P0, "Humility", HUMILITY)
        .id();
    let frog = turn_to_frog(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(read(&mut runner, goblin), (1, 1, false));

    runner.cast(frog).target_object(humility).resolve();

    assert_eq!(read(&mut runner, goblin), (3, 2, true));
}

/// CR 613.6: an older effect that started in layer 4 does not wait for a newer
/// removal on its source, so the removal still strips what it granted.
#[test]
fn a_started_effect_keeps_its_timestamp_place_before_a_newer_removal() {
    let mut scenario = scenario();
    scenario.add_creature_from_oracle(P0, "Ygra, Eater of All", 6, 6, YGRA);
    let ally = scenario.add_creature(P0, "Bystander", 3, 3).id();
    scenario.add_enchantment_from_oracle(P0, "Humility", HUMILITY);
    let mut runner = scenario.build();

    flush_layers(runner.state_mut());

    let ally = &runner.state().objects[&ally];
    assert!(ally
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Food"));
    assert!(ally.abilities.is_empty());
}

/// Synthetic: no printed card applies a grant before "loses all abilities"
/// within one ability (nearest: Darksteel Mutation, whose "loses all other
/// abilities" applies before its own indestructible). One ability's own parts
/// never wait for each other, so they apply in written order.
#[test]
fn one_ability_applies_its_own_parts_in_written_order() {
    let mut scenario = scenario();
    let source = scenario
        .add_creature(P0, "Synthetic source", 2, 2)
        .with_static_definition(
            StaticDefinition::continuous()
                .affected(TargetFilter::Typed(TypedFilter::creature()))
                .modifications(vec![
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Flying,
                    },
                    ContinuousModification::RemoveAllAbilities,
                ]),
        )
        .id();
    let mut runner = scenario.build();

    flush_layers(runner.state_mut());

    assert!(!runner.state().objects[&source].has_keyword(&Keyword::Flying));
}
