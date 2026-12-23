//! CR 106.6 + CR 109.2c: "Spend this mana only to activate abilities of <type>
//! sources" lets the mana pay only activated abilities whose source has that
//! type, in any zone.
//!
//! Steelswarm Operator — "Flying\n{T}: Add {U}. Spend this mana only to cast an
//! artifact spell.\n{T}: Add {U}{U}. Spend this mana only to activate abilities
//! of artifact sources."
//! Sunken Citadel — "This land enters tapped. As it enters, choose a color.\n{T}:
//! Add one mana of the chosen color.\n{T}: Add two mana of the chosen color.
//! Spend this mana only to activate abilities of land sources."

use engine::game::casting::activated_ability_definitions;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::ChosenAttribute;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const STEELSWARM_OPERATOR: &str = "Flying\n{T}: Add {U}. Spend this mana only to cast an artifact spell.\n{T}: Add {U}{U}. Spend this mana only to activate abilities of artifact sources.";
const SUNKEN_CITADEL: &str = "This land enters tapped. As it enters, choose a color.\n{T}: Add one mana of the chosen color.\n{T}: Add two mana of the chosen color. Spend this mana only to activate abilities of land sources.";
const ICY_MANIPULATOR: &str = "{1}, {T}: Tap target artifact, creature, or land.";
const CARRION_ANTS: &str = "{1}: This creature gets +1/+1 until end of turn.";
const MISHRAS_FACTORY: &str = "{T}: Add {C}.\n{1}: This land becomes a 2/2 Assembly-Worker artifact creature until end of turn. It's still a land.\n{T}: Target Assembly-Worker creature gets +1/+1 until end of turn.";
const ASH_BARRENS: &str = "{T}: Add {C}.\nBasic landcycling {1} ({1}, Discard this card: Search your library for a basic land card, reveal it, put it into your hand, then shuffle.)";
const MILLSTONE: &str = "{2}, {T}: Target player mills two cards.";

fn ability_index(runner: &GameRunner, source: ObjectId, fragment: &str) -> usize {
    activated_ability_definitions(runner.state(), source)
        .into_iter()
        .find(|(_, definition)| {
            definition
                .description
                .as_deref()
                .is_some_and(|text| text.contains(fragment))
        })
        .map(|(index, _)| index)
        .unwrap_or_else(|| panic!("{source:?} has an ability containing {fragment:?}"))
}

fn pool_total(runner: &GameRunner) -> usize {
    runner.state().players[0].mana_pool.total()
}

fn add_steelswarm_operator(scenario: &mut GameScenario) -> ObjectId {
    let mut operator =
        scenario.add_creature_from_oracle(P0, "Steelswarm Operator", 1, 1, STEELSWARM_OPERATOR);
    operator.as_artifact_creature();
    operator.id()
}

fn add_sunken_citadel(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_land_from_oracle(P0, "Sunken Citadel", SUNKEN_CITADEL)
        .id()
}

fn ready_sunken_citadel(runner: &mut GameRunner, citadel: ObjectId) {
    let object = runner
        .state_mut()
        .objects
        .get_mut(&citadel)
        .expect("Sunken Citadel exists");
    object
        .chosen_attributes
        .push(ChosenAttribute::Color(ManaColor::Black));
    object.tapped = false;
}

fn float(runner: &mut GameRunner, source: ObjectId, fragment: &str) {
    let index = ability_index(runner, source, fragment);
    runner
        .activate(source, index)
        .try_resolve()
        .expect("the mana ability resolves");
    assert_eq!(pool_total(runner), 2, "reach: two restricted units float");
}

fn activate_carrion_ants(runner: &mut GameRunner, ants: ObjectId) -> String {
    let index = ability_index(runner, ants, "+1/+1");
    runner
        .act(GameAction::ActivateAbility {
            source_id: ants,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .map(|_| ())
        .expect_err("the restricted mana cannot pay Carrion Ants' {1}")
        .to_string()
}

fn activate_icy_on(runner: &mut GameRunner, icy: ObjectId, target: ObjectId) {
    let index = ability_index(runner, icy, "Tap target");
    runner.activate(icy, index).target_object(target).resolve();
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Icy Manipulator's ability resolved"
    );
    assert!(
        runner.state().objects[&target].tapped,
        "the target is tapped"
    );
}

/// R1: Steelswarm Operator's {U}{U} pays an artifact's ability.
#[test]
fn steelswarm_operator_mana_pays_an_artifact_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let operator = add_steelswarm_operator(&mut scenario);
    let icy = scenario
        .add_artifact_from_oracle(P0, "Icy Manipulator", ICY_MANIPULATOR)
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();

    float(&mut runner, operator, "Add {U}{U}");
    activate_icy_on(&mut runner, icy, bears);
    assert_eq!(pool_total(&runner), 1, "one restricted unit paid the {{1}}");
}

