//! Regression for Machine God's Effigy.
//!
//! Its copy replacement says `except it's an artifact`, which replaces the
//! copied creature's card types; it is not the additive `in addition to its
//! other types` form used by Copy Artifact and similar cards.

use engine::game::effects::become_copy;
use engine::game::game_object::GameObject;
use engine::game::layers::evaluate_layers;
use engine::game::mana_abilities::is_mana_ability;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::intrinsic_copiable_values;
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, ContinuousModification, CopyRecipient, Duration,
    Effect, QuantityExpr, ResolvedAbility, StaticDefinition, TargetFilter, TargetRef, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const MACHINE_GODS_EFFIGY: &str = "You may have this artifact enter as a copy of any creature on the battlefield, except it's an artifact and it has \"{T}: Add {U}.\" (It's not a creature.)\n{T}: Add {U}.";
const COPY_ARTIFACT: &str = "You may have this enchantment enter as a copy of any artifact on the battlefield, except it's an enchantment in addition to its other types.";
const LAZOTEP_CONVERT: &str = "You may have this creature enter as a copy of any creature card in a graveyard, except it's a 4/4 black Zombie in addition to its other colors and types.";
const COLOR_REPLACEMENT_EXCEPTION: &str = "You may have this creature enter as a copy of any creature on the battlefield, except it's a 4/4 white Zombie.";
const DEVOID: &str = "Devoid (This card has no color.)";
const DEVOID_AND_CHANGELING: &str =
    "Devoid (This card has no color.)\nChangeling (This card is every creature type.)";
const CROAKING_COUNTERPART: &str =
    "Create a token that's a copy of target non-Frog creature, except it's a 1/1 green Frog.\nFlashback {3}{G}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const THE_SCARAB_GOD: &str = "At the beginning of your upkeep, each opponent loses X life and you scry X, where X is the number of Zombies you control.\n{2}{U}{B}: Exile target creature card from a graveyard. Create a token that's a copy of it, except it's a 4/4 black Zombie.\nWhen The Scarab God dies, return it to its owner's hand at the beginning of the next end step.";
const SAW_IN_HALF: &str = "Destroy target creature. If that creature dies this way, its controller creates two tokens that are copies of that creature, except their power is half that creature's power and their toughness is half that creature's toughness. Round up each time.";
const TARMOGOYF: &str = "Tarmogoyf's power is equal to the number of card types among cards in all graveyards and its toughness is equal to that number plus 1.";
const GLORIOUS_ANTHEM: &str = "Creatures you control get +1/+1.";

fn copy_exception_modifications(
    oracle: &str,
    name: &str,
    card_types: &[String],
) -> Vec<ContinuousModification> {
    let parsed = parse_oracle_text(oracle, name, &[], card_types, &[]);
    let replacement = parsed
        .replacements
        .first()
        .expect("copy-as-enters replacement must parse");
    let execute = replacement
        .execute
        .as_ref()
        .expect("copy-as-enters replacement must carry an execute ability");
    let Effect::BecomeCopy {
        additional_modifications,
        ..
    } = execute.effect.as_ref()
    else {
        panic!("replacement must execute BecomeCopy: {execute:?}");
    };
    additional_modifications.clone()
}

fn resolve_self_copy(
    state: &mut engine::types::game_state::GameState,
    recipient: ObjectId,
    donor: ObjectId,
    additional_modifications: Vec<ContinuousModification>,
) {
    let ability = ResolvedAbility::new(
        Effect::BecomeCopy {
            recipient: CopyRecipient::Source,
            target: TargetFilter::Any,
            duration: Some(Duration::Permanent),
            mana_value_limit: None,
            additional_modifications,
        },
        vec![TargetRef::Object(donor)],
        recipient,
        P0,
    );
    become_copy::resolve(state, &ability, &mut Vec::new()).expect("copy resolver succeeds");
    state.layers_dirty.mark_full();
    evaluate_layers(state);
}

/// The exact Oracle parser output used by card-data generation must distinguish
/// type replacement from the additive Copy Artifact family.
#[test]
fn copy_exception_type_modes_remain_distinct() {
    let effigy_modifications = copy_exception_modifications(
        MACHINE_GODS_EFFIGY,
        "Machine God's Effigy",
        &["Artifact".to_string()],
    );
    assert!(
        effigy_modifications.contains(&ContinuousModification::SetCardTypes {
            core_types: vec![CoreType::Artifact],
        })
    );
    assert!(
        effigy_modifications.iter().any(|modification| matches!(
            modification,
            ContinuousModification::GrantAbility { definition }
                if matches!(definition.effect.as_ref(), Effect::Mana { .. })
        )),
        "Effigy must retain its quoted blue mana ability: {effigy_modifications:?}"
    );
    assert!(
        !effigy_modifications.iter().any(|modification| matches!(
            modification,
            ContinuousModification::GrantAbility { definition }
                if matches!(definition.effect.as_ref(), Effect::Unimplemented { .. })
        )),
        "Effigy must have no unimplemented copied exception: {effigy_modifications:?}"
    );

    let copy_artifact_modifications =
        copy_exception_modifications(COPY_ARTIFACT, "Copy Artifact", &["Enchantment".to_string()]);
    assert!(
        copy_artifact_modifications.contains(&ContinuousModification::AddType {
            core_type: CoreType::Enchantment,
        })
    );
    assert!(
        !copy_artifact_modifications
            .iter()
            .any(|modification| matches!(
                modification,
                ContinuousModification::SetCardTypes { .. }
            )),
        "Copy Artifact remains additive: {copy_artifact_modifications:?}"
    );
}

