//! `filter::is_every_creature_type`: whether an object has every creature type
//! (CR 205.3m + CR 702.73a), answered from what gave it its types rather than
//! from the creature-type vocabulary, which without a card database holds only
//! the loaded decks' types.
//!
//! Every negative assertion is paired with a positive reach guard in the same
//! test. Oracle text is verbatim (MTGJSON); the later tests load the printed
//! cards from the integration card data.

use engine::database::CardDatabase;
use engine::game::filter::is_every_creature_type;
use engine::game::game_object::CreatureTypeGrant;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::game::{optional_cost_options, OptionalCostOption};
use engine::types::ability::{AbilityCost, ChoiceType, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CostResume, PayCostKind, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const MASKWOOD_NEXUS: &str = "Creatures you control are every creature type. The same is true for creature spells you control and creature cards you own that aren't on the battlefield.\n{3}, {T}: Create a 2/2 blue Shapeshifter creature token with changeling. (It is every creature type.)";
const ARCANE_ADAPTATION: &str = "As this enchantment enters, choose a creature type.\nCreatures you control are the chosen type in addition to their other types. The same is true for creature spells you control and creature cards you own that aren't on the battlefield.";
const CHANGELING_OUTCAST: &str =
    "Changeling (This card is every creature type.)\nThis creature can't block and can't be blocked.";
const AMOEBOID_CHANGELING: &str = "Changeling (This card is every creature type.)\n{T}: Target creature gains all creature types until end of turn.\n{T}: Target creature loses all creature types until end of turn.";
const MURDER: &str = "Destroy target creature.";

/// `GameScenario` leaves the creature-type list empty; seed the decks' types.
fn seed_creature_types(runner: &mut GameRunner, types: &[&str]) {
    runner.state_mut().all_creature_types = types.iter().map(|t| t.to_string()).collect();
}

/// CR 613.1: re-derive every characteristic before a read-back.
fn relayer(runner: &mut GameRunner) {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
}

fn every(runner: &GameRunner, id: ObjectId) -> bool {
    let state = runner.state();
    is_every_creature_type(state, &state.objects[&id])
}

fn has_subtype(runner: &GameRunner, id: ObjectId, subtype: &str) -> bool {
    runner.state().objects[&id]
        .card_types
        .subtypes
        .iter()
        .any(|s| s == subtype)
}

fn grizzly_bears(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id()
}

fn maskwood_nexus(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Maskwood Nexus", MASKWOOD_NEXUS)
        .id()
}

fn amoeboid_changeling(scenario: &mut GameScenario) -> ObjectId {
    let mut builder = scenario.add_creature(P0, "Amoeboid Changeling", 1, 1);
    builder.from_oracle_text_with_keywords(&["Changeling"], AMOEBOID_CHANGELING);
    builder.id()
}

/// The index of `source`'s ability whose text contains `text`.
fn ability_reading(runner: &GameRunner, source: ObjectId, text: &str) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| {
            ability
                .description
                .as_deref()
                .is_some_and(|description| description.contains(text))
        })
        .unwrap_or_else(|| panic!("no ability reading {text:?}"))
}

/// CR 205.3m: Maskwood Nexus makes creatures you control every creature type.
#[test]
fn maskwood_nexus_makes_a_creature_every_creature_type() {
    let mut scenario = GameScenario::new();
    maskwood_nexus(&mut scenario);
    let bears = grizzly_bears(&mut scenario);
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Bear", "Giant"]);
    relayer(&mut runner);

    assert!(has_subtype(&runner, bears, "Giant"), "reach guard");
    assert!(every(&runner, bears));
}

/// CR 702.73a: a changeling is every creature type in every zone.
#[test]
fn a_changeling_is_every_creature_type_on_the_battlefield_and_in_hand() {
    let mut scenario = GameScenario::new();
    let on_battlefield = {
        let mut builder = scenario.add_creature(P0, "Changeling Outcast", 1, 1);
        builder.from_oracle_text_with_keywords(&["Changeling"], CHANGELING_OUTCAST);
        builder.id()
    };
    let in_hand = {
        let mut builder = scenario.add_creature_to_hand(P0, "Changeling Outcast", 1, 1);
        builder.from_oracle_text_with_keywords(&["Changeling"], CHANGELING_OUTCAST);
        builder.id()
    };
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Bear", "Giant"]);
    relayer(&mut runner);

    assert_eq!(runner.state().objects[&in_hand].zone, Zone::Hand);
    assert!(every(&runner, on_battlefield));
    assert!(every(&runner, in_hand));
}

