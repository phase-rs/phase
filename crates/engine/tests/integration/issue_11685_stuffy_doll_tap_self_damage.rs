//! Issue #11685: Stuffy Doll's tap ability "{T}: This creature deals 1 damage to
//! itself" fails to mark damage on the Doll, so the chosen player takes no damage.
//! The DamageReceived trigger itself works (issue #1342); the initial damage
//! event from tapping is what fails.
//!
//! The parsed ability is `DealDamage { amount: 1, target: ParentTarget,
//! damage_source: Target }`. With no targets chosen for a standalone activated
//! ability, `ability.targets` is empty. `target_damage_source` falls back to
//! `ability.source_id` (the Doll) so the source is correct, but
//! `resolve_effect_recipients` does not handle `ParentTarget` and returns an
//! empty recipient list, so no damage is dealt.

use engine::game::effects::deal_damage;
use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::{DamageSource, Effect, QuantityExpr, TargetFilter};
use engine::types::identifiers::ObjectId;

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