/// CR 614.12a + CR 707.9b + CR 205.1a: selecting the second of two creature
/// donors as Machine God's Effigy enters copies that donor, but the exception
/// replaces Creature with Artifact and grants the blue mana ability.
#[test]
fn effigy_copies_selected_donor_as_a_noncreature_artifact_with_blue_mana() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let _first = scenario.add_creature(P0, "First Donor", 2, 2).id();
    let second = scenario.add_creature(P0, "Second Donor", 5, 4).id();
    let effigy = scenario
        .add_artifact_to_hand_from_oracle(P0, "Machine God's Effigy", MACHINE_GODS_EFFIGY)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|index| ManaUnit::new(ManaType::Colorless, ObjectId(9_000 + index), false, vec![]))
            .collect(),
    );

    let mut runner = scenario.build();
    runner
        .cast(effigy)
        .replacement_choice(0)
        .copy_target(second)
        .resolve();

    let copied = &runner.state().objects[&effigy];
    assert_eq!(
        copied.name, "Second Donor",
        "the selected donor must be copied"
    );
    assert_eq!(copied.power(Reader::Outside), Some(5));
    assert_eq!(copied.toughness(Reader::Outside), Some(4));
    assert!(copied.card_types.core_types.contains(&CoreType::Artifact));
    assert!(
        !copied.card_types.core_types.contains(&CoreType::Creature),
        "the exact Effigy exception replaces creature with artifact"
    );
    let mana_ability = copied
        .abilities
        .iter()
        .position(is_mana_ability)
        .expect("the quoted blue mana ability must be present after copying");

    runner.activate(effigy, mana_ability).resolve();
    let state = runner.state();
    assert!(
        state.objects[&effigy].tapped,
        "the mana ability pays its tap cost"
    );
    assert_eq!(
        state.players[P0.0 as usize]
            .mana_pool
            .count_color(ManaType::Blue),
        1
    );
}

fn has_changeling_cda(object: &GameObject) -> bool {
    object.static_definitions.iter_all().any(|definition| {
        definition.characteristic_defining
            && definition
                .modifications
                .contains(&ContinuousModification::AddAllCreatureTypes)
    })
}

// CR 707.9d + CR 702.73a: Effigy's card-type exception keeps Changeling.
// CR 205.3d: The subtype set needs an eligible card type, which March supplies.
#[test]
fn effigy_copy_keeps_changeling_for_later_animation() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let effigy = scenario.add_real_card(P0, "Machine God's Effigy", Zone::Hand, db);
    let animated_by = scenario.add_real_card(P0, "March of the Machines", Zone::Hand, db);
    let donor = scenario.add_real_card(P0, "Universal Automaton", Zone::Battlefield, db);
    let decoy = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        std::iter::repeat_n(ManaType::Colorless, 7)
            .chain([ManaType::Blue])
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    for subtype in ["Bear", "Dragon"] {
        assert!(runner
            .state()
            .all_creature_types
            .iter()
            .any(|name| name == subtype));
    }
    assert!(has_changeling_cda(&runner.state().objects[&donor]));
    let description = runner.state().objects[&effigy]
        .replacement_definitions
        .get(0)
        .and_then(|definition| definition.description.clone())
        .expect("Effigy's printed entry replacement");
    let outcome = runner.cast(effigy).resolve();
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidates,
        kind: ReplacementChoiceKind::OptionalBranch,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "expected Effigy's entry replacement, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].source_id, effigy);
    assert_eq!(candidates[0].description, description);
    assert_eq!(candidates[1].description, "Decline");
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accept Effigy's copy");
    let WaitingFor::CopyTargetChoice {
        player: P0,
        source_id,
        valid_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Effigy's creature choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*source_id, effigy);
    assert_eq!(valid_targets.len(), 2);
    assert!(valid_targets.contains(&donor));
    assert!(valid_targets.contains(&decoy));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(donor)),
        })
        .expect("choose the offered Universal Automaton");
    assert_p0_resolution_finished(&runner);
    let copy = &runner.state().objects[&effigy];
    assert_eq!(copy.zone, Zone::Battlefield);
    assert_eq!(copy.name, "Universal Automaton");
    assert_eq!(copy.card_types.core_types, [CoreType::Artifact]);
    assert!(copy.card_types.subtypes.is_empty());
    assert!(copy.has_keyword(&Keyword::Changeling));
    let before_cda = has_changeling_cda(copy);

    runner.cast(animated_by).resolve();
    assert_p0_resolution_finished(&runner);
    assert_eq!(runner.state().objects[&animated_by].zone, Zone::Battlefield);
    let copy = &runner.state().objects[&effigy];
    assert_eq!(copy.zone, Zone::Battlefield);
    assert_eq!(copy.name, "Universal Automaton");
    assert_eq!(copy.card_types.core_types.len(), 2);
    assert!(copy.card_types.core_types.contains(&CoreType::Artifact));
    assert!(copy.card_types.core_types.contains(&CoreType::Creature));
    assert_eq!(
        (copy.power(Reader::Outside), copy.toughness(Reader::Outside)),
        (Some(1), Some(1))
    );
    assert!(copy.has_keyword(&Keyword::Changeling));
    for subtype in ["Bear", "Dragon"] {
        assert!(copy.card_types.subtypes.iter().any(|name| name == subtype));
    }
    assert!(
        before_cda,
        "the artifact-only copy must retain the Changeling CDA"
    );
    assert!(has_changeling_cda(copy));
}

fn assert_p0_resolution_finished(runner: &GameRunner) {
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().stack.is_empty());
}

