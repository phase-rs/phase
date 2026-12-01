//! Beastmaster's Magemark: "Enchant creature. Whenever a creature you control
//! that's enchanted becomes blocked, it gets +1/+1 until end of turn for each
//! creature blocking it."
//!
//! CR 608.2c: "it" is the blocked attacker — bound through the seeded event
//! context before the attachment fallback, so an Aura's host never steals a
//! block anaphor. The pump and the blocker count both consume that binding.
//!
//! Revert guard: with the host fallback winning the seed, the pump lands on
//! the Wall (1/4) while the count reads the Bears' blocker (1) — the Bears
//! stay 2/2 and the Wall changes, flipping both assertions below.

use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::ObjectId;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

const MAGEMARK_ORACLE: &str = "Enchant creature\nWhenever a creature you control that's enchanted becomes blocked, it gets +1/+1 until end of turn for each creature blocking it.";

fn power(runner: &GameRunner, id: ObjectId) -> i32 {
    runner.state().objects[&id]
        .power
        .expect("a creature has power")
}

fn toughness(runner: &GameRunner, id: ObjectId) -> i32 {
    runner.state().objects[&id]
        .toughness
        .expect("a creature has toughness")
}

fn aura_on_battlefield(
    sc: &mut GameScenario,
    player: PlayerId,
    name: &str,
    text: &str,
) -> ObjectId {
    sc.add_creature(player, name, 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["enchant"], text)
        .id()
}

fn attach(runner: &mut GameRunner, attachment: ObjectId, host: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&attachment)
        .unwrap()
        .attached_to = Some(AttachTarget::Object(host));
    let host_obj = runner.state_mut().objects.get_mut(&host).unwrap();
    if !host_obj.attachments.contains(&attachment) {
        host_obj.attachments.push(attachment);
    }
    runner.state_mut().layers_dirty.mark_full();
}

#[test]
fn magemark_on_another_creature_pumps_the_blocked_attacker() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Magemark (P0's Aura) hangs on P1's Wall; a dummy Aura marks the Bears
    // enchanted so the trigger fires when they become blocked.
    let wall = scenario.add_creature(P1, "Wall of Wood", 0, 3).id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let magemark =
        aura_on_battlefield(&mut scenario, P0, "Beastmaster's Magemark", MAGEMARK_ORACLE);
    let dummy = aura_on_battlefield(&mut scenario, P0, "Dummy Aura", "Enchant creature");
    let mut runner = scenario.build();
    attach(&mut runner, magemark, wall);
    attach(&mut runner, dummy, bears);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bears, engine::game::combat::AttackTarget::Player(P1))])
        .expect("declare the Bears attacking");
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt before blockers: {other:?}"),
        }
    }
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(wall, bears)],
        })
        .expect("the Wall blocks the Bears");

    // Resolve the Magemark trigger, then assert before combat damage.
    for _ in 0..8 {
        if runner.state().stack.is_empty() {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving the trigger: {other:?}"),
        }
    }
    assert!(
        runner.state().stack.is_empty(),
        "the Magemark trigger resolved"
    );

    // One blocker (the Wall) on the Bears: the BEARS get +1/+1, the host Wall
    // is untouched.
    assert_eq!(power(&runner, bears), 3, "blocked attacker pumped");
    assert_eq!(toughness(&runner, bears), 3, "blocked attacker pumped");
    assert_eq!(power(&runner, wall), 0, "host power unchanged");
    assert_eq!(toughness(&runner, wall), 3, "host toughness unchanged");
}