/// CR 205.3m: Arcane Adaptation naming Giant adds one type. In a game whose
/// decks hold only Bears and Giants, the Bear that is now also a Giant has
/// every type in the list, but it is not every creature type.
#[test]
fn a_named_type_that_completes_the_decks_list_is_not_every_creature_type() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = grizzly_bears(&mut scenario);
    let adaptation = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Arcane Adaptation", ARCANE_ADAPTATION)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Bear", "Giant"]);
    runner.cast(adaptation).resolve();
    let WaitingFor::NamedChoice {
        choice_type,
        options,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "Arcane Adaptation asks for a creature type as it enters, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(matches!(choice_type, ChoiceType::CreatureType { .. }));
    assert!(
        options.iter().any(|option| option == "Giant"),
        "{options:?}"
    );
    runner
        .act(GameAction::ChooseOption {
            choice: "Giant".to_string(),
        })
        .expect("name Giant");
    runner.advance_until_stack_empty();
    relayer(&mut runner);

    assert!(has_subtype(&runner, bears, "Bear"), "reach guard");
    assert!(has_subtype(&runner, bears, "Giant"), "reach guard");
    assert!(!every(&runner, bears));
}

/// CR 613.7: Amoeboid Changeling's later "loses all creature types" ends
/// the creature types Maskwood Nexus gave, so the creature has none. With no
/// creature types in the decks' list, only the grant says whether it has every
/// creature type.
#[test]
fn a_later_loss_of_all_creature_types_ends_every_creature_type() {
    for vocabulary in [&[][..], &["Bear", "Giant"][..]] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        maskwood_nexus(&mut scenario);
        let bears = grizzly_bears(&mut scenario);
        let amoeboid = amoeboid_changeling(&mut scenario);
        let mut runner = scenario.build();
        seed_creature_types(&mut runner, vocabulary);
        relayer(&mut runner);
        assert!(
            every(&runner, bears),
            "reach guard: Maskwood Nexus applies with {vocabulary:?}"
        );

        let loses_all = ability_reading(&runner, amoeboid, "loses all creature types");
        runner
            .activate(amoeboid, loses_all)
            .target_object(bears)
            .resolve();
        relayer(&mut runner);

        // Reach guard: the loss resolved. A creature type the list lacks is
        // not recognised as one, so only a seeded list removes "Bear".
        assert!(runner.state().objects[&amoeboid].tapped);
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            has_subtype(&runner, bears, "Bear"),
            vocabulary.is_empty(),
            "{vocabulary:?}"
        );
        assert!(!every(&runner, bears), "{vocabulary:?}");
    }
}

/// CR 514.2: Amoeboid Changeling's "gains all creature types until end of
/// turn" ends in the cleanup step. The decks' list is the Bear's own printed
/// type, so only the grant decides.
#[test]
fn an_until_end_of_turn_grant_of_every_creature_type_ends_at_cleanup() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = grizzly_bears(&mut scenario);
    let amoeboid = amoeboid_changeling(&mut scenario);
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Bear"]);
    relayer(&mut runner);

    let gains_all = ability_reading(&runner, amoeboid, "gains all creature types");
    runner
        .activate(amoeboid, gains_all)
        .target_object(bears)
        .resolve();
    relayer(&mut runner);
    assert!(every(&runner, bears), "reach guard: the grant applies");

    let turn = runner.state().turn_number;
    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("no attack");
    runner.advance_to_upkeep();
    relayer(&mut runner);
    assert!(
        runner.state().turn_number > turn,
        "reach guard: next turn, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert!(!every(&runner, bears));
}