fn animate_drowned_jungle(runner: &mut GameRunner, land: ObjectId, nissa: ObjectId) {
    // CR 305.1 + CR 712.12: Drowned Jungle is the sole land face.
    assert_eq!(runner.state().objects[&land].name, "Drowner of Truth");
    assert_eq!(runner.state().objects[&land].zone, Zone::Hand);
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("play the modal card's only land face");
    assert_p0_resolution_finished(runner);
    let land_before = &runner.state().objects[&land];
    assert_eq!(land_before.zone, Zone::Battlefield);
    assert_eq!(land_before.name, "Drowned Jungle");
    assert!(land_before.modal_back_face);
    assert_eq!(land_before.card_types.core_types, [CoreType::Land]);
    assert!(land_before.tapped);

    let index = runner.state().objects[&nissa]
        .abilities
        .iter()
        .position(|ability| ability.cost == Some(AbilityCost::Loyalty { amount: 1 }))
        .expect("Nissa's +1 loyalty ability");
    runner.activate(nissa, index).target_object(land).resolve();
    assert_p0_resolution_finished(runner);
    let animated = &runner.state().objects[&land];
    assert_eq!(animated.name, "Drowned Jungle");
    assert!(!animated.tapped);
    assert!(animated.modal_back_face);
    assert_eq!(animated.card_types.core_types.len(), 2);
    assert!(animated.card_types.core_types.contains(&CoreType::Land));
    assert!(animated.card_types.core_types.contains(&CoreType::Creature));
    assert_eq!(animated.card_types.subtypes, ["Elemental"]);
    assert_eq!(
        animated
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&3)
    );
    assert!(animated.has_keyword(&Keyword::Vigilance));
    assert!(animated.has_keyword(&Keyword::Haste));
    assert_eq!(
        (
            animated.power(Reader::Outside),
            animated.toughness(Reader::Outside)
        ),
        (Some(3), Some(3))
    );
}

fn created_copy(outcome: &Outcome, source: ObjectId) -> ObjectId {
    let created: Vec<_> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::TokenCreated {
                object_id,
                source_id,
                ..
            } if *source_id == source => Some(*object_id),
            _ => None,
        })
        .collect();
    let [id] = created.as_slice() else {
        panic!("expected one copy created by {source:?}, got {created:?}");
    };
    let token = &outcome.state().objects[id];
    assert_eq!(token.zone, Zone::Battlefield);
    assert!(token.is_token);
    assert_eq!(token.controller, P0);
    *id
}

fn is_devoid_cda(definition: &StaticDefinition) -> bool {
    definition.characteristic_defining
        && matches!(
            definition.modifications.as_slice(),
            [ContinuousModification::SetColor { colors }] if colors.is_empty()
        )
}

// CR 707.8a + CR 707.9d: The copy exception applies to the face in play and
// the stored front face, so the latter loses its conflicting Devoid ability.
#[test]
fn croaking_counterpart_drops_devoid_from_hidden_mdfc_face() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let land = scenario.add_real_card(P0, "Drowner of Truth", Zone::Hand, db);
    let nissa = scenario.add_real_card(P0, "Nissa, Who Shakes the World", Zone::Battlefield, db);
    let croaking = scenario.add_real_card(P0, "Croaking Counterpart", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        [ManaType::Colorless, ManaType::Green, ManaType::Blue]
            .into_iter()
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    for subtype in ["Eldrazi", "Frog"] {
        assert!(runner
            .state()
            .all_creature_types
            .iter()
            .any(|name| name == subtype));
    }
    animate_drowned_jungle(&mut runner, land, nissa);

    let original = runner.state().objects[&land]
        .back_face
        .as_ref()
        .expect("the animated land retains its other face");
    assert_eq!(original.name, "Drowner of Truth");
    assert_eq!(original.card_types.core_types, [CoreType::Creature]);
    assert_eq!(original.card_types.subtypes, ["Eldrazi"]);
    assert!(original.keywords.contains(&Keyword::Devoid));
    assert!(original.static_definitions.iter_all().any(is_devoid_cda));

    let outcome = runner.cast(croaking).target_object(land).resolve();
    assert_p0_resolution_finished(&runner);
    let id = created_copy(&outcome, croaking);
    let token = &runner.state().objects[&id];

    // CR 707.2 + CR 205.3d: The live face copies the land without Nissa's
    // animation or counters. Only the creature face can have Frog.
    assert_eq!(token.name, "Drowned Jungle");
    assert!(token.modal_back_face);
    assert!(!token.transformed);
    assert_eq!(token.card_types.core_types, [CoreType::Land]);
    assert!(token.card_types.subtypes.is_empty());
    assert!(token.counters(Reader::Outside).is_empty());
    assert!(!token.has_keyword(&Keyword::Vigilance));
    assert!(!token.has_keyword(&Keyword::Haste));
    let hidden = token
        .back_face
        .as_ref()
        .expect("the token copies both faces");
    assert_eq!(hidden.name, "Drowner of Truth");
    assert_eq!(hidden.card_types.core_types, [CoreType::Creature]);
    assert_eq!(hidden.card_types.subtypes, ["Frog"]);
    assert_eq!((hidden.power, hidden.toughness), (Some(1), Some(1)));
    assert_eq!(hidden.color, [ManaColor::Green]);
    assert!(
        !hidden.keywords.contains(&Keyword::Devoid),
        "the stored creature face must not retain Devoid",
    );
    assert!(!hidden.static_definitions.iter_all().any(is_devoid_cda));
}

fn activate_balloon_copy(runner: &mut GameRunner, jolly: ObjectId, donor: ObjectId) -> ObjectId {
    let index = runner.state().objects[&jolly]
        .abilities
        .iter()
        .position(|ability| matches!(ability.effect.as_ref(), Effect::CopyTokenOf { .. }))
        .expect("The Jolly Balloon Man's printed copy activation");
    let outcome = runner.activate(jolly, index).target_object(donor).resolve();
    assert_p0_resolution_finished(runner);
    assert!(runner.state().objects[&jolly].tapped);
    assert_eq!(
        runner.state().players[P0.0 as usize]
            .mana_pool
            .count_color(ManaType::Colorless),
        0,
        "pay the last generic mana for the Balloon activation",
    );
    created_copy(&outcome, jolly)
}

fn assert_copy_colors(token: &GameObject, expected: &[ManaColor]) {
    let mut live = token.color.clone();
    let mut copiable = intrinsic_copiable_values(token).color;
    let mut expected = expected.to_vec();
    live.sort_unstable();
    copiable.sort_unstable();
    expected.sort_unstable();
    assert_eq!(
        (&live, &copiable),
        (&expected, &expected),
        "live and copiable token colors"
    );
}

