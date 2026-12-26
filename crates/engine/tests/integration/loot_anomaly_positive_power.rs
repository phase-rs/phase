//! Reality Fracture runtime coverage for Loot, the Anomaly and the
//! "assigns combat damage as though its power were positive" class.
//!
//! Verbatim Oracle texts:
//! > Loot, the Anomaly: If Loot's power is negative, he assigns combat damage as
//! > though his power were positive.
//! > Threshold — Sacrifice another creature or planeswalker: Loot gets -2/-0
//! > until end of turn. Activate only if there are seven or more cards in your
//! > graveyard.
//! >
//! > Zimone the Calculating: Zimone assigns combat damage as though her power
//! > were positive.
//! > Whenever one or more cards are put into your graveyard from your library,
//! > Zimone becomes prepared.
//! >
//! > Doran, the Siege Tower: Each creature assigns combat damage equal to its
//! > toughness rather than its power.
//!
//! CR 510.1a makes a creature assign combat damage equal to its power, and a
//! creature that would assign 0 or less assigns none. These cards' own text
//! overrides that rule (CR 101.1). Loot and Zimone
//! use the magnitude of their negative power for combat damage: Loot (-2/4)
//! assigns 2 and Zimone (-1/4) assigns 1, without changing their power. Per the
//! 2026-08-21 Loot ruling, toughness-based assignment takes precedence when
//! another effect says to use toughness.

use engine::game::combat::AttackTarget;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{ContinuousModification, DamageAssignmentBasis};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const LOOT_ORACLE: &str = "If Loot's power is negative, he assigns combat damage as though his power were positive.\n\
Threshold \u{2014} Sacrifice another creature or planeswalker: Loot gets -2/-0 until end of turn. Activate only if there are seven or more cards in your graveyard.";

const ZIMONE_ORACLE: &str = "Zimone assigns combat damage as though her power were positive.\n\
Whenever one or more cards are put into your graveyard from your library, Zimone becomes prepared.";

const DORAN_ORACLE: &str =
    "Each creature assigns combat damage equal to its toughness rather than its power.";

/// CR 510.1a + CR 101.1: negative power assigned as though positive uses its
/// magnitude (Loot 2 + Zimone 1 = 3) and does not modify the printed power.
#[test]
fn negative_power_assigns_positive_magnitude_in_combat() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let loot = scenario
        .add_creature_from_oracle(P0, "Loot, the Anomaly", -2, 4, LOOT_ORACLE)
        .id();
    let zimone = scenario
        .add_creature_from_oracle(P0, "Zimone the Calculating", -1, 4, ZIMONE_ORACLE)
        .id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (loot, AttackTarget::Player(P1)),
            (zimone, AttackTarget::Player(P1)),
        ])
        .expect("both negative-power creatures attack");
    let outcome = runner.combat_damage();

    outcome.assert_life_delta(P1, -3);
    let object = &runner.state().objects[&loot];
    assert_eq!(
        object.damage_assignment_basis,
        Some(DamageAssignmentBasis::PositivePower),
        "Loot's static rule modification must be active"
    );
    assert_eq!(
        object.power(Reader::Outside),
        Some(-2),
        "the rule changes only assigned combat damage, not power"
    );
    assert_eq!(
        runner.state().objects[&zimone].power(Reader::Outside),
        Some(-1),
        "Zimone's power remains negative"
    );
}

/// CR 510.1a + CR 101.1: a toughness-assignment effect (Doran) takes
/// precedence over positive-power assignment, matching Loot's printed ruling.
#[test]
fn toughness_assignment_takes_precedence_over_positive_power() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Doran, the Siege Tower", 0, 5, DORAN_ORACLE)
        .id();
    let loot = scenario
        .add_creature_from_oracle(P0, "Loot, the Anomaly", -2, 4, LOOT_ORACLE)
        .id();
    let zimone = scenario
        .add_creature_from_oracle(P0, "Zimone the Calculating", -1, 4, ZIMONE_ORACLE)
        .id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (loot, AttackTarget::Player(P1)),
            (zimone, AttackTarget::Player(P1)),
        ])
        .expect("Loot and Zimone attack");
    let outcome = runner.combat_damage();

    outcome.assert_life_delta(P1, -8);
    assert_eq!(
        runner.state().objects[&loot].damage_assignment_basis,
        Some(DamageAssignmentBasis::Toughness),
        "Doran's toughness basis wins when both rules apply (Loot ruling 2026-08-21)"
    );
    assert_eq!(
        runner.state().objects[&zimone].damage_assignment_basis,
        Some(DamageAssignmentBasis::Toughness),
        "Doran's toughness basis also wins over Zimone's positive-power rule"
    );
}