/// CR 400.7: Amoeboid Changeling's "gains all creature types until end of
/// turn" ends when the creature dies; the card in the graveyard is a new
/// object with its printed types. Maskwood Nexus's effect reaches creature
/// cards you own off the battlefield, and ends when the Nexus leaves. The
/// decks' list is the Bear's own printed type, so only the grant decides.
#[test]
fn a_granted_every_creature_type_ends_when_the_creature_or_its_source_leaves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = grizzly_bears(&mut scenario);
    let amoeboid = amoeboid_changeling(&mut scenario);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Bear"]);
    relayer(&mut runner);
    assert!(
        !every(&runner, bears),
        "a printed type that covers the list is not a grant"
    );

    let gains_all = ability_reading(&runner, amoeboid, "gains all creature types");
    runner
        .activate(amoeboid, gains_all)
        .target_object(bears)
        .resolve();
    relayer(&mut runner);
    assert!(every(&runner, bears), "reach guard: the grant applies");

    runner.act(GameAction::PassPriority).expect("pass to P1");
    runner.cast(murder).target_objects(&[bears]).commit();
    runner.advance_until_stack_empty();
    relayer(&mut runner);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert!(!every(&runner, bears));

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nexus = maskwood_nexus(&mut scenario);
    let in_graveyard = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let disenchant = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::White, ManaType::Colorless]));
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Bear"]);
    relayer(&mut runner);
    assert_eq!(runner.state().objects[&in_graveyard].zone, Zone::Graveyard);
    assert!(
        every(&runner, in_graveyard),
        "reach guard: the Nexus applies"
    );

    runner.cast(disenchant).target_object(nexus).resolve();
    assert_eq!(runner.state().objects[&nexus].zone, Zone::Graveyard);
    assert!(!every(&runner, in_graveyard));
}

/// Casts printed Disenchant on `artifact_or_enchantment` and resolves it
/// through priority, leaving the rest of the stack in place.
fn disenchant(runner: &mut GameRunner, disenchant: ObjectId, artifact_or_enchantment: ObjectId) {
    runner
        .cast(disenchant)
        .target_object(artifact_or_enchantment)
        .commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&artifact_or_enchantment].zone,
        Zone::Graveyard,
        "Disenchant destroyed it"
    );
}

fn db() -> &'static CardDatabase {
    shared_card_db().expect("these tests load real cards from the integration card data")
}

fn mana(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|color| ManaUnit::new(*color, ObjectId(0), false, vec![]))
        .collect()
}

fn is_creature(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .card_types
        .core_types
        .contains(&CoreType::Creature)
}

/// Casts `spell` (already paid for by the pool) and names `creature_type` as
/// it enters.
fn cast_and_name(runner: &mut GameRunner, spell: ObjectId, creature_type: &str) {
    runner.cast(spell).resolve();
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::NamedChoice { options, .. } if options.iter().any(|o| o == creature_type)
        ),
        "reach guard: the enchantment asks for a creature type, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: creature_type.to_string(),
        })
        .expect("name the creature type");
    runner.advance_until_stack_empty();
    relayer(runner);
}

/// CR 613.3 + CR 205.1a + CR 613.7: Changeling Outcast's changeling applies
/// first in layer 4; Song of the Dryads then makes it a colorless Forest land,
/// and it loses its creature types with its creature type (and, CR 305.7, the
/// abilities its rules text gives it). A later Life and
/// Limb makes every Forest a Saproling creature again. In a game whose only
/// creature type is Saproling, it has every type in that list but is not every
/// creature type.
#[test]
fn a_type_loss_ends_a_changelings_every_creature_type() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let outcast = scenario.add_real_card(P0, "Changeling Outcast", Zone::Battlefield, db());
    let song = scenario.add_real_card(P0, "Song of the Dryads", Zone::Hand, db());
    let life_and_limb = scenario.add_real_card(P0, "Life and Limb", Zone::Hand, db());
    let mut pool = mana(&[ManaType::Green; 2]);
    pool.extend(mana(&[ManaType::Colorless; 5]));
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Saproling", "Shapeshifter"]);
    relayer(&mut runner);
    assert!(every(&runner, outcast), "reach guard: changeling applies");

    runner.cast(song).target_object(outcast).resolve();
    runner.advance_until_stack_empty();
    relayer(&mut runner);
    assert_eq!(
        runner.state().objects[&song].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(outcast)),
        "reach guard: Song of the Dryads enchants the Outcast"
    );
    assert!(
        !is_creature(&runner, outcast),
        "reach guard: a land, not a creature"
    );
    runner.cast(life_and_limb).resolve();
    runner.advance_until_stack_empty();
    seed_creature_types(&mut runner, &["Saproling"]);
    relayer(&mut runner);

    let object = &runner.state().objects[&outcast];
    assert!(
        object.card_types.core_types.contains(&CoreType::Land) && is_creature(&runner, outcast),
        "reach guard: Life and Limb makes the Forest a creature, got {:?}",
        object.card_types
    );
    assert!(has_subtype(&runner, outcast, "Saproling"), "reach guard");
    assert!(!every(&runner, outcast));
}