fn assert_creature_subtypes(token: &GameObject, expected: &[&str]) {
    assert!(token.card_types.core_types.contains(&CoreType::Creature));
    let mut subtypes: Vec<_> = token
        .card_types
        .subtypes
        .iter()
        .map(String::as_str)
        .collect();
    subtypes.sort_unstable();
    assert_eq!(subtypes, expected);
}

// CR 707.2 + CR 707.9b/d + CR 202.2c: The additive exception keeps a
// previous copy's copiable color. A printed Devoid donor instead contributes
// its mana-cost colors once the overriding exception drops the CDA.
#[test]
fn additive_copy_colors_respect_prior_copiable_color() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    for use_prior_copy in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let jolly = scenario.add_real_card(P0, "The Jolly Balloon Man", Zone::Battlefield, db);
        let printed = scenario.add_real_card(P0, "Snapping Voidcraw", Zone::Battlefield, db);
        let mut mana = vec![ManaType::Colorless];
        let croaking = use_prior_copy.then(|| {
            mana.extend([ManaType::Colorless, ManaType::Green, ManaType::Blue]);
            scenario.add_real_card(P0, "Croaking Counterpart", Zone::Hand, db)
        });
        scenario.with_mana_pool(
            P0,
            mana.into_iter()
                .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
                .collect(),
        );
        let mut runner = scenario.build();
        runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
        let original = &runner.state().objects[&printed];
        assert!(original.has_keyword(&Keyword::Devoid));
        assert!(original.static_definitions.iter_all().any(is_devoid_cda));
        assert!(original.color.is_empty());
        let cost = ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Green, ManaCostShard::Blue],
        };
        assert_eq!(original.mana_cost, cost);

        let donor = if let Some(spell) = croaking {
            let outcome = runner.cast(spell).target_object(printed).resolve();
            assert_p0_resolution_finished(&runner);
            let id = created_copy(&outcome, spell);
            let prior = &runner.state().objects[&id];
            assert_eq!(prior.name, "Snapping Voidcraw");
            assert_eq!(prior.mana_cost, cost);
            assert_creature_subtypes(prior, &["Frog"]);
            assert!(!prior.has_keyword(&Keyword::Devoid));
            assert_copy_colors(prior, &[ManaColor::Green]);
            id
        } else {
            printed
        };

        let id = activate_balloon_copy(&mut runner, jolly, donor);
        assert_ne!(id, donor);
        let copy = &runner.state().objects[&id];
        assert_eq!(copy.name, "Snapping Voidcraw");
        assert_eq!(
            (copy.power(Reader::Outside), copy.toughness(Reader::Outside)),
            (Some(1), Some(1))
        );
        assert_eq!(copy.mana_cost, cost);
        assert!(copy.has_keyword(&Keyword::Flying));
        assert!(copy.has_keyword(&Keyword::Haste));
        assert!(!copy.has_keyword(&Keyword::Devoid));
        assert!(!copy.static_definitions.iter_all().any(is_devoid_cda));
        if use_prior_copy {
            assert_creature_subtypes(copy, &["Balloon", "Frog"]);
            assert_copy_colors(copy, &[ManaColor::Red, ManaColor::Green]);
        } else {
            assert_creature_subtypes(copy, &["Balloon", "Eldrazi", "Turtle"]);
            assert_copy_colors(copy, &[ManaColor::Red, ManaColor::Green, ManaColor::Blue]);
        }
    }
}

// CR 707.8a + CR 707.9b/d + CR 202.2d: The visible land face gains red.
// The stored face loses its Devoid CDA and adds red to its hybrid colors.
#[test]
fn jolly_balloon_man_adds_red_to_hidden_mdfc_mana_cost_colors() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let land = scenario.add_real_card(P0, "Drowner of Truth", Zone::Hand, db);
    let nissa = scenario.add_real_card(P0, "Nissa, Who Shakes the World", Zone::Battlefield, db);
    let jolly = scenario.add_real_card(P0, "The Jolly Balloon Man", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    animate_drowned_jungle(&mut runner, land, nissa);

    let original = runner.state().objects[&land]
        .back_face
        .as_ref()
        .expect("the animated land retains its other face");
    let cost = ManaCost::Cost {
        generic: 5,
        shards: vec![ManaCostShard::GreenBlue, ManaCostShard::GreenBlue],
    };
    assert_eq!(original.name, "Drowner of Truth");
    assert_eq!(original.mana_cost, cost);
    assert!(original.color.is_empty());
    assert!(original.keywords.contains(&Keyword::Devoid));
    assert!(original.static_definitions.iter_all().any(is_devoid_cda));
    let id = activate_balloon_copy(&mut runner, jolly, land);
    let token = &runner.state().objects[&id];

    assert_eq!(token.name, "Drowned Jungle");
    assert!(token.modal_back_face);
    assert!(!token.transformed);
    assert_eq!(token.card_types.core_types.len(), 2);
    assert!(token.card_types.core_types.contains(&CoreType::Land));
    assert_creature_subtypes(token, &["Balloon"]);
    assert_eq!(
        (
            token.power(Reader::Outside),
            token.toughness(Reader::Outside)
        ),
        (Some(1), Some(1))
    );
    assert!(token.counters(Reader::Outside).is_empty());
    assert_copy_colors(token, &[ManaColor::Red]);

    let hidden = token
        .back_face
        .as_ref()
        .expect("the token copies both faces");
    assert_eq!(hidden.name, "Drowner of Truth");
    assert_eq!(hidden.mana_cost, cost);
    assert!(!hidden.keywords.contains(&Keyword::Devoid));
    assert!(!hidden.static_definitions.iter_all().any(is_devoid_cda));
    let mut colors = hidden.color.clone();
    let mut expected = [ManaColor::Red, ManaColor::Green, ManaColor::Blue];
    colors.sort_unstable();
    expected.sort_unstable();
    assert_eq!(
        colors, expected,
        "the stored creature face includes the hybrid mana-cost colors"
    );
}

