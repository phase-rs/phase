//! CR 121.2 + CR 402.3: a real draw, run through the engine, reaches each seat
//! through `filter_events_for_viewer` as the right projection.

use engine::game::filter_events_for_viewer;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;

const DIVINATION_ORACLE: &str = "Draw two cards.";

/// CR 121.2: "Cards may only be drawn one at a time", so Divination emits two
/// draws. CR 402.3: an opponent may not look at the cards in a hand, so the
/// opponent learns that two draws happened and nothing about the cards, while
/// the caster keeps both full draw events. The projection depends on each
/// Library → Hand move arriving in the same batch as its draw, in that order,
/// so this test filters the events of the one action that resolved the spell, as
/// the server does, rather than a hand-built list or the whole cast's events.
#[test]
fn divination_draws_reach_the_opponent_as_counts_and_the_caster_in_full() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Divination", false, DIVINATION_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.with_library_top(P0, &["First", "Second", "Third"]);
    let mut runner = scenario.build();

    let mut cast = runner.cast(spell).commit();
    let resolution = (0..2)
        .map(|_| {
            cast.act(GameAction::PassPriority)
                .expect("passing priority is accepted")
                .events
        })
        .find(|events| {
            events
                .iter()
                .any(|event| matches!(event, GameEvent::CardDrawn { .. }))
        })
        .expect("both players passing resolves Divination and draws");
    assert_eq!(
        cast.state().players[0].hand.len(),
        2,
        "Divination was the caster's only card, so both cards in hand were drawn"
    );

    let raw_draws: Vec<_> = resolution
        .iter()
        .filter(|event| matches!(event, GameEvent::CardDrawn { .. }))
        .collect();
    assert_eq!(
        raw_draws.len(),
        2,
        "the resolving action emits one CardDrawn per card drawn"
    );

    let caster_view = filter_events_for_viewer(&resolution, cast.state(), P0);
    let caster_draws: Vec<_> = caster_view
        .iter()
        .filter(|event| matches!(event, GameEvent::CardDrawn { player_id, .. } if *player_id == P0))
        .collect();
    assert_eq!(
        caster_draws, raw_draws,
        "the drawer receives both full draw events unchanged"
    );
    assert!(
        !caster_view
            .iter()
            .any(|event| matches!(event, GameEvent::CardsDrawn { .. })),
        "the drawer is not sent the count-only projection"
    );

    let opponent_view = filter_events_for_viewer(&resolution, cast.state(), P1);
    let opponent_counts: Vec<_> = opponent_view
        .iter()
        .filter(|event| matches!(event, GameEvent::CardsDrawn { .. }))
        .collect();
    assert_eq!(
        opponent_counts,
        vec![
            &GameEvent::CardsDrawn {
                player_id: P0,
                count: 1,
                hand_slot: Some(0),
            },
            &GameEvent::CardsDrawn {
                player_id: P0,
                count: 1,
                hand_slot: Some(1),
            },
        ],
        "the opponent sees two count-only draws, each with the hand slot it filled"
    );
    assert!(
        !opponent_view
            .iter()
            .any(|event| matches!(event, GameEvent::CardDrawn { .. })),
        "the opponent is never sent a draw that names a card"
    );
    let caster_text = format!("{caster_view:?}");
    let opponent_text = format!("{opponent_view:?}");
    for drawn in &raw_draws {
        let GameEvent::CardDrawn { object_id, .. } = drawn else {
            unreachable!("filtered to CardDrawn above");
        };
        let needle = format!("ObjectId({})", object_id.0);
        assert!(
            caster_text.contains(&needle),
            "the caster's view names the drawn card, so the check below can fail"
        );
        assert!(
            !opponent_text.contains(&needle),
            "the opponent's view carries no id of a drawn card"
        );
    }
}

// ---------------------------------------------------------------------------
// Wire golden for the client's presentation path.
// ---------------------------------------------------------------------------

use engine::game::{filter_events_for_viewer as project_events, filter_state_for_viewer};
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::player::PlayerId;