/// CR 613.8b + CR 205.3d + CR 611.2c: in Volatile Claws and Life and Limb's
/// dependency loop, Claws ("creatures you control ... gain all creature
/// types") applies first, while the Forest it fixed at resolution is not yet a
/// creature, so it grants the Forest no creature type. Life and Limb then
/// makes it a Saproling. In a game whose only creature type is Saproling, the
/// Forest has every type in that list but is not every creature type.
#[test]
fn a_grant_that_finds_no_creature_type_to_give_is_not_every_creature_type() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let life_and_limb = scenario.add_real_card(P0, "Life and Limb", Zone::Battlefield, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let flickerwisp = scenario.add_real_card(P0, "Flickerwisp", Zone::Hand, db());
    let claws = scenario.add_real_card(P0, "Volatile Claws", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::White,
            ManaType::White,
            ManaType::Colorless,
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
        ]),
    );
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Saproling"]);
    relayer(&mut runner);
    assert!(has_subtype(&runner, forest, "Saproling"), "reach guard");

    // Flickerwisp's trigger exiles Life and Limb; Claws resolves in response,
    // while the Forest is still a Saproling creature.
    runner
        .cast(flickerwisp)
        .target_object(life_and_limb)
        .commit();
    for _ in 0..64 {
        if runner.state().stack.iter().any(|entry| {
            matches!(&entry.kind, StackEntryKind::TriggeredAbility { ability, .. }
                if ability.targets == vec![TargetRef::Object(life_and_limb)])
        }) {
            break;
        }
        let waiting_for = runner.state().waiting_for.clone();
        if matches!(waiting_for, WaitingFor::TriggerTargetSelection { .. }) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(life_and_limb)),
                })
                .expect("Flickerwisp targets Life and Limb");
        } else if matches!(waiting_for, WaitingFor::Priority { .. }) {
            runner.act(GameAction::PassPriority).expect("pass");
        } else {
            panic!("unexpected prompt resolving Flickerwisp: {waiting_for:?}");
        }
    }
    let mut claws_cast = runner.cast(claws).commit();
    while claws_cast
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == claws)
    {
        claws_cast
            .act(GameAction::PassPriority)
            .expect("resolve only Volatile Claws");
    }
    drop(claws_cast);
    assert_eq!(
        runner.state().objects[&life_and_limb].zone,
        Zone::Battlefield,
        "reach guard: Claws resolved before Life and Limb left"
    );
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&life_and_limb].zone, Zone::Exile);

    // Life and Limb returns at the end step with a newer timestamp.
    runner.advance_to_phase(Phase::End);
    runner.advance_until_stack_empty();
    relayer(&mut runner);
    assert_eq!(
        runner.state().objects[&life_and_limb].zone,
        Zone::Battlefield,
        "reach guard: Life and Limb returned"
    );
    let forest_object = &runner.state().objects[&forest];
    assert_eq!(
        (
            forest_object.power(Reader::Outside),
            forest_object.toughness(Reader::Outside)
        ),
        (Some(3), Some(1)),
        "reach guard: Claws still applies to the Forest (+2/+0)"
    );
    assert!(has_subtype(&runner, forest, "Saproling"), "reach guard");
    assert!(!every(&runner, forest));
}

/// CR 613.3 + CR 613.7: Amoeboid Changeling's "loses all creature types" on
/// Changeling Outcast applies after the Outcast's changeling, so the Outcast
/// has no creature types while it keeps the changeling ability.
#[test]
fn losing_all_creature_types_after_changeling_leaves_none() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let outcast = scenario.add_real_card(P0, "Changeling Outcast", Zone::Battlefield, db());
    let amoeboid = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Bear", "Shapeshifter"]);
    relayer(&mut runner);
    assert!(every(&runner, outcast), "reach guard: changeling applies");

    let loses_all = ability_reading(&runner, amoeboid, "loses all creature types");
    runner
        .activate(amoeboid, loses_all)
        .target_object(outcast)
        .resolve();
    relayer(&mut runner);

    assert!(runner.state().objects[&amoeboid].tapped, "reach guard");
    assert!(
        runner.state().objects[&outcast].has_keyword(&Keyword::Changeling),
        "reach guard"
    );
    assert!(!has_subtype(&runner, outcast, "Shapeshifter"));
    assert!(!every(&runner, outcast));
}

