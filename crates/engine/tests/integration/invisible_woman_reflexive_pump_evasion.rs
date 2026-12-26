//! CR 603.12 + CR 608.2c + CR 611.2c + CR 509.1b: Invisible Woman —
//! "Whenever you attack, you may pay {R}{G}{W}{U}. When you do, target
//! creature gets +1/+0 until end of turn for each creature you control and
//! can't be blocked this turn."
//!
//! The reflexive "when you do" trigger (CR 603.12) prompts for its own
//! target through the reflexive target-selection path; the pump-compound
//! evasion remainder binds that chosen target (affected ParentTarget). This
//! test drives the full production path — declare attackers, accept the
//! {R}{G}{W}{U} payment, answer the single reflexive target prompt — then
//! proves both halves behaviorally: the pumped creature's power grows by
//! the creature count while the same wall can block a decoy attacker but is
//! rejected from blocking the pumped creature.
//! REVERT-FAIL: with the unbound parse the wall→hero block is accepted, so
//! the rejection assertion fails (and the damage assertion flips with it).

use super::rules::{GameScenario, Phase, P0, P1};
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::TargetRef;

/// Invisible Woman — verbatim Oracle text (Scryfall). No noncreature spell
/// is cast, so the beginning-of-combat trigger's intervening "if" never
/// holds and only the attack trigger fires.
const INVISIBLE_WOMAN: &str = concat!(
    "At the beginning of combat on your turn, if you've cast a noncreature spell this turn, ",
    "create a 0/3 colorless Wall creature token with defender and reach.\n",
    "Whenever you attack, you may pay {R}{G}{W}{U}. When you do, target creature gets +1/+0 ",
    "until end of turn for each creature you control and can't be blocked this turn.",
);

#[test]
fn invisible_woman_reflexive_pumps_and_makes_unblockable() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hero = scenario
        .add_creature_from_oracle(P0, "Invisible Woman", 3, 3, INVISIBLE_WOMAN)
        .id();
    // Decoy attacker: blockable, so the DeclareBlockers prompt opens (with
    // only an unblockable attacker the engine skips declaring entirely).
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let wall = scenario.add_creature(P1, "Wall of Omens", 0, 4).id();
    let mut runner = scenario.build();

    // Attack with the hero and the decoy; the "whenever you attack" trigger fires.
    runner.pass_both_players();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![
                (hero, AttackTarget::Player(P1)),
                (bears, AttackTarget::Player(P1)),
            ],
            bands: vec![],
        })
        .expect("declare attackers");
    // Fund the {R}{G}{W}{U} attack-trigger payment AFTER declaring: CR 106.4
    // empties pools when a phase ends, so any earlier mana would be gone
    // before the trigger resolves (and the payment would auto-decline).
    for ty in [
        ManaType::Red,
        ManaType::Green,
        ManaType::White,
        ManaType::Blue,
    ] {
        runner.state_mut().players[P0.0 as usize]
            .mana_pool
            .add(ManaUnit::new(ty, ObjectId(0), false, vec![]));
    }

    // Resolve the attack trigger: accept the payment, then answer the
    // reflexive's own target prompt (CR 603.12) with the hero.
    let mut target_prompts = 0;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the {R}{G}{W}{U} payment");
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                target_prompts += 1;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(hero)),
                    })
                    .expect("target the hero with the reflexive");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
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
    assert_eq!(
        target_prompts, 1,
        "the reflexive must prompt for exactly one target"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].mana_pool.total(),
        0,
        "accepting must deduct the full {{R}}{{G}}{{W}}{{U}} payment"
    );

    // The pump half: +1/+0 for each creature you control (hero + bears = 2).
    assert_eq!(
        runner.state().objects[&hero].power(Reader::Outside),
        Some(5),
        "the hero is pumped by the creature count"
    );
    assert_eq!(
        runner.state().objects[&hero].toughness(Reader::Outside),
        Some(3),
        "toughness is unchanged"
    );

    // The evasion half: blocking the hero is illegal (CR 509.1b).
    let blocked = runner.act(GameAction::DeclareBlockers {
        assignments: vec![(wall, hero)],
    });
    assert!(
        blocked.is_err(),
        "blocking an unblockable attacker must be rejected: {blocked:?}"
    );

    // Reach-guard: the same wall CAN block the decoy bears, so the rejection
    // above proves evasion rather than an inability to block at all.
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(wall, bears)],
        })
        .expect("blocking the decoy bears is legal");

    // The pumped power half lands as 5 combat damage from the unblocked hero
    // (CR 510.1b); the blocked bears deal none to P1.
    let outcome = runner.combat_damage();
    outcome.assert_life_delta(P1, -5);
}
