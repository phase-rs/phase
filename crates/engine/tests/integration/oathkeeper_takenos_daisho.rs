//! Oathkeeper, Takeno's Daisho — "Equipped creature gets +3/+1. Whenever
//! equipped creature dies, return that card to the battlefield under your
//! control if it's a Samurai card. When Oathkeeper is put into a graveyard from
//! the battlefield, exile equipped creature. Equip {2}" (CR 608.2c + CR 400.7e).
//!
//! These tests drive the dies trigger through public combat and the real
//! zone-change and trigger pipeline: the equipped creature attacks into a
//! lethal vanilla blocker, the death queues the Oathkeeper trigger (observed
//! on the stack), and then a Samurai returns to the battlefield under the
//! Equipment's controller while a non-Samurai stays in the graveyard.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const OATHKEEPER: &str = "Equipped creature gets +3/+1.\nWhenever equipped creature dies, return that card to the battlefield under your control if it's a Samurai card.\nWhen Oathkeeper is put into a graveyard from the battlefield, exile equipped creature.\nEquip {2}";

struct OathBoard {
    creature: ObjectId,
    equip: ObjectId,
    blocker: ObjectId,
}

fn setup(is_samurai: bool) -> (GameRunner, OathBoard) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut equip =
        scenario.add_artifact_from_oracle(P0, "Oathkeeper, Takeno's Daisho", OATHKEEPER);
    equip.with_subtypes(vec!["Equipment"]);
    let equip_id = equip.id();
    let creature_id = if is_samurai {
        let mut c = scenario.add_creature(P0, "Devoted Retainer", 1, 1);
        c.with_subtypes(vec!["Human", "Samurai"]);
        c.id()
    } else {
        let mut c = scenario.add_creature(P0, "Grizzly Bears", 2, 2);
        c.with_subtypes(vec!["Bear"]);
        c.id()
    };
    // Lethal vanilla blocker: 2/2 kills the 4/2 equipped Retainer, 3/3 kills
    // the 5/3 equipped Bear (mutual destruction is acceptable).
    let blocker = if is_samurai {
        scenario.add_vanilla(P1, 2, 2)
    } else {
        scenario.add_vanilla(P1, 3, 3)
    };
    let mut runner = scenario.build();
    let state = runner.state_mut();
    if let Some(obj) = state.objects.get_mut(&equip_id) {
        if !obj.card_types.core_types.contains(&CoreType::Artifact) {
            obj.card_types.core_types.push(CoreType::Artifact);
        }
        obj.attached_to = Some(engine::game::game_object::AttachTarget::Object(creature_id));
        obj.base_card_types = obj.card_types.clone();
    }
    if let Some(obj) = state.objects.get_mut(&creature_id) {
        obj.attachments.push(equip_id);
    }
    (
        runner,
        OathBoard {
            creature: creature_id,
            equip: equip_id,
            blocker,
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Spell,
    Activated,
    Triggered,
    Other,
}

/// The stack, bottom to top, as (kind, source, controller).
fn stack(r: &GameRunner) -> Vec<(Kind, ObjectId, PlayerId)> {
    r.state()
        .stack
        .iter()
        .map(|entry| {
            let kind = match &entry.kind {
                StackEntryKind::Spell { .. } => Kind::Spell,
                StackEntryKind::ActivatedAbility { .. } => Kind::Activated,
                StackEntryKind::TriggeredAbility { .. } => Kind::Triggered,
                _ => Kind::Other,
            };
            (kind, entry.source_id, entry.controller)
        })
        .collect()
}

fn stack_triggers_from(r: &GameRunner, source: ObjectId) -> usize {
    stack(r)
        .iter()
        .filter(|(kind, src, _)| *kind == Kind::Triggered && *src == source)
        .count()
}

/// Kill the equipped creature in public combat (CR 508.1 attack, CR 509.1
/// block, CR 510.2 damage) and drive to quiescence, returning the most
/// Oathkeeper triggers ever simultaneously observed on the stack (CR 603.3).
///
/// The watch loop drives THROUGH the damage step itself: calling the settling
/// `combat_damage` helper first would resolve the trigger behind the watch's
/// back and the observation would be vacuous.
fn kill_creature_in_combat(runner: &mut GameRunner, board: &OathBoard) -> usize {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(board.creature, AttackTarget::Player(P1))])
        .expect("equipped creature attacks");
    let mut blocked = false;
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .declare_blockers(&[(board.blocker, board.creature)])
                    .expect("vanilla blocks the equipped creature");
                blocked = true;
                break;
            }
            other => panic!("unexpected combat pause, got {other:?}"),
        }
    }
    assert!(blocked, "never reached the declare blockers step");
    let mut max_triggers = 0;
    let mut saw_death = false;
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.pass_both_players(),
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected resolution pause, got {other:?}"),
        }
        max_triggers = max_triggers.max(stack_triggers_from(runner, board.equip));
        saw_death |= runner.state().objects[&board.creature].zone == Zone::Graveyard;
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && saw_death
        {
            return max_triggers;
        }
    }
    panic!("trigger never resolved");
}

fn assert_quiescent(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

#[test]
fn oathkeeper_returns_equipped_samurai_when_it_dies() {
    let (mut runner, board) = setup(true);
    let max_triggers = kill_creature_in_combat(&mut runner, &board);

    assert!(
        max_triggers >= 1,
        "the combat death queues the Oathkeeper trigger onto the stack"
    );
    assert_eq!(
        runner.state().objects[&board.creature].zone,
        Zone::Battlefield,
        "equipped Samurai returns to the battlefield when it dies; state waiting_for={:?}, log={:?}",
        runner.state().waiting_for,
        runner
            .state()
            .objects
            .values()
            .find(|o| o.name.contains("Oathkeeper"))
            .map(|o| &o.trigger_definitions)
    );
    assert_eq!(
        runner.state().objects[&board.creature].controller,
        P0,
        "returns under Oathkeeper's controller"
    );
    assert_quiescent(&runner);
}

#[test]
fn oathkeeper_leaves_equipped_non_samurai_in_graveyard() {
    let (mut runner, board) = setup(false);
    let max_triggers = kill_creature_in_combat(&mut runner, &board);

    assert_eq!(
        runner.state().objects[&board.creature].zone,
        Zone::Graveyard,
        "the Bear died in combat (it started on the battlefield)"
    );
    assert!(
        max_triggers >= 1,
        "the combat death fires the Oathkeeper trigger; resolution filters the non-Samurai"
    );
    assert!(
        !runner.state().objects[&board.equip]
            .trigger_definitions
            .is_empty(),
        "the Oathkeeper trigger existed to be filtered"
    );
    assert_eq!(
        runner.state().objects[&board.creature].zone,
        Zone::Graveyard,
        "non-Samurai stays in the graveyard"
    );
    assert_quiescent(&runner);
}