/// The seat id the server gives a spectator (`SPECTATOR_PLAYER_ID` in
/// `phase-server`): no seated player has it, so it sees only public facts.
const SPECTATOR: PlayerId = PlayerId(u8::MAX);

const TIMETWISTER_ORACLE: &str =
    "Each player shuffles their hand and graveyard into their library, then draws seven cards.";

const TUTOR_ORACLE: &str =
    "Search your library for a card, put that card into your hand, then shuffle.";

/// What the client's hand presentation reads of a viewer's snapshot: whose hands hold which ids, and
/// the objects in them as that viewer sees them (hidden cards arrive redacted). The rest of the
/// state is large and plays no part in a draw.
fn hands_as_seen(state: &GameState, viewer: PlayerId) -> serde_json::Value {
    let seen =
        serde_json::to_value(filter_state_for_viewer(state, viewer)).expect("state serializes");
    let hands: Vec<serde_json::Value> = seen["players"]
        .as_array()
        .expect("players")
        .iter()
        .map(|player| serde_json::json!({ "id": player["id"], "hand": player["hand"] }))
        .collect();
    let in_hand = |id: &serde_json::Value| {
        hands.iter().any(|player| {
            player["hand"]
                .as_array()
                .is_some_and(|hand| hand.contains(id))
        })
    };
    let objects: serde_json::Map<String, serde_json::Value> = seen["objects"]
        .as_object()
        .expect("objects")
        .iter()
        .filter(|(_, object)| in_hand(&object["id"]))
        .map(|(id, object)| {
            (
                id.clone(),
                serde_json::json!({
                    "id": object["id"],
                    "owner": object["owner"],
                    "controller": object["controller"],
                    "zone": object["zone"],
                    "name": object["name"],
                    "face_down": object["face_down"],
                    // The flag that lets a face show: it is false for every card a viewer may
                    // not look at, and is what the client's flight checks before it shows one.
                    "display_visible_to_viewer": object["display_visible_to_viewer"].as_bool().unwrap_or(false),
                }),
            )
        })
        .collect();
    serde_json::json!({
        "active_player": seen["active_player"],
        "players": hands,
        "objects": objects,
    })
}

/// One resolving action as a viewer receives it: the viewer's snapshot before and after, and the
/// viewer's projection of the action's events.
fn viewer_update(
    before: &GameState,
    after: &GameState,
    events: &[GameEvent],
    viewer: PlayerId,
) -> serde_json::Value {
    serde_json::json!({
        "before": hands_as_seen(before, viewer),
        "after": hands_as_seen(after, viewer),
        "events": project_events(events, after, viewer),
    })
}

fn both_viewers(before: &GameState, after: &GameState, events: &[GameEvent]) -> serde_json::Value {
    serde_json::json!({
        "opponent": viewer_update(before, after, events, P1),
        "spectator": viewer_update(before, after, events, SPECTATOR),
    })
}