/// CR 707.2 + CR 707.9b/d: the completed Effigy copy exception is part of its
/// copiable values.  Copy Artifact therefore sees the artifact-only Effigy,
/// then adds Enchantment without reintroducing Creature.
#[test]
fn copy_artifact_snapshots_effigys_complete_type_replacement() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let donor = scenario.add_creature(P0, "Effigy Donor", 5, 4).id();
    let effigy = scenario
        .add_artifact_to_hand_from_oracle(P0, "Machine God's Effigy", MACHINE_GODS_EFFIGY)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    let copy_artifact = scenario
        .add_creature_to_hand_from_oracle(P0, "Copy Artifact", 0, 0, COPY_ARTIFACT)
        .as_enchantment()
        .with_mana_cost(ManaCost::generic(2))
        .id();
    scenario.with_mana_pool(
        P0,
        (0..6)
            .map(|index| ManaUnit::new(ManaType::Colorless, ObjectId(9_100 + index), false, vec![]))
            .collect(),
    );

    let mut runner = scenario.build();
    runner
        .cast(effigy)
        .replacement_choice(0)
        .copy_target(donor)
        .resolve();
    runner
        .cast(copy_artifact)
        .replacement_choice(0)
        .copy_target(effigy)
        .resolve();

    let copied = &runner.state().objects[&copy_artifact];
    assert!(copied.card_types.core_types.contains(&CoreType::Artifact));
    assert!(copied
        .card_types
        .core_types
        .contains(&CoreType::Enchantment));
    assert!(
        !copied.card_types.core_types.contains(&CoreType::Creature),
        "Copy Artifact must snapshot Effigy's artifact-only copy exception"
    );
    let mana_ability = copied
        .abilities
        .iter()
        .position(is_mana_ability)
        .expect("a copy of Effigy retains its blue mana ability");

    runner.activate(copy_artifact, mana_ability).resolve();
    let state = runner.state();
    assert!(state.objects[&copy_artifact].tapped);
    assert_eq!(
        state.players[P0.0 as usize]
            .mana_pool
            .count_color(ManaType::Blue),
        1
    );
}

/// CR 707.9d + CR 604.3: resolver-level regression using Lazotep Convert's
/// exactly parsed copy exception. Its black exception replaces a copied Devoid
/// creature's color-defining ability, even though it adds black in addition to
/// the source's other colors and types.
#[test]
fn lazotep_convert_color_exception_does_not_copy_devoid_cda() {
    let mut scenario = GameScenario::new();
    let donor = {
        let mut builder = scenario.add_creature(P0, "Devoid Donor", 2, 3);
        builder.from_oracle_text_with_keywords(&["Devoid"], DEVOID);
        builder.id()
    };
    let recipient = scenario.add_creature(P0, "Lazotep Host", 0, 0).id();
    let mut state = scenario.build().state().clone();

    assert!(
        state.objects[&donor]
            .base_static_definitions
            .iter()
            .any(|definition| {
                definition.characteristic_defining
                    && matches!(
                        definition.modifications.as_slice(),
                        [ContinuousModification::SetColor { colors }] if colors.is_empty()
                    )
            }),
        "the test donor must carry Devoid's synthesized color CDA"
    );

    let modifications = copy_exception_modifications(
        LAZOTEP_CONVERT,
        "Lazotep Convert",
        &["Creature".to_string()],
    );
    assert!(
        modifications.contains(&ContinuousModification::AddColor {
            color: ManaColor::Black,
        }),
        "Lazotep Convert must reach the folded additive-color exception: {modifications:?}"
    );

    resolve_self_copy(&mut state, recipient, donor, modifications);

    let copied = &state.objects[&recipient];
    assert_eq!(copied.name, "Devoid Donor");
    assert_eq!(
        (
            copied.power(Reader::Outside),
            copied.toughness(Reader::Outside)
        ),
        (Some(4), Some(4))
    );
    assert!(copied.card_types.subtypes.iter().any(|i| i == "Zombie"));
    assert_eq!(copied.color, vec![ManaColor::Black]);
}

/// CR 707.9b/d + CR 604.3: replacing color and creature types are copiable copy
/// exceptions. A later vanilla copy must see the exception's white Zombie values
/// rather than the original Devoid and Changeling CDAs.
#[test]
fn color_and_type_replacement_exception_prunes_cdas_for_later_copies() {
    let mut scenario = GameScenario::new();
    let donor = {
        let mut builder = scenario.add_creature(P0, "Devoid Donor", 2, 3);
        builder.from_oracle_text_with_keywords(&["Devoid", "Changeling"], DEVOID_AND_CHANGELING);
        builder.id()
    };
    let first = scenario.add_creature(P0, "First Host", 0, 0).id();
    let second = scenario.add_creature(P0, "Second Host", 0, 0).id();
    let mut state = scenario.build().state().clone();

    let modifications = copy_exception_modifications(
        COLOR_REPLACEMENT_EXCEPTION,
        "Color Replacement",
        &["Creature".to_string()],
    );
    assert!(
        modifications.contains(&ContinuousModification::SetColor {
            colors: vec![ManaColor::White],
        }),
        "a non-additive color exception must reach the typed SetColor form: {modifications:?}"
    );

    resolve_self_copy(&mut state, first, donor, modifications);
    assert_eq!(state.objects[&first].color, vec![ManaColor::White]);
    assert_eq!(
        state.objects[&first].card_types.subtypes,
        vec!["Zombie"],
        "the replacement must suppress Changeling's type CDA"
    );

    resolve_self_copy(&mut state, second, first, Vec::new());
    assert_eq!(
        state.objects[&second].color,
        vec![ManaColor::White],
        "a later copy must snapshot the color replacement, not Devoid's CDA"
    );
    assert_eq!(
        state.objects[&second].card_types.subtypes,
        vec!["Zombie"],
        "a later copy must snapshot the type replacement, not Changeling's CDA"
    );
}

