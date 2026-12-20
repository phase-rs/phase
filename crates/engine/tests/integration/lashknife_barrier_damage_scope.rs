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
//!
//! Sibling printed cards whose damage-modification recipient takes the same typed
//! object path (Goldnight Castigator's "this creature", Inquisitor's Flail's
//! "equipped creature") or stays on the player/permanent path with a duration
//! (Isengard Unleashed) are checked against both an in-scope and an out-of-scope
//! recipient.

use engine::database::CardDatabase;
use engine::game::effects::attach::attach_to;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    ControllerRef, DamageModification, DamageTargetFilter, TargetFilter, TargetRef, TypeFilter,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use super::rules::{run_combat, run_combat_and_collect_events};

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
        p0_obj.damage_marked(Reader::Outside),
        1,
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
        .damage_marked(Reader::Outside);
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
        .damage_marked(Reader::Outside);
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

/// Isengard Unleashed (sorcery), verbatim Oracle text.
const ISENGARD_UNLEASHED_ORACLE: &str = "Damage can't be prevented this turn. If a source you control would deal damage this turn to an opponent or a permanent an opponent controls, it deals triple that damage instead.\n\
    Flashback {4}{R}{R}{R} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

/// Goldnight Castigator, verbatim Oracle text in printed line order.
const GOLDNIGHT_CASTIGATOR_ORACLE: &str = "Flying, haste\n\
    If a source would deal damage to you, it deals double that damage to you instead.\n\
    If a source would deal damage to this creature, it deals double that damage to this creature instead.";

/// Inquisitor's Flail (Equipment), verbatim Oracle text.
const INQUISITORS_FLAIL_ORACLE: &str = "If equipped creature would deal combat damage, it deals double that damage instead.\n\
    If another creature would deal combat damage to equipped creature, it deals double that damage to equipped creature instead.\n\
    Equip {2}";

/// Damage amounts the `DamageDealt` events in `events` report for `target`.
fn damage_dealt_to(events: &[GameEvent], target: TargetRef) -> Vec<u32> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                target: dealt_to,
                amount,
                ..
            } if *dealt_to == target => Some(*amount),
            _ => None,
        })
        .collect()
}

/// Pass priority (declaring no attackers or blockers) until `done` holds.
fn pass_until(runner: &mut GameRunner, done: impl Fn(&GameRunner) -> bool) {
    for _ in 0..300 {
        if done(runner) {
            return;
        }
        let action = match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            _ => GameAction::PassPriority,
        };
        runner
            .act(action)
            .expect("an empty attack or block declaration or a priority pass is legal");
    }
    panic!("the awaited game state was never reached");
}

/// CR 307.1 + CR 614.1a + CR 514.2: Isengard Unleashed, cast as the printed sorcery,
/// triples damage its caster's sources deal to an opponent during the turn, leaves
/// damage to the caster unchanged, and stops tripling once the turn's cleanup step
/// ends its "this turn" effect.
#[test]
fn isengard_unleashed_triples_opponent_damage_this_turn_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["P0 Draw 1", "P0 Draw 2"]);
    scenario.with_library_top(P1, &["P1 Draw 1", "P1 Draw 2"]);

    let isengard = scenario
        .add_spell_to_hand_from_oracle(P0, "Isengard Unleashed", false, ISENGARD_UNLEASHED_ORACLE)
        .id();
    let bolt_opponent = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .id();
    let bolt_caster = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .id();
    let bolt_next_turn = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .id();

    let mut runner = scenario.build();
    let start_turn = runner.state().turn_number;

    // CR 307.1: a sorcery, cast in its controller's main phase with an empty stack.
    runner.cast(isengard).resolve();

    runner.cast(bolt_opponent).target_player(P1).resolve();
    assert_eq!(
        runner.life(P1),
        11,
        "CR 614.1a: a Bolt to the opponent this turn is tripled (3 -> 9)"
    );

    runner.cast(bolt_caster).target_player(P0).resolve();
    assert_eq!(
        runner.life(P0),
        17,
        "CR 614.1a: a Bolt to the caster is outside the printed recipient (deals 3)"
    );

    // CR 514.2: the cleanup step ends "this turn" effects. Advance to the
    // caster's next main phase and Bolt the opponent again.
    pass_until(&mut runner, |runner| {
        let state = runner.state();
        state.turn_number == start_turn + 2
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
    });
    runner.cast(bolt_next_turn).target_player(P1).resolve();
    assert_eq!(
        runner.life(P1),
        8,
        "CR 514.2: the tripler ended at cleanup, so a later Bolt deals 3 (11 -> 8)"
    );
}