/// Divination and Demonic Tutor run through the engine, each projected the way
/// the server projects an update for the other seat and for a spectator. The
/// client replays this file through its remote update path, so what the client
/// test starts from is what the wire carries, including event order (CR 608.2n:
/// the spell goes to the graveyard last).
#[test]
fn opponent_and_spectator_wire_matches_the_client_golden() {
    let mut divination = GameScenario::new();
    divination.at_phase(Phase::PreCombatMain);
    let spell = divination
        .add_spell_to_hand_from_oracle(P0, "Divination", false, DIVINATION_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    divination.with_library_top(P0, &["First", "Second", "Third"]);
    let mut runner = divination.build();
    let mut cast = runner.cast(spell).commit();
    let mut before = cast.state().clone();
    let mut resolution = Vec::new();
    for _ in 0..2 {
        before = cast.state().clone();
        resolution = cast
            .act(GameAction::PassPriority)
            .expect("passing priority is accepted")
            .events;
        if resolution
            .iter()
            .any(|event| matches!(event, GameEvent::CardDrawn { .. }))
        {
            break;
        }
    }
    let divination_wire = both_viewers(&before, cast.state(), &resolution);

    let mut tutor = GameScenario::new();
    tutor.at_phase(Phase::PreCombatMain);
    let spell = tutor
        .add_spell_to_hand_from_oracle(P0, "Demonic Tutor", false, TUTOR_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    tutor.with_library_top(P0, &["First", "Second", "Third"]);
    let mut runner = tutor.build();
    let mut cast = runner.cast(spell).commit();
    for _ in 0..2 {
        cast.act(GameAction::PassPriority)
            .expect("passing priority is accepted");
        if matches!(cast.state().waiting_for, WaitingFor::SearchChoice { .. }) {
            break;
        }
    }
    let WaitingFor::SearchChoice { cards, .. } = &cast.state().waiting_for else {
        panic!("Demonic Tutor parks at a search choice");
    };
    let pick = cards[0];
    let before = cast.state().clone();
    let events = cast
        .act(GameAction::SelectCards { cards: vec![pick] })
        .expect("the search choice accepts one card")
        .events;
    let tutor_wire = both_viewers(&before, cast.state(), &events);

    // Timetwister: the caster's two cards in hand are shuffled into the library and drawn again with
    // the other five, so every card of the new hand was in the old one or comes from the pile: the
    // viewer cannot tell a kept card from a redrawn one by comparing hands.
    let mut wheel = GameScenario::new();
    wheel.at_phase(Phase::PreCombatMain);
    let spell = wheel
        .add_spell_to_hand_from_oracle(P0, "Timetwister", false, TIMETWISTER_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    wheel.with_cards_in_hand(P0, &["Kept One", "Kept Two"]);
    wheel.with_library_top(P0, &["L1", "L2", "L3", "L4", "L5"]);
    wheel.with_library_top(P1, &["M1", "M2", "M3", "M4", "M5", "M6", "M7"]);
    let mut runner = wheel.build();
    let mut cast = runner.cast(spell).commit();
    let mut before = cast.state().clone();
    let mut resolution = Vec::new();
    for _ in 0..3 {
        before = cast.state().clone();
        resolution = cast
            .act(GameAction::PassPriority)
            .expect("passing priority is accepted")
            .events;
        if resolution
            .iter()
            .any(|event| matches!(event, GameEvent::CardDrawn { .. }))
        {
            break;
        }
    }
    assert_eq!(
        cast.state().players[0].hand.len(),
        7,
        "the caster drew seven, two of them the cards that were already in hand"
    );
    // CR 402.3: each of the seven draws tells the other seat which hand slot it filled, with no
    // card named, so the two cards that went back and forth are as visible as the five new ones.
    for viewer in [P1, SPECTATOR] {
        let mut slots: Vec<u32> = filter_events_for_viewer(&resolution, cast.state(), viewer)
            .iter()
            .filter_map(|event| match event {
                GameEvent::CardsDrawn {
                    player_id,
                    count: 1,
                    hand_slot: Some(slot),
                } if *player_id == P0 => Some(*slot),
                _ => None,
            })
            .collect();
        slots.sort_unstable();
        assert_eq!(
            slots,
            (0..7).collect::<Vec<u32>>(),
            "viewer {viewer:?} is told the seven slots the draws filled"
        );
    }
    let timetwister_wire = both_viewers(&before, cast.state(), &resolution);

    let golden = serde_json::json!({
        "divination": divination_wire,
        "tutor": tutor_wire,
        "timetwister": timetwister_wire,
    });
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../client/src/test/fixtures/opponent-draw-wire.json"
    );
    let committed = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    assert!(
        committed.as_ref() == Some(&golden),
        "the client's opponent-draw wire golden is missing or drifted from engine output; \
         replace {path} with this:\nGOLDEN-BEGIN\n{}\nGOLDEN-END",
        serde_json::to_string(&golden).unwrap()
    );
}
