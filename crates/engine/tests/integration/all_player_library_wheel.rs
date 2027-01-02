//! All players move and shuffle their own cards before the draw round.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::CastingVariant;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

/// CR 608.2e: Echo of Eons finishes every player's shuffle before the draw round.
#[test]
fn echo_of_eons_scopes_every_origin_shuffle_and_draw_to_each_player() {
    assert_echo_of_eons_wheel(Zone::Hand, 6, Zone::Graveyard);
}

/// CR 702.34a: flashback pays its own cost and exiles the spell as it leaves the stack.
#[test]
fn echo_of_eons_flashback_shuffles_before_drawing_and_exiles_the_spell() {
    assert_echo_of_eons_wheel(Zone::Graveyard, 3, Zone::Exile);
}

fn assert_echo_of_eons_wheel(cast_from: Zone, mana: usize, spell_exit: Zone) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let echo = scenario.add_real_card(
        P0,
        "Echo of Eons",
        cast_from,
        shared_card_db().expect("integration card fixture"),
    );
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); mana],
    );

    let mut moved_cards = Vec::new();
    for player in [P0, P1, P2] {
        for index in 0..2 {
            let hand_name = format!("P{} hand {index}", player.0);
            scenario.add_card_to_hand(player, &hand_name);
            moved_cards.push((hand_name, Zone::Hand, player));

            let graveyard_name = format!("P{} graveyard {index}", player.0);
            scenario
                .add_creature_to_graveyard(player, &graveyard_name, 1, 1)
                .id();
            moved_cards.push((graveyard_name, Zone::Graveyard, player));
        }
        for index in 0..10 {
            scenario.add_card_to_library_top(player, &format!("P{} library {index}", player.0));
        }
    }

    let mut runner = scenario.build();
    let cast = runner.cast(echo);
    let outcome = if cast_from == Zone::Graveyard {
        cast.casting_variant(CastingVariant::Flashback).resolve()
    } else {
        cast.resolve()
    };
    outcome.assert_zone(&[echo], spell_exit);
    assert!(outcome.state().stack.is_empty());

    for (name, origin, owner) in moved_cards {
        assert!(
            outcome.events().iter().any(|event| matches!(
                event,
                GameEvent::ZoneChanged {
                    from: Some(from),
                    to: Zone::Library,
                    record,
                    ..
                } if *from == origin && record.name == name && record.owner == owner
            )),
            "{name} must move from {origin:?} to P{}'s library",
            owner.0
        );
    }

    let mut shuffled_players: Vec<_> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some(*player_id),
            _ => None,
        })
        .collect();
    shuffled_players.sort_by_key(|player| player.0);
    assert_eq!(shuffled_players, vec![P0, P1, P2]);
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
        .unwrap();
    let first_draw = outcome
        .events()
        .iter()
        .position(|event| matches!(event, GameEvent::CardDrawn { .. }))
        .unwrap();
    assert!(last_shuffle < first_draw);

    for player in [P0, P1, P2] {
        assert_eq!(
            outcome.state().players[player.0 as usize].cards_drawn_this_turn,
            7,
            "P{} must draw seven from their own shuffled library",
            player.0
        );
    }
}

/// CR 608.2c + CR 701.24d: "Each player shuffles their graveyard into their library"
/// shuffles every player's library once, a player with an empty graveyard included.
#[test]
fn a_graveyard_only_wheel_shuffles_every_library() {
    let db = shared_card_db().expect("integration card fixture");
    for (card, zone, mana) in [
        ("Mnemonic Nexus", Zone::Hand, ManaType::Blue),
        // Survive is Struggle's aftermath half.
        ("Struggle", Zone::Graveyard, ManaType::Green),
    ] {
        for (filled, empty) in [(P0, P1), (P1, P0)] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            for player in [P0, P1] {
                scenario.with_library_top(player, &["Island"; 3]);
            }
            let bears = scenario.add_real_card(filled, "Grizzly Bears", Zone::Graveyard, db);
            let spell = scenario.add_real_card(P0, card, zone, db);
            scenario.with_mana_pool(P0, vec![ManaUnit::new(mana, ObjectId(0), false, vec![]); 4]);
            let mut runner = scenario.build();

            let mut cast = runner.cast(spell);
            if zone == Zone::Graveyard {
                cast = cast.modal_back_face(true);
            }
            let outcome = cast.resolve();

            assert_eq!(outcome.state().objects[&bears].zone, Zone::Library);
            let mut shuffled: Vec<_> = outcome
                .events()
                .iter()
                .filter_map(|event| match event {
                    GameEvent::PlayerPerformedAction {
                        player_id,
                        action: PlayerActionKind::ShuffledLibrary,
                        ..
                    } => Some(*player_id),
                    _ => None,
                })
                .collect();
            shuffled.sort_by_key(|player| player.0);
            assert_eq!(
                shuffled,
                [P0, P1],
                "{card}: P{}'s graveyard is empty",
                empty.0
            );
        }
    }
}

/// CR 608.2c + CR 109.5: after every player shuffles, "you draw a card" is the controller's
/// draw alone, while "then draws a card" is each player's. Printed cards give the controller's
/// draw its own sentence (Jace, the Living Guildpact: "You draw seven cards."). None joins it to
/// the shuffle, so the text is made up.
#[test]
fn only_the_caster_draws_after_an_each_player_shuffle_that_says_you() {
    for zones in ["graveyard", "hand", "hand and graveyard"] {
        for (tail, drawn) in [
            (", then you draw a card.", [1, 0]),
            (" and you draw a card.", [1, 0]),
            (". Draw a card.", [1, 0]),
            (". You draw a card.", [1, 0]),
            (", then draws a card.", [1, 1]),
        ] {
            let text = format!("Each player shuffles their {zones} into their library{tail}");
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            for player in [P0, P1] {
                scenario.with_library_top(player, &["Island"; 3]);
                scenario.with_graveyard(player, &["Island"]);
            }
            let spell = scenario
                .add_spell_to_hand_from_oracle(P0, "Made-Up Wheel", false, &text)
                .id();
            let mut runner = scenario.build();
            let outcome = runner.cast(spell).resolve();

            assert_eq!(
                [P0, P1]
                    .map(|player| outcome.state().players[player.0 as usize].cards_drawn_this_turn),
                drawn,
                "{text}"
            );
        }
    }
}