/// R2: the same mana does not pay a nonartifact source's ability.
#[test]
fn steelswarm_operator_mana_refuses_a_nonartifact_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let operator = add_steelswarm_operator(&mut scenario);
    let ants = scenario
        .add_creature_from_oracle(P0, "Carrion Ants", 0, 1, CARRION_ANTS)
        .id();
    let mut runner = scenario.build();

    float(&mut runner, operator, "Add {U}{U}");
    let error = activate_carrion_ants(&mut runner, ants);
    assert!(error.contains("Cannot pay mana cost"), "{error}");
    assert_eq!(pool_total(&runner), 2);
}

/// R3: CR 106.6 — the mana is activation-only, so it does not cast an artifact
/// spell even though the source-quality gate alone would admit one.
#[test]
fn steelswarm_operator_mana_refuses_an_artifact_spell() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let operator = add_steelswarm_operator(&mut scenario);
    let millstone = scenario
        .add_artifact_to_hand_from_oracle(P0, "Millstone", MILLSTONE)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let mut runner = scenario.build();

    float(&mut runner, operator, "Add {U}{U}");
    let error = runner
        .cast(millstone)
        .try_resolve()
        .map(|_| ())
        .expect_err("the restricted mana cannot cast Millstone")
        .to_string();
    assert!(error.contains("Cannot pay mana cost"), "{error}");
    assert_eq!(runner.state().objects[&millstone].zone, Zone::Hand);
}

/// R4: Sunken Citadel's mana pays a land's ability; Mishra's Factory is
/// pre-tapped so it cannot pay for itself.
#[test]
fn sunken_citadel_mana_pays_a_land_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let citadel = add_sunken_citadel(&mut scenario);
    let factory = scenario
        .add_land_from_oracle(P0, "Mishra's Factory", MISHRAS_FACTORY)
        .id();
    let mut runner = scenario.build();
    ready_sunken_citadel(&mut runner, citadel);
    runner.state_mut().objects.get_mut(&factory).unwrap().tapped = true;

    float(&mut runner, citadel, "Add two mana");
    let index = ability_index(&runner, factory, "becomes a 2/2");
    runner.activate(factory, index).resolve();
    assert!(
        runner.state().objects[&factory]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "Mishra's Factory became a creature"
    );
    assert_eq!(pool_total(&runner), 1);
}

/// R4: Sunken Citadel's mana does not pay a nonland source's ability.
#[test]
fn sunken_citadel_mana_refuses_a_nonland_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let citadel = add_sunken_citadel(&mut scenario);
    let ants = scenario
        .add_creature_from_oracle(P0, "Carrion Ants", 0, 1, CARRION_ANTS)
        .id();
    let mut runner = scenario.build();
    ready_sunken_citadel(&mut runner, citadel);

    float(&mut runner, citadel, "Add two mana");
    let error = activate_carrion_ants(&mut runner, ants);
    assert!(error.contains("Cannot pay mana cost"), "{error}");
    assert_eq!(pool_total(&runner), 2);
}

/// R5: CR 109.2c — a "land source" is any object with the land type in any zone,
/// so the mana pays Ash Barrens' basic landcycling from hand.
#[test]
fn sunken_citadel_mana_pays_a_land_card_ability_from_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let citadel = add_sunken_citadel(&mut scenario);
    let ash = {
        let mut builder = scenario.add_land_to_hand(P0, "Ash Barrens");
        builder.from_oracle_text_with_keywords(
            &["Basic landcycling", "Cycling", "Landcycling", "Typecycling"],
            ASH_BARRENS,
        );
        builder.id()
    };
    let mut runner = scenario.build();
    ready_sunken_citadel(&mut runner, citadel);

    float(&mut runner, citadel, "Add two mana");
    let index = activated_ability_definitions(runner.state(), ash)
        .into_iter()
        .find(|(_, definition)| format!("{:?}", definition.cost).contains("Discard"))
        .map(|(index, _)| index)
        .expect("Ash Barrens has a discard-cost (landcycling) ability");
    runner.activate(ash, index).resolve();
    assert_eq!(runner.state().objects[&ash].zone, Zone::Graveyard);
    assert_eq!(pool_total(&runner), 1);
}

/// R6(a): auto-tap never taps Steelswarm Operator for a nonartifact ability.
#[test]
fn auto_tap_leaves_steelswarm_operator_untapped_for_a_nonartifact_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let operator = add_steelswarm_operator(&mut scenario);
    let ants = scenario
        .add_creature_from_oracle(P0, "Carrion Ants", 0, 1, CARRION_ANTS)
        .id();
    let mut runner = scenario.build();

    activate_carrion_ants(&mut runner, ants);
    assert!(!runner.state().objects[&operator].tapped);
}

/// R6(b): auto-tap does tap Steelswarm Operator for an artifact's ability.
#[test]
fn auto_tap_taps_steelswarm_operator_for_an_artifact_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let operator = add_steelswarm_operator(&mut scenario);
    let icy = scenario
        .add_artifact_from_oracle(P0, "Icy Manipulator", ICY_MANIPULATOR)
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();

    activate_icy_on(&mut runner, icy, bears);
    assert!(runner.state().objects[&operator].tapped);
}
