//! Issue #8771 — Gisela, Blade of Goldnight cast from the command zone must
//! double the combat damage of the first combat that follows.
//!
//! Oracle text (verified from `client/public/card-data.json`; the card is placed
//! with `add_real_card`, so it carries the real parsed replacements):
//!
//!   Flying, first strike
//!   If a source would deal damage to an opponent or a permanent an opponent
//!   controls, that source deals double that damage to that player or permanent
//!   instead.
//!   If a source would deal damage to you or a permanent you control, prevent
//!   half that damage, rounded up.
//!
//! Clause by clause:
//! - CR 903.8: P0 casts Gisela, its commander, from the command zone for
//!   {4}{R}{W}{W} (no tax on the first cast). It resolves onto the battlefield.
//! - CR 510.2 + CR 120.3a: an unblocked 3/3 deals 3 combat damage to the
//!   opponent, who would lose 3 life.
//! - CR 614.1a: Gisela's first replacement ("instead") applies, because the
//!   damaged player is an opponent of Gisela's controller: 6 damage, 6 life lost.
//!   The prevention clause does not apply (the damage is not dealt to P0 or a
//!   permanent P0 controls).

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(kind, ObjectId(9_999), false, vec![]); count]
}

/// CR 903.8 + CR 614.1a + CR 510.2: after Gisela resolves from the command
/// zone, an unblocked 3/3 attacking the opponent makes them lose 6 life.
#[test]
fn gisela_cast_from_command_zone_doubles_next_combat_damage_to_opponent() {
    let db = shared_card_db().expect("the committed integration card fixture loads");
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let gisela = scenario.add_real_card(P0, "Gisela, Blade of Goldnight", Zone::Hand, db);
    scenario.with_commander(gisela);
    let attacker = scenario.add_creature(P0, "Grizzled Attacker", 3, 3).id();
    let mut pool = mana(ManaType::Red, 1);
    pool.extend(mana(ManaType::White, 6));
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();
    assert_eq!(runner.state().objects[&gisela].zone, Zone::Command);

    // CR 903.8: cast the commander from the command zone and let it resolve.
    let outcome = runner.cast(gisela).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Gisela's cast must settle at Priority, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        runner.state().objects[&gisela].zone,
        Zone::Battlefield,
        "Gisela resolved from the command zone onto the battlefield"
    );
    assert!(runner.state().stack.is_empty());

    // The first combat after the command-zone cast.
    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P0, .. }
        ),
        "expected P0's attack declaration, got {:?}",
        runner.state().waiting_for
    );
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declare the 3/3 attacking P1");
    let p0_before = runner.life(P0);
    let p1_before = runner.life(P1);
    let combat_outcome = runner.combat_damage();

    assert!(
        combat_outcome.state().stack.is_empty(),
        "combat damage finishes with an empty stack"
    );
    assert!(
        matches!(
            combat_outcome.final_waiting_for(),
            WaitingFor::Priority { .. }
        ),
        "combat damage completes at Priority, got {:?}",
        combat_outcome.final_waiting_for()
    );
    assert_eq!(
        runner.life(P1),
        p1_before - 6,
        "CR 614.1a: Gisela doubles the unblocked 3/3's combat damage to the opponent"
    );
    assert_eq!(runner.life(P0), p0_before, "P0 takes no damage");
}
