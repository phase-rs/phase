//! CR 106.6: a "spend this mana only to ..." restriction names the set of
//! payments its mana may make. These are real-card production tests for the
//! shared matcher's Oracle *list* connectives (issue #8128): the restricted mana
//! is required to pay the coloured (spell boards) or remaining (ability boards)
//! cost, so the base matcher (which kept a comma or `and/or` attached to the
//! word, or split `Time Lord` into two qualities) refuses the payment and the
//! test fails.
//!
//! Base Camp — "{T}: Add one mana of any color. Spend this mana only to cast a
//! Cleric, Rogue, Warrior, or Wizard spell or to activate an ability of a
//! Cleric, Rogue, Warrior, or Wizard."
//! Gallifrey Council Chamber — "{T}: Add one mana of any color. Spend this mana
//! only to cast a Time Lord or Alien spell or activate an ability of a Time Lord
//! or Alien."
//! The Eleventh Doctor — "{2}: Target creature with power 3 or less can't be
//! blocked this turn."
//! Eight-and-a-Half-Tails — "{1}{W}: Target permanent you control gains
//! protection from white until end of turn."
//! Mother of Runes — "{T}: Target creature you control gains protection from the
//! color of your choice until end of turn."

use engine::game::casting::activated_ability_definitions;
use engine::game::combat::has_cant_be_blocked_static;
use engine::game::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, ManaChoice, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::{Keyword, ProtectionTarget};

use crate::support::shared_card_db;

fn untap(state: &mut GameState, id: ObjectId) {
    let object = state.objects.get_mut(&id).expect("the permanent exists");
    object.tapped = false;
    object.summoning_sick = false;
}

/// Activate a land's "add one mana of any color" ability and choose `color`.
fn float_any_color(runner: &mut GameRunner, land: ObjectId, color: ManaType) {
    let (index, _) = activated_ability_definitions(runner.state(), land)
        .into_iter()
        .find(|(_, definition)| {
            definition
                .description
                .as_deref()
                .is_some_and(|text| text.contains("Add one mana of any color"))
        })
        .unwrap_or_else(|| panic!("{land:?} has an any-color mana ability"));
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: land,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap_or_else(|error| panic!("{land:?}'s any-color ability is accepted: {error:?}"));
    if matches!(result.waiting_for, WaitingFor::ChooseManaColor { .. }) {
        runner
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(color),
                count: 1,
            })
            .expect("the chosen color is accepted");
    }
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "the activation produced one unit"
    );
}

/// Float one unit of `color` from `land` through its production row.
fn float_land_mana(runner: &mut GameRunner, land: ObjectId, color: ManaType) {
    let selection =
        engine::game::mana_sources::activatable_mana_source_selections(runner.state(), P0)
            .into_iter()
            .find(|selection| selection.source.object_id == land && selection.mana_type == color)
            .unwrap_or_else(|| panic!("{land:?} offers {color:?}: no production row"));
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap_or_else(|error| panic!("{land:?}'s {color:?} production is accepted: {error:?}"));
}

fn land_with_subtype(runner: &GameRunner, subtype: &str) -> ObjectId {
    let battlefield: Vec<ObjectId> = runner.state().battlefield.iter().copied().collect();
    battlefield
        .into_iter()
        .find(|id| {
            runner.state().objects[id]
                .card_types
                .subtypes
                .iter()
                .any(|candidate| candidate == subtype)
        })
        .unwrap_or_else(|| panic!("no {subtype} land on the battlefield"))
}

fn resolve_all(runner: &mut GameRunner) {
    for _ in 0..12 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes");
    }
    panic!(
        "the stack did not settle; got {:?}",
        runner.state().waiting_for
    );
}

fn activate_ability(
    runner: &mut GameRunner,
    source: ObjectId,
    description_fragment: &str,
    target: ObjectId,
) {
    let (index, definition) = activated_ability_definitions(runner.state(), source)
        .into_iter()
        .find(|(_, definition)| {
            definition
                .description
                .as_deref()
                .is_some_and(|text| text.contains(description_fragment))
        })
        .unwrap_or_else(|| panic!("{source:?} has an ability containing {description_fragment:?}"));
    assert!(
        definition.cost.is_some(),
        "reach: the ability carries an activation cost"
    );
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the activation is accepted");
    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("the ability's target is chosen");
    }
}

