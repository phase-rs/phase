//! Issue #11685: Stuffy Doll's tap ability "{T}: This creature deals 1 damage to
//! itself" fails to mark damage on the Doll, so the chosen player takes no damage.
//! The DamageReceived trigger itself works (issue #1342); the initial damage
//! event from tapping is what fails.
//!
//! The parsed ability is `DealDamage { amount: 1, target: ParentTarget,
//! damage_source: Target }`. With no targets chosen for a standalone activated
//! ability, `ability.targets` is empty. `target_damage_source` falls back to
//! `ability.source_id` (the Doll), and the recipient "itself" must resolve to
//! that same object.

use engine::game::effects::deal_damage;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::{
    ChosenAttribute, DamageSource, Effect, QuantityExpr, TargetFilter, TargetRef,
};
use engine::types::events::GameEvent;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;

const STUFFY_DOLL: &str = "Indestructible\n\
    As this creature enters, choose a player.\n\
    Whenever this creature is dealt damage, it deals that much damage to the chosen player.\n\
    {T}: This creature deals 1 damage to itself.";

fn stuffy_doll_tap_ability(source_id: ObjectId) -> engine::types::ability::ResolvedAbility {
    engine::types::ability::ResolvedAbility::new(
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::ParentTarget,
            damage_source: Some(DamageSource::Target),
            excess: None,
        },
        vec![],
        source_id,
        P0,
    )
}

#[test]
fn stuffy_doll_tap_marks_damage_on_itself() {
    let mut scenario = GameScenario::new();
    let doll = scenario.add_creature(P0, "Stuffy Doll", 0, 1).id();

    let mut runner = scenario.build();
    let damage_before = runner.state().objects[&doll].damage_marked;

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &stuffy_doll_tap_ability(doll),
        &mut events,
    )
    .expect("tap damage resolves");

    let damage_after = runner.state().objects[&doll].damage_marked;
    assert_eq!(
        damage_after,
        damage_before + 1,
        "tapping Stuffy Doll should mark 1 damage on itself"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            engine::types::events::GameEvent::DamageDealt { target, .. }
                if *target == engine::types::ability::TargetRef::Object(doll)
        )),
        "a DamageDealt event for Stuffy Doll should be emitted"
    );
}

#[test]
fn stuffy_doll_tap_emits_effect_resolved() {
    let mut scenario = GameScenario::new();
    let doll = scenario.add_creature(P0, "Stuffy Doll", 0, 1).id();

    let mut runner = scenario.build();

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &stuffy_doll_tap_ability(doll),
        &mut events,
    )
    .expect("tap damage resolves");

    assert!(
        events
            .iter()
            .any(|e| matches!(e, engine::types::events::GameEvent::EffectResolved { .. })),
        "EffectResolved should be emitted after resolving"
    );
}

/// The reported path: the printed card, activated and resolved from the stack.
#[test]
fn stuffy_doll_activation_damages_itself_and_the_chosen_player() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let doll = scenario
        .add_creature_from_oracle(P0, "Stuffy Doll", 0, 1, STUFFY_DOLL)
        .id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&doll)
        .unwrap()
        .chosen_attributes
        .push(ChosenAttribute::Player(P1));
    let life_before = runner.life(P1);

    let outcome = runner.activate(doll, 0).resolve();

    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt { source_id, target, amount: 1, .. }
                if *source_id == doll && *target == TargetRef::Object(doll)
        )),
        "the Doll should deal 1 damage to itself"
    );
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&doll].damage_marked, 1);
    assert_eq!(runner.life(P1), life_before - 1);
}

/// An untargeted `ParentTarget` recipient without `DamageSource::Target` does
/// not mean "itself" and must not be redirected to the source.
#[test]
fn untargeted_parent_target_without_target_source_does_not_damage_the_source() {
    let mut scenario = GameScenario::new();
    let source = scenario.add_creature(P0, "Source", 1, 3).id();
    let mut runner = scenario.build();
    let mut ability = stuffy_doll_tap_ability(source);
    ability.effect = Effect::DealDamage {
        amount: QuantityExpr::Fixed { value: 1 },
        target: TargetFilter::ParentTarget,
        damage_source: None,
        excess: None,
    };

    let mut events = Vec::new();
    deal_damage::resolve(runner.state_mut(), &ability, &mut events).expect("damage resolves");

    assert_eq!(runner.state().objects[&source].damage_marked, 0);
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::DamageDealt { .. })));
}
