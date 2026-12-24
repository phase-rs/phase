//! CR 702.96b + CR 702.96c + CR 611.2c + CR 509.1b: Teleportal — "Target
//! creature you control gets +1/+0 until end of turn and can't be blocked
//! this turn."
//!
//! Overload changes "target" to "each": the pump promotes to `PumpAll` and
//! the inherited evasion rider is re-homed onto the pump's own population
//! (creatures you control) with no target slot. The pump half keeps its
//! resolution-time population (CR 611.2c first sentence: characteristic
//! modification), while the evasion half modifies the rules of the game, so
//! it reaches a hasty creature played after resolution (CR 611.2c second
//! sentence; the printed ruling: creatures controlled when blockers are
//! chosen can't be blocked).
//!
//! Two legs share one board shape. The normal-cast leg proves the wall can
//! block (reach-guard) and that the targeted path is intact; the overload
//! leg proves zero target prompts, the pump on the existing creature, and
//! evasion on both that creature and the later-played goblin — which keeps
//! its original power. Every creature the overload leg attacks with is
//! unblockable, so the engine skips declaring blockers entirely; the graft
//! assertions pin the mechanism and 4 damage lands.
//! REVERT-FAIL: without the overload carry the bears lose their graft (and
//! take a block if one is offered); without the live broadcast population
//! the later goblin loses its graft.

use super::rules::{GameScenario, Phase, P0, P1};
use engine::game::combat::{has_cant_be_blocked_static, AttackTarget};
use engine::game::object_reads::Reader;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};

/// Teleportal — verbatim Oracle text (Scryfall).
const TELEPORTAL: &str = concat!(
    "Target creature you control gets +1/+0 until end of turn and can't be blocked this turn.\n",
    "Overload {3}{U}{R} (You may cast this spell for its overload cost. If you do, change ",
    "\"target\" in its text to \"each.\")",
);

/// Raging Goblin — verbatim Oracle text (Scryfall): a 1/1 for {R} with haste,
/// so it can attack the turn it is played after the overload resolves.
const RAGING_GOBLIN: &str = "Haste";

fn mana_pool(units: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    units
        .iter()
        .flat_map(|(ty, n)| (0..*n).map(|_| ManaUnit::new(*ty, ObjectId(0), false, vec![])))
        .collect()
}

/// Normal-cast leg: Teleportal targeting the bears pumps them and makes them
/// unblockable while the decoy giant stays blockable — the wall blocks the
/// giant, proving the wall (and the DeclareBlockers machinery) works, and 3
/// damage lands from the unblocked bears.
#[test]
fn teleportal_normal_cast_pumps_one_and_wall_blocks_decoy() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let wall = scenario.add_creature(P1, "Wall of Omens", 0, 4).id();
    let teleportal = {
        let mut b = scenario.add_spell_to_hand(P0, "Teleportal", false);
        b.from_oracle_text_with_keywords(&["Overload"], TELEPORTAL);
        b.id()
    };
    let mut runner = scenario.build();

    // Normal cast targeting the bears; the pump + evasion resolve (CR 608.2c).
    runner.cast(teleportal).target_object(bears).resolve();
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty(), "the spell must resolve");
    assert_eq!(
        runner.state().objects[&bears].power(Reader::Outside),
        Some(3),
        "the bears are pumped"
    );

    // Attack with the pumped bears and the decoy giant.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bears, AttackTarget::Player(P1)),
            (giant, AttackTarget::Player(P1)),
        ])
        .expect("declare attackers");
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "expected DeclareBlockers, got {:?}",
        runner.state().waiting_for
    );

    // The evasion half: blocking the bears is illegal (CR 509.1b).
    let blocked = runner.act(GameAction::DeclareBlockers {
        assignments: vec![(wall, bears)],
    });
    assert!(
        blocked.is_err(),
        "blocking an unblockable attacker must be rejected: {blocked:?}"
    );

    // The same wall CAN block the decoy giant.
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(wall, giant)],
        })
        .expect("blocking the decoy giant is legal");

    // 3 combat damage from the unblocked bears (CR 510.1b).
    let outcome = runner.combat_damage();
    outcome.assert_life_delta(P1, -3);
}

