use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::rules::AttackTarget;
use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

fn setup() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let karazikar = scenario.add_real_card(
        P0,
        "Karazikar, the Eye Tyrant",
        Zone::Battlefield,
        shared_card_db().expect("integration card fixture"),
    );
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Card"; 3]);
    }
    let attacker = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    (scenario.build(), karazikar, attacker)
}

fn stack_triggers_from(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == source)
        .count()
}

#[test]
fn karazikar_does_not_trigger_when_opponent_attacks_controller() {
    let (mut runner, karazikar, attacker) = setup();
    runner.state_mut().active_player = P1;
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P0))])
        .expect("P1 should be able to attack Karazikar's controller");

    // CR 508.3e: the attacked player must be another opponent, not the
    // controller of the triggered ability.
    assert_eq!(stack_triggers_from(&runner, karazikar), 0);
}

#[test]
fn karazikar_triggers_when_opponent_attacks_another_opponent() {
    let (mut runner, karazikar, attacker) = setup();
    runner.state_mut().active_player = P1;
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P2))])
        .expect("P1 should be able to attack another opponent P2");

    // CR 508.3e: P1 attacking P2 matches the player-versus-another-player
    // trigger event relative to Karazikar's controller P0.
    assert_eq!(stack_triggers_from(&runner, karazikar), 1);

    let mut events = Vec::new();
    for _ in 0..3 {
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority")
                .events,
        );
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!([P0, P1, P2].map(|player| runner.life(player)), [19, 19, 20]);
    assert_eq!(
        [P0, P1, P2].map(|player| runner.state().players[player.0 as usize].hand.len()),
        [1, 1, 0]
    );
    let actions: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardDrawn { player_id, .. } => Some(("draw", *player_id)),
            GameEvent::LifeChanged {
                player_id,
                amount: -1,
                ..
            } => Some(("lose life", *player_id)),
            _ => None,
        })
        .collect();
    // CR 608.2e + CR 121.2c: active player P1 draws first, then P0 draws,
    // followed by the life loss round.
    assert_eq!(
        actions,
        [
            ("draw", P1),
            ("draw", P0),
            ("lose life", P1),
            ("lose life", P0)
        ]
    );
}