fn add_graveyard_filler(scenario: &mut GameScenario, count: usize) {
    let names: Vec<String> = (0..count).map(|index| format!("Filler {index}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    scenario.with_graveyard(P0, &refs);
}

fn loot_threshold_index(runner: &GameRunner, loot: ObjectId) -> usize {
    runner.state().objects[&loot]
        .abilities
        .iter()
        .position(|ability| {
            ability.description.as_deref().is_some_and(|description| {
                description
                    .to_ascii_lowercase()
                    .contains("sacrifice another creature or planeswalker")
            })
        })
        .expect("Loot's Threshold activated ability must be present")
}

fn activate_loot_threshold(runner: &mut GameRunner, loot: ObjectId, victim: ObjectId) {
    let ability_index = loot_threshold_index(runner, loot);
    runner
        .act(GameAction::ActivateAbility {
            source_id: loot,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("seven-card graveyard must satisfy Threshold");
    match runner.state().waiting_for.clone() {
        WaitingFor::PayCost {
            kind: PayCostKind::Sacrifice,
            choices,
            ..
        } => {
            assert!(
                choices.contains(&victim),
                "the chosen permanent must be a legal sacrifice, got {choices:?}"
            );
            assert!(
                !choices.contains(&loot),
                "\"another creature or planeswalker\" cannot sacrifice Loot itself, got {choices:?}"
            );
        }
        other => panic!("expected a sacrifice-cost prompt, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![victim],
        })
        .expect("sacrificing another creature or planeswalker must pay the cost");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "Loot's Threshold ability must resolve"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Loot's Threshold ability is not activatable with only six cards in its
/// controller's graveyard, and a refused activation pays no cost and applies
/// no -2/-0.
#[test]
fn loot_threshold_cannot_activate_with_six_graveyard_cards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_graveyard_filler(&mut scenario, 6);
    let loot = scenario
        .add_creature_from_oracle(P0, "Loot, the Anomaly", -2, 4, LOOT_ORACLE)
        .id();
    let fodder = scenario.add_vanilla(P0, 1, 1);
    let mut runner = scenario.build();

    let ability_index = loot_threshold_index(&runner, loot);
    let result = runner.act(GameAction::ActivateAbility {
        source_id: loot,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        result.is_err(),
        "Threshold must reject activation with six cards in the graveyard"
    );
    assert_eq!(
        runner.state().objects[&fodder].zone,
        Zone::Battlefield,
        "a refused activation must not sacrifice the cost permanent"
    );
    assert_eq!(
        runner.state().objects[&loot].power(Reader::Outside),
        Some(-2),
        "a refused activation must not apply Loot's -2/-0"
    );
    assert!(
        runner.state().stack.is_empty(),
        "a refused activation must not put an ability on the stack"
    );
}

/// CR 510.1a + CR 101.1: with seven cards in the graveyard, sacrificing
/// another creature activates Threshold and makes Loot a -4/4. As a blocker,
/// Loot assigns exactly 4 combat damage (the positive magnitude of -4) to a
/// 3/5 attacker and survives its 3 damage.
#[test]
fn loot_threshold_sacrifices_creature_and_assigns_four_while_blocking() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_graveyard_filler(&mut scenario, 7);
    let loot = scenario
        .add_creature_from_oracle(P0, "Loot, the Anomaly", -2, 4, LOOT_ORACLE)
        .id();
    let fodder = scenario.add_vanilla(P0, 1, 1);
    let attacker = scenario.add_creature(P1, "Thraben Purebloods", 3, 5).id();
    let mut runner = scenario.build();

    activate_loot_threshold(&mut runner, loot, fodder);
    assert_eq!(
        runner.state().objects[&fodder].zone,
        Zone::Graveyard,
        "the sacrificed creature must move to the graveyard"
    );
    let loot_object = &runner.state().objects[&loot];
    assert_eq!(
        loot_object.power(Reader::Outside),
        Some(-4),
        "Threshold's -2/-0 stacks with Loot's printed -2 power"
    );
    assert_eq!(
        loot_object.toughness(Reader::Outside),
        Some(4),
        "-2/-0 must not change Loot's toughness"
    );
    assert_eq!(
        loot_object.damage_assignment_basis,
        Some(DamageAssignmentBasis::PositivePower),
        "Loot's positive-power assignment rule must be active"
    );

    // Loot blocks on P1's attack.
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P0))])
        .expect("P1's 3/5 attacks");
    for _ in 0..8 {
        if runner.waiting_for_kind() == "DeclareBlockers" {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority into the declare-blockers step");
    }
    assert_eq!(
        runner.waiting_for_kind(),
        "DeclareBlockers",
        "must reach the blocker declaration step"
    );
    runner
        .declare_blockers(&[(loot, attacker)])
        .expect("Loot blocks the 3/5 attacker");

    let outcome = runner.combat_damage();
    assert_eq!(
        runner.state().objects[&attacker].damage_marked(Reader::Outside),
        4,
        "Loot must deal exactly 4 combat damage to the creature it blocks"
    );
    assert_eq!(
        outcome.zone_of(loot),
        Zone::Battlefield,
        "Loot survives the 3/5 attacker's 3 damage"
    );
    assert_eq!(
        runner.state().objects[&loot].damage_marked(Reader::Outside),
        3,
        "the blocked attacker deals its 3 power to Loot"
    );
    assert_eq!(
        outcome.life_delta(P0),
        0,
        "a blocked attacker deals no combat damage to P0"
    );
    assert_eq!(outcome.life_delta(P1), 0);
}

/// CR 510.1a + CR 101.1: the "or planeswalker" half of Loot's Threshold cost
/// is legal; after sacrificing a planeswalker, Loot is -4/4 and an unblocked
/// attack assigns 4 combat damage.
#[test]
fn loot_threshold_sacrifices_planeswalker_and_attacks_for_four() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_graveyard_filler(&mut scenario, 7);
    let loot = scenario
        .add_creature_from_oracle(P0, "Loot, the Anomaly", -2, 4, LOOT_ORACLE)
        .id();
    let walker = scenario
        .add_planeswalker_from_oracle(P0, "Test Planeswalker", "Test", 3, "")
        .id();
    let mut runner = scenario.build();

    activate_loot_threshold(&mut runner, loot, walker);
    assert_eq!(
        runner.state().objects[&walker].zone,
        Zone::Graveyard,
        "the sacrificed planeswalker must move to the graveyard"
    );
    assert_eq!(
        runner.state().objects[&loot].power(Reader::Outside),
        Some(-4),
        "Threshold's -2/-0 makes Loot a -4/4"
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(loot, AttackTarget::Player(P1))])
        .expect("Loot attacks unblocked");
    let outcome = runner.combat_damage();
    outcome.assert_life_delta(P1, -4);
    assert_eq!(
        runner.state().objects[&loot].power(Reader::Outside),
        Some(-4),
        "the rule changes assigned damage, not Loot's power"
    );
}

