//! The Great Aurora's owner-routed shuffle and per-player draw counts.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

/// CR 608.2e: every player shuffles before anyone draws.
#[test]
fn three_players_draw_their_local_zero_two_four_moved_counts() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let great_aurora = scenario.add_real_card(
        P0,
        "The Great Aurora",
        Zone::Hand,
        shared_card_db().expect("integration card fixture"),
    );
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 9],
    );
    for (player, hand_count) in [(P0, 0), (P1, 2), (P2, 4)] {
        for card in 0..hand_count {
            scenario.add_card_to_hand(player, &format!("P{} hand {card}", player.0));
        }
        for card in 0..10 {
            scenario.add_card_to_library_top(player, &format!("P{} library {card}", player.0));
        }
    }

    let mut runner = scenario.build();
    let outcome = runner.cast(great_aurora).decline_optional().resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(outcome.state().stack.is_empty());
    outcome.assert_zone(&[great_aurora], Zone::Exile);

    for (player, expected_draws) in [(P0, 0), (P1, 2), (P2, 4)] {
        assert_eq!(
            outcome.state().players[player.0 as usize].cards_drawn_this_turn,
            expected_draws,
            "P{} must draw exactly the number of cards they moved",
            player.0
        );
        assert!(
            outcome.events().iter().any(|event| matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                } if *player_id == player
            )),
            "P{} must shuffle their own library",
            player.0
        );
    }

    let last_shuffle = outcome
        .events()
        .iter()
        .rposition(|event| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )
        })
        .expect("the local shuffle chain emitted shuffle actions");
    let first_draw = outcome
        .events()
        .iter()
        .position(|event| matches!(event, GameEvent::CardDrawn { .. }))
        .expect("the local draw emitted card-draw events");
    assert!(
        last_shuffle < first_draw,
        "the last shuffle must precede the first draw"
    );
}