/// CR 120.3e + CR 614.1a: Goldnight Castigator doubles damage dealt to itself and
/// leaves damage to another creature unchanged.
#[test]
fn goldnight_castigator_doubles_damage_to_itself_not_other_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let goldnight = scenario
        .add_creature(P0, "Goldnight Castigator", 4, 9)
        .from_oracle_text_with_keywords(&["Flying", "Haste"], GOLDNIGHT_CASTIGATOR_ORACLE)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();

    let bolt_goldnight = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .id();
    let bolt_bears = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .id();

    let mut runner = scenario.build();

    runner
        .cast(bolt_goldnight)
        .target_object(goldnight)
        .resolve();
    assert_eq!(
        runner.state().objects[&goldnight].damage_marked(Reader::Outside),
        6,
        "CR 120.3e + CR 614.1a: 3 damage to Goldnight Castigator is doubled to 6"
    );

    let outcome = runner.cast(bolt_bears).target_object(bears).resolve();
    assert_eq!(
        damage_dealt_to(outcome.events(), TargetRef::Object(bears)),
        vec![3],
        "CR 614.1a: damage to another creature is outside the printed recipient (deals 3)"
    );
}

/// CR 301.5f + CR 614.1a + CR 510.2: Inquisitor's Flail doubles combat damage that
/// another creature deals to the equipped creature and leaves combat damage to an
/// unequipped creature unchanged.
#[test]
fn inquisitors_flail_doubles_combat_damage_to_equipped_creature_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let flail = scenario
        .add_artifact_from_oracle(P0, "Inquisitor's Flail", INQUISITORS_FLAIL_ORACLE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let equipped = scenario.add_creature(P0, "Equipped Attacker", 1, 9).id();
    let unequipped = scenario.add_creature(P0, "Unequipped Attacker", 1, 9).id();
    let blocks_equipped = scenario.add_creature(P1, "Equipped Blocker", 2, 9).id();
    let blocks_unequipped = scenario.add_creature(P1, "Unequipped Blocker", 2, 9).id();

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), flail, equipped);

    let events = run_combat_and_collect_events(
        &mut runner,
        vec![equipped, unequipped],
        vec![(blocks_equipped, equipped), (blocks_unequipped, unequipped)],
    );

    assert_eq!(
        damage_dealt_to(&events, TargetRef::Object(equipped)),
        vec![4],
        "CR 301.5f + CR 614.1a: another creature's 2 combat damage to the equipped creature is doubled to 4"
    );
    assert_eq!(
        damage_dealt_to(&events, TargetRef::Object(unequipped)),
        vec![2],
        "CR 614.1a: combat damage to an unequipped creature is outside the printed recipient (deals 2)"
    );
    assert_eq!(
        damage_dealt_to(&events, TargetRef::Object(blocks_equipped)),
        vec![2],
        "CR 614.1a: the equipped creature's own 1 combat damage is doubled to 2"
    );
    assert_eq!(
        damage_dealt_to(&events, TargetRef::Object(blocks_unequipped)),
        vec![1],
        "CR 614.1a: an unequipped creature's combat damage is not doubled (deals 1)"
    );
}
