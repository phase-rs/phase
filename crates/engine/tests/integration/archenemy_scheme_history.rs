//! Archenemy scheme history: every scheme set in motion is recorded by value
//! (CR 701.32b / CR 904.9) and published through the derived `ArchenemyView`,
//! most recent first, including after a non-ongoing scheme has returned face
//! down to the bottom of the scheme deck (CR 904.10), where viewer filtering
//! redacts the object itself.
//!
//! Revert-to-red: drop either `record_set_in_motion` call in `archenemy` (an
//! entry goes missing), or derive the view from scheme object ids (the
//! recycled scheme's name is redacted for the hero viewer).

use engine::database::synthesis::synthesize_archenemy;
use engine::game::archenemy::{check_scheme_abandon_sba, set_in_motion, set_in_motion_again};
use engine::game::deck_loading::create_scheme_deck_card;
use engine::game::derived_views::derive_filtered_views;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::GameState;

fn scheme_face(name: &str) -> CardFace {
    let mut face = CardFace {
        name: name.to_string(),
        ..Default::default()
    };
    face.card_type.core_types.push(CoreType::Scheme);
    synthesize_archenemy(&mut face);
    face
}

/// Set the top scheme in motion on `turn`, then let the CR 904.10 SBA return it
/// face down to the bottom of the scheme deck.
fn set_in_motion_and_turn_down(state: &mut GameState, turn: u32) {
    state.turn_number = turn;
    let mut events = Vec::new();
    set_in_motion(state, &mut events);
    let mut performed = false;
    check_scheme_abandon_sba(state, &mut events, &mut performed, &[]);
    assert!(performed, "the non-ongoing scheme must be turned face down");
}

fn history_for_hero(state: &GameState) -> Vec<(String, u32)> {
    let filtered = filter_state_for_viewer(state, P1);
    let views = derive_filtered_views(state, &filtered, Some(P1));
    views
        .archenemy
        .expect("archenemy view in an Archenemy game")
        .scheme_history
        .into_iter()
        .map(|entry| (entry.name, entry.turn_number))
        .collect()
}

#[test]
fn scheme_history_lists_recycled_schemes_most_recent_first() {
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut runner = GameScenario::new_with_format(format, 2, 42).build();
    let state = runner.state_mut();
    let first = create_scheme_deck_card(state, &scheme_face("First Scheme"), P0);
    let second = create_scheme_deck_card(state, &scheme_face("Second Scheme"), P0);
    state.archenemy = Some(P0);
    state.active_player = P0;

    assert!(
        history_for_hero(state).is_empty(),
        "no scheme has been set in motion yet"
    );

    set_in_motion_and_turn_down(state, 1);
    set_in_motion_and_turn_down(state, 3);
    // The first scheme cycled back to the top; set it in motion again.
    state.turn_number = 5;
    set_in_motion(state, &mut Vec::new());
    // CR 701.32b: "set that scheme in motion again" (My Laughter Echoes) is a
    // set-in-motion too, so it is recorded as its own entry.
    set_in_motion_again(state, first, P0, &mut Vec::new());

    assert_eq!(
        state.scheme_deck.iter().copied().collect::<Vec<_>>(),
        vec![second],
        "reach guard: the second scheme is back in the deck, face down"
    );
    assert!(
        !state.objects[&first].face_down,
        "reach guard: the first scheme is face up again"
    );
    assert_eq!(
        history_for_hero(state),
        vec![
            ("First Scheme".to_string(), 5),
            ("First Scheme".to_string(), 5),
            ("Second Scheme".to_string(), 3),
            ("First Scheme".to_string(), 1),
        ],
        "every set-in-motion is listed, most recent first, for a hero viewer"
    );
}
