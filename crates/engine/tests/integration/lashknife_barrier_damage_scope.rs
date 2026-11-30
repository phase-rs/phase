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
//!    `valid_card` scoping to creatures controlled by the replacement's controller
//!    (`TargetFilter::Typed` with `Creature` and `ControllerRef::You`).
//! 2. In combat, damage to a creature controlled by Lashknife Barrier's controller is
//!    reduced by 1; damage to an opponent's creature is unaffected.
//! 3. Non-combat spell damage (Lightning Bolt) to a creature controlled by Lashknife Barrier's
//!    controller is reduced by 1, while spell damage to an opponent's creature is unaffected.
//! 4. Non-combat spell damage to a player is unaffected (the filter is creature-only).
//! 5. Committed repo fixtures carrying `DamageTargetFilter::CreatureOnly` (e.g. Weeping Angel)
//!    continue to deserialize cleanly from the bare-string form.

use engine::database::CardDatabase;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    ControllerRef, DamageModification, DamageTargetFilter, TargetFilter, TypeFilter,
};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use super::rules::run_combat;

const LASHKNIFE_BARRIER_ORACLE: &str = "When this enchantment enters, draw a card.\n\
    If a source would deal damage to a creature you control, it deals that much damage minus 1 to that creature instead.";

const LIGHTNING_BOLT_ORACLE: &str = "Lightning Bolt deals 3 damage to any target.";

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
        repl.damage_target_filter, None,
        "object recipient goes to valid_card, not damage_target_filter"
    );

    let valid_card = repl
        .valid_card
        .as_ref()
        .expect("expected valid_card filter on Lashknife Barrier");
    match valid_card {
        TargetFilter::Typed(tf) => {
            assert!(
                tf.type_filters.contains(&TypeFilter::Creature),
                "recipient must require Creature type"
            );
            assert_eq!(
                tf.controller,
                Some(ControllerRef::You),
                "CR 109.5: 'a creature you control' must carry ControllerRef::You"
            );
        }
        other => panic!("expected Typed valid_card filter, got {other:?}"),
    }
}

/// F1 check: repo-owned Weeping Angel fixture row in w.jsonl uses the bare-string
/// form `"damage_target_filter":"CreatureOnly"`, and must decode cleanly into CardFace.
#[test]
fn weeping_angel_fixture_decodes_cleanly() {
    let db = CardDatabase::from_integration_fixture()
        .expect("committed integration fixture must decode cleanly");
    let weeping_angel = db
        .get_face_by_name("Weeping Angel")
        .expect("weeping angel must exist in integration fixture");

    assert_eq!(
        weeping_angel.replacements[0].damage_target_filter,
        Some(DamageTargetFilter::CreatureOnly),
        "Weeping Angel must retain CreatureOnly damage target filter"
    );

    // Serde roundtrip for the unit variant
    let json = serde_json::to_string(&DamageTargetFilter::CreatureOnly).unwrap();
    assert_eq!(json, r#""CreatureOnly""#);
    assert_eq!(
        serde_json::from_str::<DamageTargetFilter>(&json).unwrap(),
        DamageTargetFilter::CreatureOnly
    );
}

/// CR 109.5 + CR 614.1a + CR 120.3e: In combat, P0's creature has damage reduced by 1,
/// but P1's creature takes full damage.
#[test]
fn lashknife_barrier_combat_reduces_own_creature_damage_not_opponents() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // P0 controls Lashknife Barrier (enchantment parsed from Oracle text)
    scenario.add_enchantment_from_oracle(P0, "Lashknife Barrier", LASHKNIFE_BARRIER_ORACLE);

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
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // P0 controls Lashknife Barrier
    scenario.add_enchantment_from_oracle(P0, "Lashknife Barrier", LASHKNIFE_BARRIER_ORACLE);

    let p0_creature = scenario.add_creature(P0, "Defender", 3, 5).id();
    let p1_creature = scenario.add_creature(P1, "Attacker", 3, 5).id();

    let bolt_p0 = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .id();
    let bolt_p1 = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .id();

    let mut runner = scenario.build();

    // Cast burn at P0's creature
    runner.cast(bolt_p0).target_object(p0_creature).resolve();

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
    runner.cast(bolt_p1).target_object(p1_creature).resolve();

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
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    scenario.add_enchantment_from_oracle(P0, "Lashknife Barrier", LASHKNIFE_BARRIER_ORACLE);

    let bolt_player = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .id();

    let mut runner = scenario.build();

    runner.cast(bolt_player).target_player(P0).resolve();

    assert_eq!(
        runner.life(P0),
        17,
        "CR 614.1a: 3 damage to player P0 is NOT reduced (20 -> 17)"
    );
}

const ISENGARD_UNLEASHED_ORACLE: &str =
    "Damage can't be prevented this turn. If a source you control would deal damage this turn to an opponent or a permanent an opponent controls, it deals triple that damage instead.";

const GOLDNIGHT_CASTIGATOR_ORACLE: &str =
    "Flying, haste\nIf a source would deal damage to this creature, it deals double that damage to this creature instead.\nIf a source would deal damage to you, it deals double that damage to you instead.";

/// CR 614.1a + CR 514.2: Isengard Unleashed triples damage to an opponent or permanent an opponent controls,
/// but damage dealt to the caster is NOT tripled.
#[test]
fn isengard_unleashed_triples_opponent_damage_not_caster() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let isengard = scenario
        .add_spell_to_hand_from_oracle(P0, "Isengard Unleashed", true, ISENGARD_UNLEASHED_ORACLE)
        .id();
    let bolt_opponent = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .id();
    let bolt_caster = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .id();

    let mut runner = scenario.build();

    // Resolve Isengard Unleashed
    runner.cast(isengard).resolve();

    // Bolt to opponent: 3 * 3 = 9 damage
    runner.cast(bolt_opponent).target_player(P1).resolve();
    assert_eq!(
        runner.life(P1),
        11,
        "CR 614.1a: Bolt to opponent must deal triple damage (3 -> 9)"
    );

    // Bolt to caster: unaffected by opponent recipient filter -> deals 3 damage (20 -> 17)
    runner.cast(bolt_caster).target_player(P0).resolve();
    assert_eq!(
        runner.life(P0),
        17,
        "CR 614.1a: Bolt to caster must NOT be tripled (deals 3, not 9)"
    );
}

/// CR 120.3e + CR 614.1a: Goldnight Castigator's self-recipient damage doubler
/// doubles damage dealt to itself.
#[test]
fn goldnight_castigator_doubles_damage_to_itself() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let goldnight = scenario
        .add_creature(P0, "Goldnight Castigator", 4, 9)
        .from_oracle_text_with_keywords(&["Flying", "Haste"], GOLDNIGHT_CASTIGATOR_ORACLE)
        .id();

    let bolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .id();

    let mut runner = scenario.build();

    runner.cast(bolt).target_object(goldnight).resolve();

    let obj = runner.state().objects.get(&goldnight).unwrap();
    assert_eq!(
        obj.damage_marked, 6,
        "CR 120.3e + CR 614.1a: 3 damage from Bolt to Goldnight Castigator is doubled to 6"
    );
}
