//! CR 611.2c + CR 509.1b + CR 702.11b: Glaring Spotlight — "{3}, Sacrifice
//! this artifact: Creatures you control gain hexproof until end of turn and
//! can't be blocked this turn." One broadcast definition holds both the
//! hexproof grant (characteristic-changing, CR 611.2c first sentence: fixed at
//! resolution) and bare evasion (rules-modifying, CR 611.2c second sentence:
//! live population). 2013-01-24 ruling: "Creatures that come under your control
//! after Glaring Spotlight's last ability resolves won't have hexproof but they
//! can't be blocked that turn."
//!
//! The bears (present at resolution) gain both halves; a Raging Goblin cast
//! afterward can't be blocked but CAN be targeted by an opponent's Lightning
//! Bolt, proven through a real cast to the production `TargetSelection` prompt.
//! All three attackers connect for 6 while a wall that could block sits idle.
//! REVERT-FAIL: without the live/fixed split the later goblin gains hexproof,
//! so the bolt-legality split (goblin legal, bears illegal) fails.

use super::rules::{GameScenario, Phase, P0, P1};
use engine::game::combat::{has_cant_be_blocked_static, AttackTarget};
use engine::game::keywords::has_keyword;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::zones::Zone;

/// Glaring Spotlight — verbatim Oracle text (Scryfall).
const GLARING_SPOTLIGHT: &str = concat!(
    "Creatures your opponents control with hexproof can be the targets of spells and abilities ",
    "you control as though they didn't have hexproof.\n",
    "{3}, Sacrifice this artifact: Creatures you control gain hexproof until end of turn and ",
    "can't be blocked this turn.",
);

/// Raging Goblin — verbatim Oracle text (Scryfall): a 1/1 for {R} with haste,
/// so it can attack the turn it is played after the activation resolves.
const RAGING_GOBLIN: &str = "Haste";

/// Lightning Bolt — verbatim Oracle text (Scryfall).
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

fn mana_pool(units: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    units
        .iter()
        .flat_map(|(ty, n)| (0..*n).map(|_| ManaUnit::new(*ty, ObjectId(0), false, vec![])))
        .collect()
}

#[test]
fn glaring_spotlight_later_creature_unblockable_but_targetable() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    // Reach-guard: a blocker exists, so skipping DeclareBlockers proves every
    // attacker is unblockable rather than proving no blocker exists.
    let _wall = scenario.add_creature(P1, "Wall of Omens", 0, 4).id();
    let spotlight = scenario
        .add_artifact_from_oracle(P0, "Glaring Spotlight", GLARING_SPOTLIGHT)
        .id();
    let goblin = scenario
        .add_creature_to_hand_from_oracle(P0, "Raging Goblin", 1, 1, RAGING_GOBLIN)
        .id();
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P1, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::zero())
        .id();
    // {3} for the activation plus {R} for the goblin, all from the pool.
    scenario.with_mana_pool(
        P0,
        mana_pool(&[(ManaType::Colorless, 3), (ManaType::Red, 1)]),
    );
    let mut runner = scenario.build();

    // Activate through the real pipeline; the sacrifice cost sends the
    // Spotlight to the graveyard (CR 701.21a) and the effect resolves.
    runner.activate(spotlight, 0).resolve();
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty(), "the ability must resolve");
    assert_eq!(
        runner.state().objects[&spotlight].zone,
        Zone::Graveyard,
        "the sacrificed Spotlight leaves the battlefield"
    );

    // The creature already there has both effects (CR 608.2c).
    assert!(
        has_keyword(&runner.state().objects[&bears], &Keyword::Hexproof),
        "the bears gain hexproof"
    );
    assert!(
        has_cant_be_blocked_static(runner.state(), bears),
        "the bears can't be blocked"
    );

    // A creature entering afterward: resolution-time hexproof misses it, live
    // evasion reaches it (CR 611.2c + the printed ruling).
    runner.cast(goblin).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&goblin].zone,
        Zone::Battlefield,
        "the goblin enters"
    );
    assert!(
        !has_keyword(&runner.state().objects[&goblin], &Keyword::Hexproof),
        "the later goblin must NOT have hexproof"
    );
    assert!(
        has_cant_be_blocked_static(runner.state(), goblin),
        "the later goblin can't be blocked"
    );

    // Real targeting attempt: P1's Lightning Bolt through the production cast
    // pipeline. The goblin is legal; the hexproof bears are not (CR 702.11b).
    if runner.state().priority_player != P1 {
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority to P1");
    }
    let card_id = runner.state().objects[&bolt].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the probing bolt (players are always legal targets)");
    let WaitingFor::TargetSelection { target_slots, .. } = &result.waiting_for else {
        panic!("expected TargetSelection, got {:?}", result.waiting_for);
    };
    let legal = target_slots[0].legal_targets.clone();
    assert!(
        legal.contains(&TargetRef::Player(P0)),
        "reach-guard: P0 must be a legal bolt target, got {legal:?}"
    );
    assert!(
        legal.contains(&TargetRef::Object(goblin)),
        "the later goblin must be boltable, got {legal:?}"
    );
    assert!(
        !legal.contains(&TargetRef::Object(bears)),
        "the hexproof bears must NOT be boltable, got {legal:?}"
    );
    runner
        .act(GameAction::CancelCast)
        .expect("cancel the probe");
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Hand,
        "the cancelled probe bolt returns to hand"
    );

    // Combat leg: every P0 attacker is unblockable (CR 509.1b) — the live
    // evasion reaches the goblin too — so the engine skips declaring blockers
    // entirely and all three connect.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bears, AttackTarget::Player(P1)),
            (goblin, AttackTarget::Player(P1)),
            (giant, AttackTarget::Player(P1)),
        ])
        .expect("declare attackers");
    let p1_life_before_blockers = runner.state().players[P1.0 as usize].life;
    let mut saw_declare_blockers = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                saw_declare_blockers = true;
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

    // 2 from the bears + 1 from the goblin + 3 from the giant (CR 510.1b).
    // The life baseline predates the skip loop: combat damage is dealt as a
    // turn-based action on entering the damage step, which the loop passes
    // through when blockers are skipped.
    runner.combat_damage();
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        p1_life_before_blockers - 6,
        "all three unblocked attackers deal their damage"
    );
}
