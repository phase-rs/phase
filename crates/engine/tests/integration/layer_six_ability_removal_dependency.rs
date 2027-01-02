//! CR 613.8a: an effect in layer 6 that removes all abilities from an object
//! changes the existence of the effects that object's abilities generate, so
//! those effects wait for the removal and never apply, whatever the timestamps.
//! An effect that already started in an earlier layer continues (CR 613.6).

use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::object_reads::Reader;
use engine::game::perf_counters::{
    ability_dependency_comparisons, ability_dependency_selections,
    reset_ability_dependency_comparisons, reset_ability_dependency_selections,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    ContinuousModification, StaticDefinition, TargetFilter, TypeFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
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

const LEVITATION: &str = "Creatures you control have flying.";
const STOP_COLD: &str = "Flash\nEnchant artifact or creature\nWhen this Aura enters, tap \
                         enchanted permanent.\nEnchanted permanent loses all abilities and \
                         doesn't untap during its controller's untap step.";
const GRANTED_LORD: &str = "commanders you control get +2/+2 and have lifelink";

/// Two-player Commander: P0 casts Isamaru from the command zone, then Dancer's
/// Chakrams, whose job select Hero holds the granted lord ability. P1 holds
/// Stop Cold and enough mana for it. With `equip` false the job select trigger
/// is left on the stack.
struct Chakrams {
    runner: GameRunner,
    isamaru: ObjectId,
    chakrams: ObjectId,
    stop_colds: Vec<ObjectId>,
    /// A second P0 commander, still in the command zone.
    partner: ObjectId,
}

impl Chakrams {
    fn cast(equip: bool) -> Option<Chakrams> {
        let db = shared_card_db()?;
        let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 0x1332);
        scenario.at_phase(Phase::PreCombatMain);
        let isamaru = scenario.add_real_card(P0, "Isamaru, Hound of Konda", Zone::Hand, db);
        scenario.with_commander(isamaru);
        let partner = scenario
            .add_creature_to_hand(P0, "Synthetic partner", 1, 1)
            .id();
        scenario.with_commander(partner);
        let chakrams = scenario.add_real_card(P0, "Dancer's Chakrams", Zone::Hand, db);
        // The scenario builder doesn't read a two-type Enchant line, so the
        // printed "Enchant artifact or creature" is added as the card export has it.
        let enchant = Keyword::Enchant(TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
                TargetFilter::Typed(TypedFilter::creature()),
            ],
        });
        let stop_colds: Vec<ObjectId> = (0..2)
            .map(|_| {
                scenario
                    .add_spell_to_hand_from_oracle(P1, "Stop Cold", false, STOP_COLD)
                    .as_enchantment()
                    .with_subtypes(vec!["Aura"])
                    .from_oracle_text_with_keywords(&["Flash"], STOP_COLD)
                    .with_keyword(enchant.clone())
                    .id()
            })
            .collect();
        let mana =
            |kind: ManaType, n: usize| vec![ManaUnit::new(kind, ObjectId(0), false, vec![]); n];
        scenario.with_mana_pool(P0, mana(ManaType::White, 5));
        scenario.with_mana_pool(P1, mana(ManaType::Blue, 8));
        let mut runner = scenario.build();
        runner.cast(isamaru).resolve();
        runner.cast(chakrams).commit();
        runner.pass_both_players();
        let mut game = Chakrams {
            runner,
            isamaru,
            chakrams,
            stop_colds,
            partner,
        };
        assert_eq!(game.runner.state().stack.len(), 1, "job select triggered");
        if equip {
            game.runner.pass_both_players();
        }
        Some(game)
    }

    /// P1 casts a Stop Cold on `target` in response to whatever is on the stack.
    fn stop_cold(&mut self, target: ObjectId) {
        let aura = self.stop_colds.pop().expect("a Stop Cold in hand");
        self.runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority");
        self.runner.cast(aura).target_object(target).commit();
        while !self.runner.state().stack.is_empty() {
            self.runner.pass_both_players();
        }
        let aura = &self.runner.state().objects[&aura];
        assert_eq!(aura.zone, Zone::Battlefield);
        assert_eq!(
            aura.attached_to.and_then(|host| host.as_object()),
            Some(target)
        );
    }

    fn hero(&self) -> ObjectId {
        let state = self.runner.state();
        *state
            .battlefield
            .iter()
            .find(|id| state.objects[id].name == "Hero")
            .expect("job select made a Hero")
    }

    /// Power, toughness, lifelink and whether the object has the granted lord.
    fn read(&mut self, id: ObjectId) -> (i32, i32, bool, bool) {
        flush_layers(self.runner.state_mut());
        let object = &self.runner.state().objects[&id];
        (
            object.power(Reader::Outside).expect("a creature"),
            object.toughness(Reader::Outside).expect("a creature"),
            object.has_keyword(&Keyword::Lifelink),
            object
                .static_definitions
                .iter_all()
                .any(|definition| definition.description.as_deref() == Some(GRANTED_LORD)),
        )
    }

    /// The Hero and Isamaru, after an incremental pass and after a full one.
    fn assert_board(&mut self, hero: (i32, i32, bool, bool), isamaru: (i32, i32, bool, bool)) {
        let (hero_id, isamaru_id) = (self.hero(), self.isamaru);
        assert_eq!(self.read(hero_id), hero, "Hero");
        assert_eq!(self.read(isamaru_id), isamaru, "Isamaru");
        mark_layers_full(self.runner.state_mut());
        assert_eq!(self.read(hero_id), hero, "Hero after a full pass");
        assert_eq!(self.read(isamaru_id), isamaru, "Isamaru after a full pass");
    }

    fn is_performer(&self) -> bool {
        self.runner.state().objects[&self.hero()]
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "Performer")
    }
}