/// CR 707.9d + CR 604.3: Croaking Counterpart's green copy-token exception
/// supplies color, so a copied Devoid CDA is not part of the token's copied
/// values even beside an unrelated, unclassifiable subtype CDA. A non-Frog
/// Devoid donor is deliberately used: a Changeling is a Frog and therefore
/// illegal for Croaking Counterpart to target.
#[test]
fn croaking_counterpart_copy_token_prunes_devoid_beside_unknown_cda() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let donor = {
        let mut builder = scenario.add_creature(P0, "Devoid Donor", 2, 3);
        builder.from_oracle_text_with_keywords(&["Devoid"], DEVOID);
        builder.with_static_definition(
            StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .cda()
                .modifications(vec![ContinuousModification::AddSubtype {
                    subtype: "Dog".to_string(),
                }]),
        );
        builder.id()
    };
    let counterpart = scenario
        .add_spell_to_hand_from_oracle(P0, "Croaking Counterpart", false, CROAKING_COUNTERPART)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Green, ManaCostShard::Blue],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(9_200), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(9_201), false, vec![]),
            ManaUnit::new(ManaType::Green, ObjectId(9_202), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(9_203), false, vec![]),
        ],
    );

    let mut runner = scenario.build();
    runner.cast(counterpart).target_object(donor).resolve();

    let tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|object| object.is_token && object.name == "Devoid Donor")
        .collect();
    assert_eq!(
        tokens.len(),
        1,
        "the parsed spell must create one copy token"
    );
    let token = tokens[0];
    assert_eq!(
        (
            token.power(Reader::Outside),
            token.toughness(Reader::Outside)
        ),
        (Some(1), Some(1))
    );
    assert_eq!(token.color, vec![ManaColor::Green]);
    assert_eq!(token.card_types.subtypes, vec!["Frog", "Dog"]);
    assert!(
        token.base_static_definitions.iter().any(|definition| {
            definition.characteristic_defining
                && definition.modifications.iter().any(|modification| {
                    matches!(
                        modification,
                        ContinuousModification::AddSubtype { subtype } if subtype == "Dog"
                    )
                })
        }),
        "the unclassifiable subtype CDA itself remains in the copied token body"
    );
    assert!(
        !token.base_static_definitions.iter().any(|definition| {
            definition.characteristic_defining
                && definition.modifications.iter().any(|modification| {
                    matches!(modification, ContinuousModification::SetColor { .. })
                })
        }),
        "the independent Devoid color CDA must be pruned from the copied token body"
    );
}

/// CR 707.9d + CR 604.3: The Scarab God replaces creature types while making
/// its copy token, so a copied Changeling CDA cannot overwrite the Zombie
/// subtype. Unlike Croaking Counterpart, this real card can legally target a
/// Changeling creature card in a graveyard.
#[test]
fn scarab_god_copy_token_prunes_changeling_type_cda() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let donor = {
        let mut builder = scenario.add_creature_to_graveyard(P0, "Changeling Donor", 2, 3);
        builder.from_oracle_text_with_keywords(&["Changeling"], "Changeling");
        builder.id()
    };
    let scarab_god = scenario
        .add_creature_from_oracle(P0, "The Scarab God", 5, 5, THE_SCARAB_GOD)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(9_210), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(9_211), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(9_212), false, vec![]),
            ManaUnit::new(ManaType::Black, ObjectId(9_213), false, vec![]),
        ],
    );

    let mut runner = scenario.build();
    runner
        .activate(scarab_god, 0)
        .target_object(donor)
        .resolve();

    let tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|object| object.is_token && object.name == "Changeling Donor")
        .collect();
    assert_eq!(
        tokens.len(),
        1,
        "the parsed activation must create one copy token"
    );
    let token = tokens[0];
    assert_eq!(
        (
            token.power(Reader::Outside),
            token.toughness(Reader::Outside)
        ),
        (Some(4), Some(4))
    );
    assert_eq!(token.color, vec![ManaColor::Black]);
    assert_eq!(token.card_types.subtypes, vec!["Zombie"]);
}

/// CR 707.9d + CR 613.4a/b: Saw in Half's dynamic P/T exception supplies the
/// token's values, so a copied Tarmogoyf P/T CDA cannot reassert itself. Its
/// last-known values before dying are 0/1; once its Creature card reaches a
/// graveyard, a wrongly copied CDA would instead read 1/2. Each token remains
/// the correctly rounded 0/1 copy exception.
#[test]
fn saw_in_half_copy_tokens_prune_dynamic_pt_cda() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tarmogoyf = scenario
        .add_creature_from_oracle(P0, "Tarmogoyf", 0, 1, TARMOGOYF)
        .id();
    let saw_in_half = scenario
        .add_spell_to_hand_from_oracle(P0, "Saw in Half", true, SAW_IN_HALF)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(9_220), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(9_221), false, vec![]),
            ManaUnit::new(ManaType::Black, ObjectId(9_222), false, vec![]),
        ],
    );

    let mut runner = scenario.build();
    runner.cast(saw_in_half).target_object(tarmogoyf).resolve();

    let tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|object| object.is_token && object.name == "Tarmogoyf")
        .collect();
    assert_eq!(
        tokens.len(),
        2,
        "the parsed spell must create two copy tokens"
    );
    assert!(
        tokens
            .iter()
            .all(|token| (token.power(Reader::Outside), token.toughness(Reader::Outside)) == (Some(0), Some(1))),
        "Saw in Half must retain its dynamic 0/1 exception rather than Tarmogoyf's copied 1/2 CDA: {tokens:?}"
    );
}