/// CR 106.6: Base Camp's restricted white mana pays a Cleric *spell* (the
/// `OfSpellType` spell half). Mother of Runes is a Human Cleric and the only
/// white source on the board is Base Camp's restricted mana.
#[test]
fn base_camp_restricted_mana_pays_a_cleric_spell() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let camp = scenario.add_real_card(P0, "Base Camp", Zone::Battlefield, db);
    let mother = scenario.add_real_card(P0, "Mother of Runes", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    untap(runner.state_mut(), camp);

    float_any_color(&mut runner, camp, ManaType::White);
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);

    let result = runner.cast(mother).resolve();
    result.assert_zone(&[mother], Zone::Battlefield);
}

/// CR 106.6: Base Camp's restricted white mana pays a Cleric's *ability* (the
/// `OfSpellType` activation half). Eight-and-a-Half-Tails is a Fox Cleric; the
/// only white source is Base Camp, and a Forest pays the {1}.
#[test]
fn base_camp_restricted_mana_pays_a_cleric_ability() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let camp = scenario.add_real_card(P0, "Base Camp", Zone::Battlefield, db);
    let tails = scenario.add_real_card(P0, "Eight-and-a-Half-Tails", Zone::Battlefield, db);
    let target = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    untap(runner.state_mut(), camp);
    untap(runner.state_mut(), tails);

    float_any_color(&mut runner, camp, ManaType::White);
    let forest = land_with_subtype(&runner, "Forest");
    float_land_mana(&mut runner, forest, ManaType::Green);
    activate_ability(&mut runner, tails, "gains protection from white", target);
    resolve_all(&mut runner);

    assert!(
        runner.state().objects[&target].has_keyword(&Keyword::Protection(ProtectionTarget::Color(
            ManaColor::White
        ))),
        "the target gains protection from white"
    );
}

/// CR 106.6 + CR 205.3m: Gallifrey's restricted white mana pays a Time Lord
/// *spell*, whose two-word creature type the matcher must read as one quality.
#[test]
fn gallifrey_restricted_mana_pays_a_time_lord_spell() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gallifrey = scenario.add_real_card(P0, "Gallifrey Council Chamber", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Blue);
    let doctor = scenario.add_real_card(P0, "The Eleventh Doctor", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    untap(runner.state_mut(), gallifrey);

    float_any_color(&mut runner, gallifrey, ManaType::White);
    let islands: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            runner.state().objects[id]
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Island")
        })
        .collect();
    assert_eq!(islands.len(), 2, "reach: two Islands");
    for island in islands {
        float_land_mana(&mut runner, island, ManaType::Blue);
    }
    assert_eq!(runner.state().players[0].mana_pool.total(), 3);

    let result = runner.cast(doctor).resolve();
    result.assert_zone(&[doctor], Zone::Battlefield);
}

/// CR 106.6 + CR 205.3m: Gallifrey's restricted mana pays a Time Lord's
/// *ability* (the activation half), with the two-word source type as one quality.
#[test]
fn gallifrey_restricted_mana_pays_a_time_lord_ability() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gallifrey = scenario.add_real_card(P0, "Gallifrey Council Chamber", Zone::Battlefield, db);
    let doctor = scenario.add_real_card(P0, "The Eleventh Doctor", Zone::Battlefield, db);
    let target = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    scenario.add_basic_land(P0, ManaColor::Blue);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    untap(runner.state_mut(), gallifrey);
    untap(runner.state_mut(), doctor);

    float_any_color(&mut runner, gallifrey, ManaType::White);
    let island = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            runner.state().objects[id]
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Island")
        })
        .expect("the Island is on the battlefield");
    float_land_mana(&mut runner, island, ManaType::Blue);

    activate_ability(&mut runner, doctor, "can't be blocked this turn", target);
    resolve_all(&mut runner);

    assert!(
        has_cant_be_blocked_static(runner.state(), target),
        "the Doctor's ability makes the target unblockable"
    );
}
