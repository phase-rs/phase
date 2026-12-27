//! The card **Exile** is named after its own keyword-action verb (CR 701.13a),
//! so card-name normalization must not collapse its leading "Exile" into the
//! self-reference `~` (issue #10945).
//!
//! This drives the reported gameplay through the public pipeline: an attack is
//! declared, Giant Growth resolves on the attacker, and the defender casts
//! Exile on it. Brushstrider is printed 3/1, so gaining 4 life shows that the
//! rider read the toughness it had on the battlefield (CR 608.2h), not its
//! printed one.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const EXILE: &str =
    "Exile target nonwhite attacking creature. You gain life equal to its toughness.";

#[test]
fn exile_card_exiles_the_attacker_and_gains_its_toughness() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let attacker = scenario
        .add_creature(P0, "Brushstrider", 3, 1)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .from_oracle_text_with_keywords(
            &["Vigilance"],
            "Vigilance (Attacking doesn't cause this creature to tap.)",
        )
        .id();
    // Both spells are left free: payment is not what this test is about.
    let growth = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Giant Growth",
            true,
            "Target creature gets +3/+3 until end of turn.",
        )
        .id();
    let exile = scenario
        .add_spell_to_hand_from_oracle(P1, "Exile", true, EXILE)
        .id();

    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("Brushstrider attacks P1");

    let grown = runner.cast(growth).target_object(attacker).resolve();
    assert_eq!(
        grown.state().objects[&attacker].power(Reader::Outside),
        Some(6)
    );
    assert_eq!(
        grown.state().objects[&attacker].toughness(Reader::Outside),
        Some(4)
    );

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to the defender");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));

    let outcome = runner.cast(exile).target_object(attacker).resolve();

    outcome.assert_zone(&[attacker], Zone::Exile);
    outcome.assert_life_delta(P1, 4);
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}