/// CR 707.9d: CDA pruning is not contingent on being able to fold every copy
/// exception rider. This uses the normal activation/target/stack pipeline for
/// a mixed exception: the name is foldable, while dynamic P/T stays layered.
/// The first copy gets its 1/1 exception; a later vanilla copy cannot inherit
/// Tarmogoyf's P/T CDA, which would otherwise read 1/2 with the staged card in
/// a graveyard.
#[test]
fn mixed_copy_exception_prunes_cda_through_stack_resolution() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_spell_to_graveyard(P0, "Evidence", true);
    let donor = scenario
        .add_creature_from_oracle(P0, "Tarmogoyf", 0, 1, TARMOGOYF)
        .id();
    let first = scenario
        .add_creature(P0, "First Mixed Host", 1, 1)
        .with_ability_definition(AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::BecomeCopy {
                recipient: CopyRecipient::Source,
                target: TargetFilter::Typed(TypedFilter::creature()),
                duration: Some(Duration::Permanent),
                mana_value_limit: None,
                additional_modifications: vec![
                    ContinuousModification::SetName {
                        name: "Mixed Copy".to_string(),
                    },
                    ContinuousModification::SetPowerDynamic {
                        value: QuantityExpr::Fixed { value: 1 },
                    },
                    ContinuousModification::SetToughnessDynamic {
                        value: QuantityExpr::Fixed { value: 1 },
                    },
                ],
            },
        ))
        .id();
    let second = scenario
        .add_creature(P0, "Second Mixed Host", 1, 1)
        .with_ability_definition(AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::BecomeCopy {
                recipient: CopyRecipient::Source,
                target: TargetFilter::Typed(TypedFilter::creature()),
                duration: Some(Duration::Permanent),
                mana_value_limit: None,
                additional_modifications: Vec::new(),
            },
        ))
        .id();

    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    assert_eq!(
        (
            runner.state().objects[&donor].power(Reader::Outside),
            runner.state().objects[&donor].toughness(Reader::Outside),
        ),
        (Some(1), Some(2)),
        "the parsed Tarmogoyf donor's live CDA must establish this regression's distinction"
    );

    runner.activate(first, 0).target_object(donor).resolve();
    assert_eq!(runner.state().objects[&first].name, "Mixed Copy");
    assert_eq!(
        (
            runner.state().objects[&first].power(Reader::Outside),
            runner.state().objects[&first].toughness(Reader::Outside),
        ),
        (Some(1), Some(1)),
        "the first copy must retain its layered dynamic P/T exception"
    );

    runner.activate(second, 0).target_object(first).resolve();
    assert_eq!(
        (
            runner.state().objects[&second].power(Reader::Outside),
            runner.state().objects[&second].toughness(Reader::Outside),
        ),
        (Some(0), Some(1)),
        "the later vanilla copy must not reacquire the donor's 1/2 Tarmogoyf CDA"
    );
}

/// A non-foldable rider must leave *all* layer operations on the first copy;
/// otherwise the preceding foldable rider leaks into a later vanilla copy.
#[test]
fn unsupported_copy_exception_rider_keeps_preceding_subtype_out_of_later_copy() {
    let mut scenario = GameScenario::new();
    let donor = scenario.add_creature(P0, "Fallback Donor", 2, 2).id();
    let first = scenario.add_creature(P0, "First Host", 0, 0).id();
    let second = scenario.add_creature(P0, "Second Host", 0, 0).id();
    let mut state = scenario.build().state().clone();

    resolve_self_copy(
        &mut state,
        first,
        donor,
        vec![
            ContinuousModification::AddSubtype {
                subtype: "Dog".to_string(),
            },
            ContinuousModification::AddPower { value: 3 },
        ],
    );
    assert!(state.objects[&first]
        .card_types
        .subtypes
        .iter()
        .any(|i| i == "Dog"));
    assert_eq!(state.objects[&first].power(Reader::Outside), Some(5));

    resolve_self_copy(&mut state, second, first, Vec::new());
    assert!(
        !state.objects[&second]
            .card_types
            .subtypes
            .iter()
            .any(|i| i == "Dog"),
        "the unsupported rider must prevent an earlier subtype fold from leaking"
    );
    assert_eq!(state.objects[&second].power(Reader::Outside), Some(2));
}

/// CR 707.9d: an unclassifiable CDA stays copiable, but it must not prevent a
/// separate, classifiable P/T CDA from being pruned by the same exception.
#[test]
fn unclassifiable_cda_does_not_preserve_an_independent_overridden_cda() {
    let mut scenario = GameScenario::new();
    let donor = scenario.add_creature(P0, "CDA Donor", 2, 2).id();
    let first = scenario.add_creature(P0, "First CDA Host", 0, 0).id();
    let second = scenario.add_creature(P0, "Second CDA Host", 0, 0).id();
    let mut state = scenario.build().state().clone();

    let dog_cda = StaticDefinition::continuous()
        .affected(TargetFilter::SelfRef)
        .cda()
        .modifications(vec![ContinuousModification::AddSubtype {
            subtype: "Dog".to_string(),
        }]);
    let dynamic_power_cda = StaticDefinition::continuous()
        .affected(TargetFilter::SelfRef)
        .cda()
        .modifications(vec![ContinuousModification::SetDynamicPower {
            value: QuantityExpr::Fixed { value: 9 },
        }]);
    let donor_object = state
        .objects
        .get_mut(&donor)
        .expect("scenario donor is on the battlefield");
    donor_object.static_definitions = vec![dog_cda.clone(), dynamic_power_cda.clone()].into();
    donor_object.base_static_definitions = std::sync::Arc::new(vec![dog_cda, dynamic_power_cda]);
    state.layers_dirty.mark_full();
    evaluate_layers(&mut state);

    resolve_self_copy(
        &mut state,
        first,
        donor,
        vec![ContinuousModification::SetPower { value: 7 }],
    );
    assert!(state.objects[&first]
        .card_types
        .subtypes
        .iter()
        .any(|i| i == "Dog"));
    assert_eq!(state.objects[&first].power(Reader::Outside), Some(7));

    resolve_self_copy(&mut state, second, first, Vec::new());
    assert!(state.objects[&second]
        .card_types
        .subtypes
        .iter()
        .any(|i| i == "Dog"));
    assert_eq!(
        state.objects[&second].power(Reader::Outside),
        Some(2),
        "the unknown subtype CDA must not preserve the separate overridden 9-power CDA"
    );
}