/// CR 406.3a: Changeling Outcast exiled face down (Necropotence) has no
/// characteristics, so it is no creature type at all; exiled face up (Swords
/// to Plowshares), its changeling still makes it every creature type.
#[test]
fn a_changeling_exiled_face_down_is_no_creature_type() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let necropotence = scenario.add_real_card(P0, "Necropotence", Zone::Battlefield, db());
    let face_down = scenario.add_real_card(P0, "Changeling Outcast", Zone::Library, db());
    let face_up = scenario.add_real_card(P1, "Changeling Outcast", Zone::Battlefield, db());
    let swords = scenario.add_real_card(P0, "Swords to Plowshares", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::White]));
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Bear", "Shapeshifter"]);
    relayer(&mut runner);

    let exile_top = ability_reading(&runner, necropotence, "face down");
    runner.activate(necropotence, exile_top).resolve();
    runner.cast(swords).target_object(face_up).resolve();
    runner.advance_until_stack_empty();
    relayer(&mut runner);

    for (id, face_down_expected) in [(face_down, true), (face_up, false)] {
        let object = &runner.state().objects[&id];
        assert_eq!(object.zone, Zone::Exile, "reach guard");
        assert_eq!(object.face_down, face_down_expected, "reach guard");
        assert!(object.has_keyword(&Keyword::Changeling), "reach guard");
    }
    assert!(!every(&runner, face_down));
    assert!(every(&runner, face_up));
}

/// CR 613.3 + CR 613.7: Conspiracy naming Bear makes Changeling Outcast a Bear
/// in hand and as a spell. Its changeling applied first, so it is a Bear and
/// nothing else; when Conspiracy leaves, the Outcast is every creature type
/// again.
#[test]
fn conspiracy_settles_a_changelings_types_off_the_battlefield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let conspiracy = scenario.add_real_card(P0, "Conspiracy", Zone::Hand, db());
    let in_hand = scenario.add_real_card(P0, "Changeling Outcast", Zone::Hand, db());
    let as_spell = scenario.add_real_card(P0, "Changeling Outcast", Zone::Hand, db());
    let disenchant_card = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Black,
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::White,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Bear", "Shapeshifter"]);
    relayer(&mut runner);
    assert!(every(&runner, in_hand), "reach guard: changeling in hand");

    cast_and_name(&mut runner, conspiracy, "Bear");
    runner.cast(as_spell).commit();
    relayer(&mut runner);
    assert_eq!(
        runner.state().objects[&as_spell].zone,
        Zone::Stack,
        "reach guard"
    );
    assert_eq!(
        runner.state().objects[&in_hand].zone,
        Zone::Hand,
        "reach guard"
    );
    for id in [in_hand, as_spell] {
        assert!(
            has_subtype(&runner, id, "Bear"),
            "reach guard: Conspiracy applies"
        );
        assert!(!has_subtype(&runner, id, "Shapeshifter"));
        assert!(!every(&runner, id));
    }

    disenchant(&mut runner, disenchant_card, conspiracy);
    assert_eq!(
        runner.state().objects[&as_spell].zone,
        Zone::Stack,
        "reach guard: the Outcast is still a spell"
    );
    assert!(every(&runner, in_hand));
    assert!(every(&runner, as_spell));
}