/// CR 613.6: Dancer's Chakrams starts applying in layer 4, so the Hero keeps the
/// granted ability after the Equipment loses all abilities in layer 6.
#[test]
fn a_blanked_equipment_leaves_its_started_lord_grant_working() {
    let Some(mut game) = Chakrams::cast(true) else {
        return;
    };
    game.assert_board((3, 3, true, true), (4, 4, true, false));

    game.stop_cold(game.chakrams);

    assert!(game.runner.state().objects[&game.chakrams].tapped);
    assert!(game.is_performer());
    game.assert_board((3, 3, true, true), (4, 4, true, false));
}

/// A commander that enters after the Equipment is blank gets the bonus too.
#[test]
fn a_commander_entering_after_the_equipment_is_blank_gets_the_bonus() {
    let Some(mut game) = Chakrams::cast(true) else {
        return;
    };
    game.stop_cold(game.chakrams);
    game.assert_board((3, 3, true, true), (4, 4, true, false));

    let partner = game.partner;
    game.runner.cast(partner).resolve();

    assert_eq!(
        game.runner.state().objects[&partner].zone,
        Zone::Battlefield
    );
    assert_eq!(game.read(partner), (3, 3, true, false));
    game.assert_board((3, 3, true, true), (4, 4, true, false));
    assert_eq!(game.read(partner), (3, 3, true, false));
}

/// The same when the Equipment is already blank as job select attaches it.
#[test]
fn an_equipment_blanked_before_it_attaches_still_grants_the_lord() {
    let Some(mut game) = Chakrams::cast(false) else {
        return;
    };

    game.stop_cold(game.chakrams);

    game.assert_board((3, 3, true, true), (4, 4, true, false));
}

/// CR 613.1f: the Hero's own loss of abilities still removes the granted one,
/// whether or not the Equipment has also lost its abilities.
#[test]
fn a_blanked_carrier_loses_the_granted_lord() {
    for blank_equipment_first in [false, true] {
        let Some(mut game) = Chakrams::cast(true) else {
            return;
        };
        if blank_equipment_first {
            game.stop_cold(game.chakrams);
        }

        let hero = game.hero();
        game.stop_cold(hero);

        // With the Equipment blank first, its layer 6 grant predates the Hero's
        // loss (CR 613.7), so the Hero loses lifelink and the granted ability.
        assert!(game.is_performer());
        game.assert_board((3, 3, false, false), (2, 2, false, false));
    }
}

