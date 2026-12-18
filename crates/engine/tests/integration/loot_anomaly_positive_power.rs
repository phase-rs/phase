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
//! overrides that rule (CR 101.1). They change only
//! the amount of combat damage assigned while power is negative: Loot (-2/4)
//! assigns 2 and Zimone (-1/4) assigns 1, without changing their power. Per the
//! 2026-08-21 Loot ruling, toughness-based assignment takes precedence when
//! another effect says to use toughness.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::phase::Phase;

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
    assert!(
        object.assigns_damage_from_positive_power,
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
    assert!(
        runner.state().objects[&loot].assigns_damage_from_positive_power,
        "Loot's positive-power rule is still active"
    );
    assert!(
        runner.state().objects[&loot].assigns_damage_from_toughness,
        "Doran's toughness rule is active"
    );
}