/// Overload leg: the overloaded spell prompts for zero targets (CR 702.96b),
/// pumps the creature already controlled, and its evasion reaches both that
/// creature and a hasty goblin played afterward — which keeps its original
/// power (the pump's resolution-time population, CR 611.2c).
#[test]
fn teleportal_overload_pumps_board_and_evasion_reaches_later_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let wall = scenario.add_creature(P1, "Wall of Omens", 0, 4).id();
    let teleportal = {
        let mut b = scenario.add_spell_to_hand(P0, "Teleportal", false);
        b.from_oracle_text_with_keywords(&["Overload"], TELEPORTAL);
        b.id()
    };
    let goblin = scenario
        .add_creature_to_hand_from_oracle(P0, "Raging Goblin", 1, 1, RAGING_GOBLIN)
        .id();
    // Overload {3}{U}{R} plus {R} for the goblin, all from the pool.
    scenario.with_mana_pool(
        P0,
        mana_pool(&[
            (ManaType::Colorless, 3),
            (ManaType::Blue, 1),
            (ManaType::Red, 2),
        ]),
    );
    let mut runner = scenario.build();

    // Cast for the overload cost through the real pipeline.
    let card_id = runner.state().objects[&teleportal].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: teleportal,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast begins");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AlternativeCastChoice { .. }
        ),
        "reach: overload is offered, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: engine::types::actions::AlternativeCastDecision::Alternative,
        })
        .expect("choose overload");

    // CR 702.96b: the overloaded spell prompts for zero targets.
    let mut saw_target_prompt = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                saw_target_prompt = true;
                break;
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("resolve");
            }
            other => panic!("unexpected prompt during overload resolution: {other:?}"),
        }
    }
    assert!(
        !saw_target_prompt,
        "the overloaded spell must prompt for zero targets"
    );
    assert!(runner.state().stack.is_empty(), "the spell must resolve");

    // The pump half lands on the creature already controlled (CR 608.2c).
    assert_eq!(
        runner.state().objects[&bears].power(Reader::Outside),
        Some(3),
        "the bears are pumped"
    );

    // Play the hasty goblin AFTER resolution: it keeps its original power
    // (the pump's resolution-time population) but gains the evasion.
    runner.cast(goblin).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&goblin].zone,
        engine::types::zones::Zone::Battlefield,
        "the goblin enters"
    );
    assert_eq!(
        runner.state().objects[&goblin].power(Reader::Outside),
        Some(1),
        "the later creature keeps its original power"
    );

    // The evasion half reaches both the pumped bears and the later goblin:
    // the combat legality predicate's own bare-evasion check (CR 509.1b).
    assert!(
        has_cant_be_blocked_static(runner.state(), bears),
        "the pumped bears can't be blocked"
    );
    assert!(
        has_cant_be_blocked_static(runner.state(), goblin),
        "the later goblin can't be blocked"
    );

    // Attack with both evasion creatures. Both are unblockable, so the
    // engine skips declaring blockers entirely; if it ever prompts, no
    // assignment is legal.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bears, AttackTarget::Player(P1)),
            (goblin, AttackTarget::Player(P1)),
        ])
        .expect("declare attackers");
    let p1_life_before_blockers = runner.state().players[P1.0 as usize].life;
    let mut saw_declare_blockers = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                saw_declare_blockers = true;
                for attacker in [bears, goblin] {
                    let blocked = runner.act(GameAction::DeclareBlockers {
                        assignments: vec![(wall, attacker)],
                    });
                    assert!(
                        blocked.is_err(),
                        "blocking an unblockable attacker must be rejected: {blocked:?}"
                    );
                }
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("declare no blocks");
                break;
            }
            _ if matches!(
                runner.state().phase,
                Phase::CombatDamage | Phase::EndCombat | Phase::PostCombatMain
            ) =>
            {
                break
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }
    assert!(
        !saw_declare_blockers,
        "with only unblockable attackers the engine skips declaring entirely"
    );

    // 3 from the pumped bears + 1 from the unblocked goblin (CR 510.1b).
    // The life baseline predates the skip loop: combat damage is dealt as a
    // turn-based action on entering the damage step, which the loop passes
    // through when blockers are skipped.
    runner.combat_damage();
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        p1_life_before_blockers - 4,
        "both unblocked attackers deal their damage"
    );
}