/// Synthetic: no layer 4 part, so the grant has not started when its source
/// loses all abilities (CR 613.8a) and the recipient never gets the ability.
#[test]
fn a_blanked_source_stops_a_grant_that_never_started() {
    let mut scenario = scenario();
    let source = scenario
        .add_artifact_from_oracle(
            P0,
            "Synthetic banner",
            "Creatures you control have \"Other creatures you control get +1/+1.\"",
        )
        .id();
    let first = scenario.add_creature(P0, "First", 2, 2).id();
    let second = scenario.add_creature(P0, "Second", 2, 2).id();
    let blank = aura(
        &mut scenario,
        "Synthetic blank",
        "Enchant artifact\nEnchanted artifact loses all abilities.",
    );
    let mut runner = scenario.build();
    assert_eq!(read(&mut runner, first), (3, 3, false));

    runner.cast(blank).target_object(source).resolve();

    assert_eq!(read(&mut runner, first), (2, 2, false));
    assert_eq!(read(&mut runner, second), (2, 2, false));
}

/// CR 613.8c: after Humility has applied, nothing left in layer 6 depends on the
/// state, so the selector stops instead of comparing every pair again.
#[test]
fn the_selector_stops_once_no_removal_is_left() {
    let mut scenario = scenario();
    for _ in 0..4 {
        chieftain(&mut scenario);
    }
    let goblin = piker(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Humility", HUMILITY);
    let mut runner = scenario.build();
    mark_layers_full(runner.state_mut());
    reset_ability_dependency_selections();

    assert_eq!(read(&mut runner, goblin), (1, 1, false));

    assert_eq!(ability_dependency_selections(), 1);
}

/// The effects left after the removal keep their timestamp order.
#[test]
fn effects_after_the_removal_keep_timestamp_order() {
    for gain_is_newer in [false, true] {
        let mut scenario = scenario();
        chieftain(&mut scenario);
        let goblin = piker(&mut scenario);
        scenario.add_enchantment_from_oracle(P0, "Humility", HUMILITY);
        let gain = ("Levitation", LEVITATION);
        let lose = ("Gravity Sphere", "All creatures lose flying.");
        let cards = if gain_is_newer {
            [lose, gain]
        } else {
            [gain, lose]
        };
        for (name, text) in cards {
            scenario.add_enchantment_from_oracle(P0, name, text);
        }
        let mut runner = scenario.build();

        assert_eq!(read(&mut runner, goblin), (1, 1, false));
        assert_eq!(
            runner.state().objects[&goblin].has_keyword(&Keyword::Flying),
            gain_is_newer
        );
    }
}

const WORK_COUNT_SOURCES: usize = 12;

/// Pairs compared by one full layer pass.
fn comparisons_in_a_full_pass(runner: &mut GameRunner) -> u64 {
    mark_layers_full(runner.state_mut());
    reset_ability_dependency_comparisons();
    flush_layers(runner.state_mut());
    ability_dependency_comparisons()
}

/// Every ordered pair of `effects`, once.
fn each_pair_once(effects: usize) -> u64 {
    (effects * (effects - 1)) as u64
}

/// CR 613.8c: a removal that can no longer start stays pending, and the effects
/// applied meanwhile must not compare every pair again.
#[test]
fn a_suppressed_removal_costs_no_repeated_pair_comparisons() {
    let mut scenario = scenario();
    for _ in 0..WORK_COUNT_SOURCES {
        chieftain(&mut scenario);
    }
    let goblin = piker(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Opalescence", OPALESCENCE);
    let humility = scenario
        .add_enchantment_from_oracle(P0, "Humility", HUMILITY)
        .id();
    let frog = turn_to_frog(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(frog).target_object(humility).resolve();

    let comparisons = comparisons_in_a_full_pass(&mut runner);

    let bonus = WORK_COUNT_SOURCES as i32;
    assert_eq!(read(&mut runner, goblin), (2 + bonus, 1 + bonus, true));
    // One haste effect per lord, Humility and Turn to Frog.
    let pairs = each_pair_once(WORK_COUNT_SOURCES + 2);
    assert!(
        comparisons > 0 && comparisons <= pairs,
        "{comparisons} > {pairs}"
    );
}

/// The same while a second removal that reaches no lord waits for its
/// timestamp.
#[test]
fn an_unrelated_later_removal_costs_no_repeated_pair_comparisons() {
    let mut scenario = scenario();
    let lords: Vec<ObjectId> = (0..WORK_COUNT_SOURCES)
        .map(|_| chieftain(&mut scenario))
        .collect();
    let goblin = piker(&mut scenario);
    let bystander = scenario.add_creature(P0, "Bystander", 3, 3).id();
    let first = turn_to_frog(&mut scenario);
    let second = turn_to_frog(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(first).target_object(lords[0]).resolve();
    runner.cast(second).target_object(bystander).resolve();

    let comparisons = comparisons_in_a_full_pass(&mut runner);

    let bonus = WORK_COUNT_SOURCES as i32 - 1;
    assert_eq!(read(&mut runner, goblin), (2 + bonus, 1 + bonus, true));
    let pairs = each_pair_once(WORK_COUNT_SOURCES + 2);
    assert!(
        comparisons > 0 && comparisons <= pairs,
        "{comparisons} > {pairs}"
    );
}

/// The same while older effects that wait for nothing apply ahead of the
/// removal.
#[test]
fn older_effects_ahead_of_a_removal_cost_no_repeated_pair_comparisons() {
    let mut scenario = scenario();
    for _ in 0..WORK_COUNT_SOURCES {
        scenario.add_enchantment_from_oracle(P0, "Levitation", LEVITATION);
    }
    chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Humility", HUMILITY);
    let mut runner = scenario.build();

    let comparisons = comparisons_in_a_full_pass(&mut runner);

    // Humility is the newest, so it also removes the granted flying.
    assert_eq!(read(&mut runner, goblin), (1, 1, false));
    assert!(!runner.state().objects[&goblin].has_keyword(&Keyword::Flying));
    let pairs = each_pair_once(WORK_COUNT_SOURCES + 2);
    assert!(
        comparisons > 0 && comparisons <= pairs,
        "{comparisons} > {pairs}"
    );
}

/// CR 613.8c: the pairs compared once still order what is left after earlier
/// effects have gone. Kwende's older double strike waits for the first strike
/// Knighthood grants, across a removal that applies between them.
#[test]
fn a_fixed_dependency_holds_after_earlier_effects_apply() {
    let mut scenario = scenario();
    let lord = chieftain(&mut scenario);
    let goblin = piker(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Primal Rage", "Creatures you control have trample.");
    scenario
        .add_creature(P0, "Kwende, Pride of Femeref", 2, 2)
        .from_oracle_text(
            "Double strike\nCreatures you control with first strike have double strike.",
        );
    let frog = turn_to_frog(&mut scenario);
    let knighthood = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Knighthood",
            false,
            "Creatures you control have first strike.",
        )
        .as_enchantment()
        .id();
    let mut runner = scenario.build();
    runner.cast(frog).target_object(lord).resolve();
    runner.cast(knighthood).resolve();
    mark_layers_full(runner.state_mut());
    reset_ability_dependency_selections();

    assert_eq!(read(&mut runner, goblin), (2, 1, false));

    let object = &runner.state().objects[&goblin];
    assert!(object.has_keyword(&Keyword::Trample));
    assert!(object.has_keyword(&Keyword::FirstStrike));
    assert!(object.has_keyword(&Keyword::DoubleStrike));
    assert!(
        ability_dependency_selections() > 1,
        "the board takes the live selector"
    );
}