/// Resolution-time exceptions are consumed independently of snapshot folding.
/// The first copy receives each exception, while the later vanilla copy sees
/// only the permanent no-cost and starting-loyalty values.
#[test]
fn resolution_time_copy_exceptions_survive_layered_fallback_without_leaking_riders() {
    let mut scenario = GameScenario::new();
    let donor = scenario
        .add_creature(P0, "Resolution Donor", 2, 2)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let first = scenario
        .add_creature(P0, "First Resolution Host", 0, 0)
        .id();
    let second = scenario
        .add_creature(P0, "Second Resolution Host", 0, 0)
        .id();
    let mut state = scenario.build().state().clone();
    let charge = CounterType::Generic("charge".to_string());

    resolve_self_copy(
        &mut state,
        first,
        donor,
        vec![
            ContinuousModification::RemoveManaCost,
            ContinuousModification::SetStartingLoyalty { value: 7 },
            ContinuousModification::AddCounterOnEnter {
                counter_type: charge.clone(),
                count: QuantityExpr::Fixed { value: 1 },
                if_type: Some(CoreType::Creature),
            },
            ContinuousModification::AddPower { value: 3 },
        ],
    );
    assert_eq!(state.objects[&first].mana_cost, ManaCost::NoCost);
    assert_eq!(state.objects[&first].loyalty(Reader::Outside), Some(7));
    assert_eq!(state.objects[&first].power(Reader::Outside), Some(5));
    assert_eq!(
        state.objects[&first].counters(Reader::Outside).get(&charge),
        Some(&1)
    );

    resolve_self_copy(&mut state, second, first, Vec::new());
    assert_eq!(state.objects[&second].mana_cost, ManaCost::NoCost);
    assert_eq!(state.objects[&second].loyalty(Reader::Outside), Some(7));
    assert_eq!(state.objects[&second].power(Reader::Outside), Some(2));
    assert_eq!(
        state.objects[&second]
            .counters(Reader::Outside)
            .get(&charge),
        None
    );
}

/// CR 707.9b + CR 608.2h: Saw in Half halves the DONOR's live power and
/// toughness (last-known values once the donor has left), not the token's own
/// copied base. A live 1/2 Tarmogoyf (one card type in graveyards) yields two
/// 1/1 tokens; the copied P/T CDA stays pruned (CR 707.9d) — after the donor
/// card reaches the yard a wrongly copied CDA would read 2/3 instead.
#[test]
fn saw_in_half_halves_donor_live_power_toughness() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_spell_to_graveyard(P0, "Evidence", true);
    let tarmogoyf = scenario
        .add_creature_from_oracle(P0, "Tarmogoyf", 0, 1, TARMOGOYF)
        .id();
    let saw_in_half = scenario
        .add_spell_to_hand_from_oracle(P0, "Saw in Half", true, SAW_IN_HALF)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(9_230), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(9_231), false, vec![]),
            ManaUnit::new(ManaType::Black, ObjectId(9_232), false, vec![]),
        ],
    );

    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    assert_eq!(
        (
            runner.state().objects[&tarmogoyf].power(Reader::Outside),
            runner.state().objects[&tarmogoyf].toughness(Reader::Outside),
        ),
        (Some(1), Some(2)),
        "reach-guard: the donor's live CDA must read 1/2 before Saw"
    );

    let outcome = runner.cast(saw_in_half).target_object(tarmogoyf).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Saw with no copied payment completes to Priority with no prompt, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(runner.state().stack.is_empty());

    let tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|object| object.is_token && object.name == "Tarmogoyf")
        .collect();
    assert_eq!(tokens.len(), 2, "Saw must mint two copy tokens");
    assert!(
        tokens.iter().all(|token| (
            token.power(Reader::Outside),
            token.toughness(Reader::Outside)
        ) == (Some(1), Some(1))),
        "tokens halve the donor's live 1/2 to 1/1 (a copied CDA would read 2/3): {tokens:?}"
    );
}

/// CR 707.9b + CR 608.2h: the halved source includes continuous modifiers —
/// a 2/2 under Glorious Anthem is live 3/3, so Saw stamps a 2/2 base (live
/// 3/3 under the anthem). The base pin (not just live) proves the halving
/// read the donor's live values rather than the token's own copied base.
#[test]
fn saw_in_half_halving_includes_continuous_modifiers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Glorious Anthem", GLORIOUS_ANTHEM);
    let donor = scenario.add_creature(P0, "Vanilla Donor", 2, 2).id();
    let saw_in_half = scenario
        .add_spell_to_hand_from_oracle(P0, "Saw in Half", true, SAW_IN_HALF)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(9_240), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(9_241), false, vec![]),
            ManaUnit::new(ManaType::Black, ObjectId(9_242), false, vec![]),
        ],
    );

    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    assert_eq!(
        (
            runner.state().objects[&donor].power(Reader::Outside),
            runner.state().objects[&donor].toughness(Reader::Outside),
        ),
        (Some(3), Some(3)),
        "reach-guard: the anthem-boosted donor must read live 3/3 before Saw"
    );

    let outcome = runner.cast(saw_in_half).target_object(donor).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Saw with no copied payment completes to Priority with no prompt, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(runner.state().stack.is_empty());

    let tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|object| object.is_token && object.name == "Vanilla Donor")
        .collect();
    assert_eq!(tokens.len(), 2, "Saw must mint two copy tokens");
    assert!(
        tokens.iter().all(|token| (
            token.copiable_base_power(Reader::Outside),
            token.copiable_base_toughness(Reader::Outside)
        ) == (Some(2), Some(2))),
        "tokens stamp half of the donor's live 3/3 as their base: {tokens:?}"
    );
    assert!(
        tokens.iter().all(|token| (
            token.power(Reader::Outside),
            token.toughness(Reader::Outside)
        ) == (Some(3), Some(3))),
        "stamped 2/2 base reads 3/3 live under the anthem: {tokens:?}"
    );
}
