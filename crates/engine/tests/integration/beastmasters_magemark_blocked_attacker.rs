//! Beastmaster's Magemark (verbatim Oracle text): "Enchant creature.
//! Creatures you control that are enchanted get +1/+1. Whenever a creature
//! you control that's enchanted becomes blocked, it gets +1/+1 until end of
//! turn for each creature blocking it."
//!
//! CR 608.2c: "it" is the blocked attacker — bound through the seeded event
//! context before the attachment fallback, so an Aura's host never steals a
//! block anaphor. The pump and the blocker count both consume that binding.
//! CR 611.3a: the static ("Creatures you control that are enchanted get
//! +1/+1") applies live, so the printed Rancor-enchanted Bears start at 5/3
//! before the trigger resolves.
//!
//! Printed cards throughout: P1's Wall of Wood, P0's Grizzly Bears (both
//! real fixture cards), Magemark on the Wall (full text), Rancor on the
//! Bears (verbatim text) instead of a synthetic marker Aura.
//!
//! Revert guard: with the host fallback winning the seed, the pump lands on
//! the Wall (1/4) while the count reads the Bears' blocker (1) — the Bears
//! stay 5/3 and the Wall changes, flipping both assertions below.

use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

const MAGEMARK_ORACLE: &str = "Enchant creature\nCreatures you control that are enchanted get +1/+1.\nWhenever a creature you control that's enchanted becomes blocked, it gets +1/+1 until end of turn for each creature blocking it.";
const RANCOR_ORACLE: &str = "Enchant creature\nEnchanted creature gets +2/+0 and has trample.\nWhen this Aura is put into a graveyard from the battlefield, return it to its owner's hand.";

fn sync_layers(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.layers_dirty.mark_full();
    engine::game::layers::evaluate_layers(state);
}

fn power(runner: &GameRunner, id: ObjectId) -> i32 {
    runner.state().objects[&id]
        .power(Reader::Outside)
        .expect("a creature has power")
}

fn toughness(runner: &GameRunner, id: ObjectId) -> i32 {
    runner.state().objects[&id]
        .toughness(Reader::Outside)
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
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Printed cards: P1's Wall of Wood, P0's Grizzly Bears. Magemark (P0's
    // Aura, full Oracle text) hangs on the Wall; verbatim Rancor marks the
    // Bears enchanted so the trigger fires when they become blocked.
    let wall = scenario.add_real_card(P1, "Wall of Wood", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let magemark =
        aura_on_battlefield(&mut scenario, P0, "Beastmaster's Magemark", MAGEMARK_ORACLE);
    let rancor = aura_on_battlefield(&mut scenario, P0, "Rancor", RANCOR_ORACLE);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    attach(&mut runner, magemark, wall);
    attach(&mut runner, rancor, bears);
    sync_layers(&mut runner);

    // Rancor (+2/+0) and Magemark's live static (+1/+1 on P0's enchanted
    // Bears) apply before combat; the P1-controlled Wall gets nothing.
    assert_eq!(power(&runner, bears), 5, "Rancor plus the live static");
    assert_eq!(toughness(&runner, bears), 3, "Rancor plus the live static");
    assert_eq!(power(&runner, wall), 0, "host power unchanged");
    assert_eq!(toughness(&runner, wall), 3, "host toughness unchanged");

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
    sync_layers(&mut runner);

    // One blocker (the Wall) on the Bears: the BEARS get exactly +1/+1
    // (5/3 -> 6/4), the host Wall is untouched.
    assert_eq!(power(&runner, bears), 6, "blocked attacker pumped");
    assert_eq!(toughness(&runner, bears), 4, "blocked attacker pumped");
    assert_eq!(power(&runner, wall), 0, "host power unchanged");
    assert_eq!(toughness(&runner, wall), 3, "host toughness unchanged");
}
