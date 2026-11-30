//! Lashknife Barrier damage replacement recipient scope (CR 109.5 / CR 614.1a / CR 120.3e).
//!
//! Card — Lashknife Barrier:
//!   "When this enchantment enters, draw a card.
//!    If a source would deal damage to a creature you control, it deals that much
//!    damage minus 1 to that creature instead."
//!
//! Tests verify that:
//! 1. Verbatim Oracle text parses into both the ETB card-draw trigger and the
//!    DamageDone replacement with `DamageModification::Minus { value: 1 }` and
//!    `DamageTargetFilter::CreatureOnly { controller: DamageTargetPlayerScope::Controller }`.
//! 2. Combat damage to a creature controlled by Lashknife Barrier's controller is
//!    reduced by 1.
//! 3. Combat damage to an opponent's creature is unaffected (full damage dealt).
//! 4. Non-combat spell damage to a creature controlled by Lashknife Barrier's
//!    controller is reduced by 1, while spell damage to an opponent's creature is unaffected.
//! 5. Combat damage to a player is unaffected (the filter is creature-only).

use engine::game::scenario::{GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    DamageModification, DamageTargetFilter, DamageTargetPlayerScope, ReplacementDefinition,
};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use super::rules::run_combat;

const LASHKNIFE_BARRIER_ORACLE: &str = "When this enchantment enters, draw a card.\n\
    If a source would deal damage to a creature you control, it deals that much damage minus 1 to that creature instead.";

fn parse_lashknife_barrier_replacement() -> ReplacementDefinition {
    let parsed = parse_oracle_text(
        LASHKNIFE_BARRIER_ORACLE,
        "Lashknife Barrier",
        &[],
        &["Enchantment".to_string()],
        &[],
    );
    parsed
        .replacements
        .into_iter()
        .find(|r| {
            matches!(
                r.damage_modification,
                Some(DamageModification::Minus { value: 1 })
            )
        })
        .expect("expected Lashknife Barrier minus-1 damage replacement")
}

/// CR 109.5 + CR 614.1a: Verify verbatim Oracle parse of Lashknife Barrier.
#[test]
fn lashknife_barrier_oracle_parses_controller_scoped_damage_target() {
    let parsed = parse_oracle_text(
        LASHKNIFE_BARRIER_ORACLE,
        "Lashknife Barrier",
        &[],
        &["Enchantment".to_string()],
        &[],
    );

    // 1. ETB trigger: draw a card
    assert_eq!(
        parsed.triggers.len(),
        1,
        "expected 1 triggered ability (ETB draw)"
    );

    // 2. Replacement effect: damage modification minus 1 to a creature you control
    let repl = parsed
        .replacements
        .into_iter()
        .find(|r| {
            matches!(
                r.damage_modification,
                Some(DamageModification::Minus { value: 1 })
            )
        })
        .expect("expected minus-1 damage replacement");

    assert_eq!(
        repl.damage_modification,
        Some(DamageModification::Minus { value: 1 })
    );
    assert_eq!(
        repl.damage_target_filter,
        Some(DamageTargetFilter::CreatureOnly {
            controller: DamageTargetPlayerScope::Controller,
        }),
        "CR 109.5: 'a creature you control' must carry Controller scope, not broad Any"
    );
}

/// CR 109.5 + CR 614.1a + CR 120.3e: In combat, P0's creature has damage reduced by 1,
/// but P1's creature takes full damage.
#[test]
fn lashknife_barrier_combat_reduces_own_creature_damage_not_opponents() {
    let repl = parse_lashknife_barrier_replacement();

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // P0 controls Lashknife Barrier
    scenario
        .add_creature(P0, "Lashknife Barrier", 0, 1)
        .with_replacement_definition(repl);

    // P0 controls a 2/2 creature; P1 controls a 2/2 creature
    let p0_creature = scenario.add_creature(P0, "Ally Creature", 2, 2).id();
    let p1_creature = scenario.add_creature(P1, "Enemy Creature", 2, 2).id();

    let mut runner = scenario.build();
    run_combat(
        &mut runner,
        vec![p0_creature],
        vec![(p1_creature, p0_creature)],
    );

    // P0's creature received 2 damage from P1's creature, reduced by 1 -> 1 marked damage (survives on battlefield)
    let p0_obj = runner.state().objects.get(&p0_creature).unwrap();
    assert_eq!(
        p0_obj.zone,
        Zone::Battlefield,
        "P0's creature survives with reduced damage"
    );
    assert_eq!(
        p0_obj.damage_marked, 1,
        "CR 614.1a: P0's creature damage must be reduced from 2 to 1"
    );

    // P1's creature received 2 damage from P0's creature -> NOT reduced (full 2 damage)
    // A 2/2 taking 2 damage has lethal damage marked and dies to state-based actions.
    let p1_obj = runner.state().objects.get(&p1_creature).unwrap();
    assert_eq!(
        p1_obj.zone,
        Zone::Graveyard,
        "CR 109.5 + CR 120.3e: P1's creature must take full lethal 2 damage and die"
    );
}

/// CR 109.5 + CR 614.1a + CR 120.3e: Non-combat spell damage is reduced for P0's creature
/// but unaffected for P1's creature.
#[test]
fn lashknife_barrier_spell_damage_reduces_own_not_opponents() {
    let repl = parse_lashknife_barrier_replacement();

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    scenario
        .add_creature(P0, "Lashknife Barrier", 0, 1)
        .with_replacement_definition(repl);

    let p0_creature = scenario.add_creature(P0, "Defender", 3, 5).id();
    let p1_creature = scenario.add_creature(P1, "Attacker", 3, 5).id();

    let burn_p0 = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Burn P0 Creature",
            true,
            "Burn P0 Creature deals 3 damage to target creature.",
        )
        .id();
    let burn_p1 = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Burn P1 Creature",
            true,
            "Burn P1 Creature deals 3 damage to target creature.",
        )
        .id();

    let mut runner = scenario.build();

    // Cast burn at P0's creature
    runner.cast(burn_p0).target_object(p0_creature).resolve();

    let p0_marked = runner
        .state()
        .objects
        .get(&p0_creature)
        .unwrap()
        .damage_marked;
    assert_eq!(
        p0_marked, 2,
        "CR 614.1a: 3 damage to P0's creature must be reduced minus 1 to 2"
    );

    // Cast burn at P1's creature
    runner.cast(burn_p1).target_object(p1_creature).resolve();

    let p1_marked = runner
        .state()
        .objects
        .get(&p1_creature)
        .unwrap()
        .damage_marked;
    assert_eq!(
        p1_marked, 3,
        "CR 109.5: 3 damage to P1's creature must NOT be reduced (remains 3)"
    );
}

/// CR 109.5 + CR 614.1a: Lashknife Barrier only protects creatures you control,
/// so damage to players is not reduced.
#[test]
fn lashknife_barrier_does_not_reduce_player_damage() {
    let repl = parse_lashknife_barrier_replacement();

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    scenario
        .add_creature(P0, "Lashknife Barrier", 0, 1)
        .with_replacement_definition(repl);

    let burn_player = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Burn Player",
            true,
            "Burn Player deals 3 damage to target player.",
        )
        .id();

    let mut runner = scenario.build();

    runner.cast(burn_player).target_player(P0).resolve();

    assert_eq!(
        runner.life(P0),
        17,
        "CR 614.1a: 3 damage to player P0 is NOT reduced (20 -> 17)"
    );
}