/// CR 701.4a + CR 613.7: Caustic Exhale's "behold a Dragon" can reveal a
/// changeling from hand. Under Conspiracy naming Bear, Changeling Outcast in
/// hand is a Bear only and can't be beheld as a Dragon; once Conspiracy has
/// left, it can.
#[test]
fn conspiracy_stops_a_changeling_in_hand_from_being_beheld_as_a_dragon() {
    for conspiracy_present in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let conspiracy = scenario.add_real_card(P0, "Conspiracy", Zone::Hand, db());
        let outcast = scenario.add_real_card(P0, "Changeling Outcast", Zone::Hand, db());
        let exhale = scenario.add_real_card(P0, "Caustic Exhale", Zone::Hand, db());
        let disenchant_card = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db());
        let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
        let mut pool = mana(&[ManaType::Black; 3]);
        pool.extend(mana(&[ManaType::Colorless; 5]));
        pool.extend(mana(&[ManaType::White]));
        scenario.with_mana_pool(P0, pool);
        let mut runner = scenario.build();
        seed_creature_types(&mut runner, &["Bear", "Dragon", "Shapeshifter"]);
        relayer(&mut runner);
        cast_and_name(&mut runner, conspiracy, "Bear");
        if !conspiracy_present {
            disenchant(&mut runner, disenchant_card, conspiracy);
        }

        let card_id = runner.state().objects[&exhale].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: exhale,
                card_id,
                targets: vec![],
                payment_mode: Default::default(),
            })
            .expect("casting Caustic Exhale is accepted");
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(bears)),
                })
                .expect("Caustic Exhale targets Grizzly Bears");
        }
        // The prompt offers only the costs the caster can pay; with one left,
        // the engine pays it without asking.
        let behold =
            if let WaitingFor::OptionalCostChoice { cost, .. } = &runner.state().waiting_for {
                optional_cost_options(cost).iter().position(|option| {
                    matches!(option, OptionalCostOption::Pay(AbilityCost::Behold { .. }))
                })
            } else {
                None
            };
        assert_eq!(
            behold.is_some(),
            !conspiracy_present,
            "Conspiracy present: {conspiracy_present}, {:?}",
            runner.state().waiting_for
        );
        match behold {
            Some(index) => {
                runner
                    .act(GameAction::DecideOptionalCost { index })
                    .expect("electing to behold a Dragon");
                assert!(
                    matches!(
                        &runner.state().waiting_for,
                        WaitingFor::PayCost {
                            player: P0,
                            kind: PayCostKind::Behold { .. },
                            choices,
                            resume: CostResume::Spell { .. } | CostResume::SpellCost { .. },
                            ..
                        } if choices == &[outcast]
                    ),
                    "reach guard: the Outcast in hand is the only Dragon to behold, {:?}",
                    runner.state().waiting_for
                );
                let revealed = runner
                    .act(GameAction::SelectCards {
                        cards: vec![outcast],
                    })
                    .expect("the Outcast is beheld as a Dragon");
                // CR 701.4a: a Dragon card beheld from hand is revealed.
                assert!(
                    revealed.events.iter().any(|event| matches!(
                        event,
                        GameEvent::CardsRevealed { card_ids, .. } if card_ids == &[outcast]
                    )),
                    "{:?}",
                    revealed.events
                );
                assert_eq!(runner.state().objects[&outcast].zone, Zone::Hand);
                let paid = runner
                    .state()
                    .stack
                    .iter()
                    .filter(|entry| entry.source_id == exhale)
                    .find_map(|entry| entry.ability()?.cost_paid_object.as_ref())
                    .expect("Caustic Exhale is on the stack, its behold paid");
                assert_eq!(paid.object_id, outcast);
            }
            None => assert!(
                runner
                    .state()
                    .stack
                    .iter()
                    .any(|entry| entry.source_id == exhale),
                "reach guard: Caustic Exhale is cast paying {{1}}, {:?}",
                runner.state().waiting_for
            ),
        }
    }
}

/// CR 400.2: a card in hand is hidden from an opponent, and so is how its
/// creature types settled: Maskwood Nexus makes Grizzly Bears in its owner's
/// hand every creature type, which the opponent's view doesn't show.
#[test]
fn a_hidden_card_does_not_show_its_creature_types_settlement() {
    let mut scenario = GameScenario::new();
    scenario.add_real_card(P0, "Maskwood Nexus", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    let mut runner = scenario.build();
    seed_creature_types(&mut runner, &["Bear", "Giant"]);
    relayer(&mut runner);
    let state = runner.state();
    assert_eq!(
        state.objects[&bears].creature_type_grant,
        CreatureTypeGrant::Every,
        "reach guard: the Nexus reaches the card in hand"
    );
    assert!(every(&runner, bears), "reach guard");

    let opponent_view = filter_state_for_viewer(state, P1);
    assert!(
        opponent_view.objects[&bears].face_down,
        "reach guard: hidden"
    );
    assert_eq!(
        opponent_view.objects[&bears].creature_type_grant,
        CreatureTypeGrant::Unchanged
    );
    let owner_view = filter_state_for_viewer(state, P0);
    assert_eq!(
        owner_view.objects[&bears].creature_type_grant,
        CreatureTypeGrant::Every
    );
}
