//! Archenemy scheme history: every scheme set in motion is recorded by value
//! (CR 701.32b / CR 904.9) and published through the derived `ArchenemyView`,
//! most recent first, including after a non-ongoing scheme has returned face
//! down to the bottom of the scheme deck (CR 904.10), where viewer filtering
//! redacts the object itself.
//!
//! The history is display-only (`DisplayOnly`): two states that differ only in
//! it are the same state for rules equality and repetition (CR 104.4b), yet
//! each saves and publishes its own history.
//!
//! Revert-to-red: drop either `record_set_in_motion` call in `archenemy` (an
//! entry goes missing), derive the view from scheme object ids (the recycled
//! scheme's name and printing are redacted for the hero viewer), or store the
//! history outside `DisplayOnly` (the identity test fails). The re-fire
//! through My Laughter Echoes is played through public actions in
//! `my_laughter_echoes`.

use engine::analysis::repetition_delta::repetition_states_equal;
use engine::database::synthesis::synthesize_archenemy;
use engine::game::archenemy::SchemeHistoryEntry;
use engine::game::archenemy::{check_scheme_abandon_sba, set_in_motion, set_in_motion_again};
use engine::game::deck_loading::create_scheme_deck_card;
use engine::game::derived_views::derive_filtered_views;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::card::{CardFace, PrintedCardRef};
use engine::types::card_printing::CardPrinting;
use engine::types::card_type::CoreType;
use engine::types::display_only::{rules_projection, DisplayOnly};
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::GameState;
use engine::types::phase::Phase;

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

fn entries_for_hero(state: &GameState) -> Vec<SchemeHistoryEntry> {
    let filtered = filter_state_for_viewer(state, P1);
    derive_filtered_views(state, &filtered, Some(P1))
        .archenemy
        .expect("archenemy view in an Archenemy game")
        .scheme_history
}

fn history_for_hero(state: &GameState) -> Vec<(String, u32)> {
    entries_for_hero(state)
        .into_iter()
        .map(|entry| (entry.name, entry.turn_number))
        .collect()
}

/// Production path: the CR 904.9 turn-based action at the start of the
/// archenemy's precombat main phase records the scheme it sets in motion.
#[test]
fn precombat_main_turn_based_action_records_the_scheme() {
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut scenario = GameScenario::new_with_format(format, 2, 42);
    scenario.at_phase(Phase::Upkeep);
    for i in 0..5 {
        scenario.add_card_to_library_top(P0, &format!("P0 Library {i}"));
        scenario.add_card_to_library_top(P1, &format!("P1 Library {i}"));
    }
    let mut runner = scenario.build();
    let scheme = create_scheme_deck_card(runner.state_mut(), &scheme_face("Turn Scheme"), P0);
    runner.state_mut().archenemy = Some(P0);
    runner.state_mut().active_player = P0;
    let turn = runner.state().turn_number;

    let events = runner.advance_to_phase_collecting_events(Phase::PreCombatMain);

    assert_eq!(
        runner.state().phase,
        Phase::PreCombatMain,
        "reach guard: the archenemy's precombat main phase began"
    );
    // The scheme has no triggers, so the CR 904.10 SBA may already have turned
    // it face down again; the event proves the turn-based action ran.
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::SchemeSetInMotion { scheme_id, .. } if *scheme_id == scheme
        )),
        "reach guard: the turn-based action set the scheme in motion"
    );
    assert_eq!(
        history_for_hero(runner.state()),
        vec![("Turn Scheme".to_string(), turn)],
        "the set-in-motion is recorded with the turn it happened on"
    );
}

/// Building-block test of the two recording seams in order; the re-fire's
/// trigger, "you may" and "that scheme" binding are covered by
/// `my_laughter_echoes`, which asserts the same history through play.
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

/// A recorded entry keeps the scheme's identity, printing and turn after the
/// scheme returns face down (where filtering redacts the object), through a
/// save round trip of the authoritative state, a hero's filtered view, and the
/// published JSON.
#[test]
fn recorded_printing_survives_save_round_trip_and_viewer_filtering() {
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut runner = GameScenario::new_with_format(format, 2, 42).build();
    let state = runner.state_mut();
    let scheme = create_scheme_deck_card(state, &scheme_face("Printed Scheme"), P0);
    let printed_ref = PrintedCardRef {
        oracle_id: "scheme-oracle-id".to_string(),
        face_name: "Printed Scheme".to_string(),
    };
    let object = state.objects.get_mut(&scheme).expect("scheme object");
    object.printed_ref = Some(printed_ref.clone());
    object.printing = DisplayOnly::new(Some(CardPrinting::owner("OARC", "7").into()));
    state.archenemy = Some(P0);
    state.active_player = P0;

    set_in_motion_and_turn_down(state, 4);
    assert!(
        state.objects[&scheme].face_down,
        "reach guard: the scheme is face down again, so filtering redacts it"
    );

    let json = serde_json::to_string(runner.state()).expect("save");
    let restored: GameState = serde_json::from_str(&json).expect("restore");
    let entries = entries_for_hero(&restored);
    let [entry] = entries.as_slice() else {
        panic!("one recorded entry, got {entries:?}");
    };
    assert_eq!(entry.name, "Printed Scheme");
    assert_eq!(entry.turn_number, 4);
    assert_eq!(entry.printed_ref.as_ref(), Some(&printed_ref));
    assert_eq!(
        entry.printing.get().as_ref().map(|printing| (
            printing.set_code.as_str(),
            printing.collector_number.as_str()
        )),
        Some(("OARC", "7")),
        "the printing survives the round trip and the hero's filtering"
    );
    let published = serde_json::to_value(entry).expect("publish");
    assert_eq!(published["printing"]["set_code"], "OARC");
    assert_eq!(published["printed_ref"]["oracle_id"], "scheme-oracle-id");
    assert_eq!(published["turn_number"], 4);
}

/// CR 104.4b: scheme history is display data, so it never makes two otherwise
/// identical states differ for rules equality or repetition; each state still
/// saves and publishes its own history.
#[test]
fn scheme_history_is_not_part_of_state_identity() {
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut runner = GameScenario::new_with_format(format, 2, 42).build();
    let state = runner.state_mut();
    create_scheme_deck_card(state, &scheme_face("Identity Scheme"), P0);
    state.archenemy = Some(P0);
    state.active_player = P0;
    set_in_motion_and_turn_down(state, 2);

    let recorded = runner.state().clone();
    let mut unrecorded = recorded.clone();
    unrecorded.scheme_history = DisplayOnly::default();

    assert_eq!(
        history_for_hero(&recorded),
        vec![("Identity Scheme".to_string(), 2)],
        "reach guard: one state holds a history"
    );
    assert!(
        history_for_hero(&unrecorded).is_empty(),
        "reach guard: the other holds none"
    );
    assert!(
        recorded == unrecorded,
        "rules equality ignores scheme history"
    );
    assert!(
        repetition_states_equal(&recorded, &unrecorded),
        "the repetition comparator ignores scheme history"
    );
    assert_eq!(
        rules_projection(&recorded).expect("project"),
        rules_projection(&unrecorded).expect("project"),
        "the rules projection omits scheme history"
    );
    let saved = serde_json::to_value(&recorded).expect("save");
    assert_eq!(
        saved["scheme_history"][0]["name"], "Identity Scheme",
        "the save still carries the history"
    );
    let saved_empty = serde_json::to_value(&unrecorded).expect("save");
    assert!(
        saved_empty.get("scheme_history").is_none(),
        "an empty history is omitted from the save"
    );
}
