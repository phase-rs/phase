//! Issue #10255: Ghostway ("Exile each creature you control. Return those cards
//! to the battlefield under their owner's control at the beginning of the next
//! end step.") never returned the exiled creatures. The delayed trigger's
//! `ChangeZoneAll { target: TrackedSetFiltered { id, filter: ParentTarget } }`
//! matched `ParentTarget` against the creating ability's targets, but "each
//! creature you control" is not a target, so it matched nothing. "Those cards"
//! refers to every object in the published tracked set, so a `ParentTarget`
//! member filter with no parent targets must degrade to `Any` and return the
//! whole set (CR 603.7a).

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const GHOSTWAY: &str = "Exile each creature you control.\nReturn those cards to the battlefield under their owner's control at the beginning of the next end step.";

fn ghostway_board(creatures: usize) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [ManaType::Colorless, ManaType::Colorless, ManaType::White]
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .to_vec(),
    );
    let mut bears = Vec::new();
    for _ in 0..creatures {
        bears.push(
            scenario
                .add_creature(P0, "Grizzly Bears", 2, 2)
                .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{1}{G}"))
                .with_subtypes(vec!["Bear"])
                .id(),
        );
    }
    let ghostway = scenario
        .add_spell_to_hand_from_oracle(P0, "Ghostway", false, GHOSTWAY)
        .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{2}{W}"))
        .id();
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    runner.cast(ghostway).resolve();
    for bear in &bears {
        assert_eq!(
            runner.state().objects[bear].zone,
            Zone::Exile,
            "the bear must be exiled after Ghostway resolves"
        );
    }
    (runner, bears)
}

fn drive_to_end_step(runner: &mut GameRunner) {
    for _ in 0..200 {
        if runner.state().phase == Phase::End && runner.state().stack.is_empty() {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers {
                player,
                valid_attacker_ids,
                ..
            } => GameAction::DeclareAttackers {
                attacks: if *player == P1 {
                    valid_attacker_ids
                        .iter()
                        .map(|id| (*id, AttackTarget::Player(P0)))
                        .collect()
                } else {
                    Vec::new()
                },
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected prompt while driving: {other:?}"),
        };
        runner.act(action).expect("driver action accepted");
    }
    panic!("never reached the end step with an empty stack");
}

#[test]
fn ghostway_returns_exiled_creature_at_end_step() {
    let (mut runner, bears) = ghostway_board(1);
    let bear = bears[0];
    drive_to_end_step(&mut runner);
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Battlefield,
        "Ghostway must return the exiled bear to the battlefield at end step"
    );
    assert_eq!(
        runner.state().objects[&bear].controller,
        P0,
        "the bear returns under its owner's control"
    );
}

#[test]
fn ghostway_returns_multiple_exiled_creatures_at_end_step() {
    let (mut runner, bears) = ghostway_board(2);
    drive_to_end_step(&mut runner);
    for bear in &bears {
        assert_eq!(
            runner.state().objects[bear].zone,
            Zone::Battlefield,
            "Ghostway must return each exiled bear to the battlefield at end step"
        );
        assert_eq!(
            runner.state().objects[bear].controller,
            P0,
            "each bear returns under its owner's control"
        );
    }
}
