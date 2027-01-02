//! The Great Aurora's owner-routed shuffle and per-player draw counts.

use engine::game::casting::activated_ability_definitions;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

/// CR 608.2e + CR 608.2i + CR 121.2c: each draw uses its own
/// preceding shuffle count even when a replacement runs another effect.
#[test]
fn words_of_worship_does_not_erase_the_next_players_aurora_count() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().expect("integration card fixture");
    let aurora = scenario.add_real_card(P0, "The Great Aurora", Zone::Hand, db);
    let words = scenario.add_real_card(P0, "Words of Worship", Zone::Battlefield, db);
    let roil = scenario.add_real_card(P0, "Into the Roil", Zone::Hand, db);
    let mut mana = vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 11];
    mana.push(ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]));
    scenario.with_mana_pool(P0, mana);
    for _ in 0..2 {
        scenario.add_real_card(P1, "Forest", Zone::Hand, db);
    }
    for player in [P0, P1] {
        for _ in 0..5 {
            scenario.add_real_card(player, "Forest", Zone::Library, db);
        }
    }

    let mut runner = scenario.build();
    let life = runner.state().players[0].life;
    let ability = activated_ability_definitions(runner.state(), words)
        .into_iter()
        .next()
        .expect("Words has an activated ability")
        .0;
    runner.activate(words, ability).resolve();
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    runner.cast(roil).target_object(words).resolve();
    assert_eq!(runner.state().objects[&words].zone, Zone::Hand);
    assert!(runner.state().players[0].hand.contains(&words));

    let events = runner
        .cast(aurora)
        .commit()
        .stop_at_optional()
        .resolve()
        .events()
        .to_vec();
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Hand), to: Zone::Library, .. }
            if *object_id == words
    )));
    assert_eq!(runner.state().players[0].life, life + 5);
    assert_eq!(runner.state().players[0].cards_drawn_this_turn, 0);
    assert_eq!(runner.state().players[1].cards_drawn_this_turn, 2);
}

/// CR 608.2e: every player shuffles before anyone draws.
#[test]
fn three_players_draw_their_local_zero_two_four_moved_counts() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().expect("integration card fixture");
    let great_aurora = scenario.add_real_card(P0, "The Great Aurora", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 9],
    );
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Hand, db);
    for (player, hand_count) in [(P0, 0), (P1, 1), (P2, 4)] {
        for _ in 0..hand_count {
            scenario.add_real_card(player, "Forest", Zone::Hand, db);
        }
        for _ in 0..10 {
            scenario.add_real_card(player, "Forest", Zone::Library, db);
        }
    }

    let mut runner = scenario.build();
    let mut events = runner
        .cast(great_aurora)
        .commit()
        .stop_at_optional()
        .resolve()
        .events()
        .to_vec();

    for (player, expected_draws) in [(P0, 0), (P1, 2), (P2, 4)] {
        assert_eq!(
            runner.state().players[player.0 as usize].cards_drawn_this_turn,
            expected_draws,
            "P{} must draw exactly the number of cards they moved",
            player.0
        );
        assert!(
            events.iter().any(|event| matches!(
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

    let last_shuffle = events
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
    let first_draw = events
        .iter()
        .position(|event| matches!(event, GameEvent::CardDrawn { .. }))
        .expect("the local draw emitted card-draw events");
    assert!(
        last_shuffle < first_draw,
        "the last shuffle must precede the first draw"
    );
    let last_draw = events
        .iter()
        .rposition(|event| matches!(event, GameEvent::CardDrawn { .. }))
        .unwrap();

    let mut chosen_land = None;
    for _ in [P0, P1, P2] {
        let WaitingFor::OptionalEffectChoice {
            player, source_id, ..
        } = &runner.state().waiting_for
        else {
            break;
        };
        assert_eq!(*source_id, great_aurora);
        let accept = *player == P1;
        events.extend(
            runner
                .act(GameAction::DecideOptionalEffect { accept })
                .expect("answer the land offer")
                .events,
        );
        if accept {
            let WaitingFor::EffectZoneChoice {
                player: P1,
                cards,
                zone: Zone::Hand,
                destination: Some(Zone::Battlefield),
                ..
            } = &runner.state().waiting_for
            else {
                panic!("P1 should be able to choose lands from hand");
            };
            let land = cards[0];
            assert_eq!(runner.state().objects[&land].name, "Forest");
            assert!(events[..=last_draw].iter().any(|event| matches!(
                event,
                GameEvent::CardDrawn { player_id: P1, object_id, .. } if *object_id == land
            )));
            events.extend(
                runner
                    .act(GameAction::SelectCards { cards: vec![land] })
                    .expect("put the chosen Forest onto the battlefield")
                    .events,
            );
            assert!(chosen_land.replace(land).is_none());
        }
    }
    let land = chosen_land.expect("P1 received and accepted the land offer");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged {
            object_id, from: Some(Zone::Hand), to: Zone::Library, ..
        } if *object_id == bears
    )));
    let land_enters = events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id, from: Some(Zone::Hand), to: Zone::Battlefield, ..
                } if *object_id == land
            )
        })
        .expect("the chosen Forest entered");
    let aurora_exiles = events.iter().position(|event| matches!(
        event,
        GameEvent::ZoneChanged { object_id, to: Zone::Exile, .. } if *object_id == great_aurora
    )).expect("Aurora exiled itself");
    assert!(last_draw < land_enters && land_enters < aurora_exiles);
}