/// SAVED-GAME MIGRATION (LEGACY_ASSIGN_DAMAGE_FROM_TOUGHNESS_2026Q4): an old
/// save carrying the unit tag `AssignDamageFromToughness` and the old object
/// field `assigns_damage_from_toughness: true` loads as the typed Toughness
/// basis on both the static definition and the object.
#[test]
fn legacy_saved_game_with_toughness_tag_and_bool_loads() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Doran, the Siege Tower", 0, 5, DORAN_ORACLE);
    let attacker = scenario.add_creature(P0, "Attacker", 2, 4).id();
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&attacker].damage_assignment_basis,
        Some(DamageAssignmentBasis::Toughness),
        "precondition: Doran grants the toughness basis"
    );

    let json = serde_json::to_string(runner.state()).expect("state serializes");
    let current_tag = r#"{"type":"AssignDamageFrom","basis":"Toughness"}"#;
    let legacy_tag = r#"{"type":"AssignDamageFromToughness"}"#;
    assert!(
        json.matches(current_tag).count() >= 1,
        "precondition: state serializes Doran's modification with the typed tag"
    );
    let legacy_json = json.replace(current_tag, legacy_tag).replace(
        r#""damage_assignment_basis":"Toughness""#,
        r#""assigns_damage_from_toughness":true"#,
    );
    assert!(legacy_json.contains(r#""type":"AssignDamageFromToughness""#));
    assert!(!legacy_json.contains("damage_assignment_basis"));

    let loaded: GameState = serde_json::from_str(&legacy_json).expect("legacy save loads");
    assert_eq!(
        loaded.objects[&attacker].damage_assignment_basis,
        Some(DamageAssignmentBasis::Toughness),
        "the legacy object bool must load as the typed Toughness basis"
    );
    assert!(
        loaded.objects.values().any(|object| {
            object.static_definitions.iter_all().any(|definition| {
                definition
                    .modifications
                    .contains(&ContinuousModification::AssignDamageFrom {
                        basis: DamageAssignmentBasis::Toughness,
                    })
            })
        }),
        "the legacy AssignDamageFromToughness tag must load as the typed basis"
    );
}
