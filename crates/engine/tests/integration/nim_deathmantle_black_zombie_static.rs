//! Nim Deathmantle's equipped-creature static: +2/+2, intimidate, and the
//! non-additive "is a black Zombie" replacement — colors replaced (CR 105.3),
//! creature subtypes replaced (CR 205.1a), card types kept — applied through a
//! production Equip activation (CR 301.5c + CR 613.1d-e).
//!
//! The host is the fixture's blue 1/1 Merfolk, so the test proves REPLACEMENT
//! (blue -> black, Merfolk -> Zombie) rather than addition. Both cards load
//! from the integration card data, so the test also covers the refreshed
//! export parse.

use engine::database::CardDatabase;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("loads Nim Deathmantle from the integration card data")
}

fn host_of(runner: &GameRunner, equipment: ObjectId) -> Option<ObjectId> {
    runner.state().objects[&equipment]
        .attached_to
        .as_ref()
        .and_then(|attached| attached.as_object())
}

/// The creature subtypes (per the game's installed vocabulary) currently on
/// `id`, sorted for exact-set comparison.
fn creature_subtypes(runner: &GameRunner, id: ObjectId) -> Vec<String> {
    let mut subtypes: Vec<String> = runner.state().objects[&id]
        .card_types
        .subtypes
        .iter()
        .filter(|s| runner.state().all_creature_types.contains(&s.to_string()))
        .cloned()
        .collect();
    subtypes.sort();
    subtypes.dedup();
    subtypes
}

/// CR 105.3 + CR 205.1a + CR 613.1d-e: equipping Nim Deathmantle to a blue
/// Merfolk leaves a black Zombie — colors and creature subtypes replaced,
/// Creature card type kept, +2/+2 and intimidate granted.
#[test]
fn nim_deathmantle_equipped_creature_is_a_black_zombie() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let merfolk =
        scenario.add_real_card(P0, "Merfolk of the Pearl Trident", Zone::Battlefield, db());
    let nim = scenario.add_real_card(P0, "Nim Deathmantle", Zone::Battlefield, db());
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    // Layer-4 subtype-set membership resolves against the installed
    // vocabulary; install it as game setup does before equipping.
    runner.state_mut().all_creature_types = db().creature_type_vocabulary().to_vec();
    evaluate_layers(runner.state_mut());

    // Reach guards: the pre-equip characteristics the static must replace.
    assert_eq!(
        runner.state().objects[&merfolk].color,
        vec![ManaColor::Blue],
        "pre-equip host is blue"
    );
    assert_eq!(
        creature_subtypes(&runner, merfolk),
        vec!["Merfolk".to_string()],
        "pre-equip host is a Merfolk"
    );

    let equip_index = runner.state().objects[&nim]
        .abilities
        .iter()
        .position(|a| a.ability_tag.is_some())
        .expect("Nim Deathmantle has its Equip ability");
    runner
        .activate(nim, equip_index)
        .target_object(merfolk)
        .resolve();
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "equip resolves to priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        host_of(&runner, nim),
        Some(merfolk),
        "Nim Deathmantle equips the Merfolk"
    );

    // CR 105.3: the new color replaces all previous colors.
    assert_eq!(
        runner.state().objects[&merfolk].color,
        vec![ManaColor::Black],
        "equipped creature is black, not blue"
    );
    // CR 205.1a: the new creature subtype replaces the previous set; the
    // Creature card type itself is untouched (no SetCardTypes emitted).
    assert_eq!(
        creature_subtypes(&runner, merfolk),
        vec!["Zombie".to_string()],
        "equipped creature is a Zombie, not a Merfolk"
    );
    assert!(
        runner.state().objects[&merfolk]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "equipped creature keeps its Creature card type"
    );
    // The sibling conjuncts still apply.
    let host = &runner.state().objects[&merfolk];
    assert_eq!(host.power(Reader::Outside), Some(3), "1/1 gets +2/+2");
    assert_eq!(host.toughness(Reader::Outside), Some(3), "1/1 gets +2/+2");
    assert!(
        host.has_keyword(&Keyword::Intimidate),
        "equipped creature has intimidate"
    );
}
