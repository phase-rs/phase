//! What each player learns when a card is conjured into a hand or library.
//!
//! Conjuring is digital-only and has no Comprehensive Rules entry. CR 400.2
//! makes hands and libraries hidden zones, and CR 401.2 keeps even a library's
//! owner from looking at it. The game log is one list for all players.
//!
//! Cards (verbatim Oracle text):
//!
//! * Sliver Weftwinder — "Sliver cards in your hand have warp {3}.\nSliver
//!   creatures you control have "When this creature enters, conjure a random
//!   card from the Slivers Spellbook into the top five cards of your library at
//!   random, then draw a card."\nWarp {3}"
//! * Key to the Archive — "This artifact enters tapped.\nWhen this artifact
//!   enters, draft a card from Key to the Archive's spellbook, then discard a
//!   card.\n{T}: Add two mana in any combination of colors."
//! * Hollowhenge Wrangler — "When this creature enters, seek a land
//!   card.\nDiscard a land card: Conjure a card named Hollowhenge Beast into
//!   your hand. You may also activate this ability while this card is in your
//!   graveyard."
//! * Kithkin Brinefarer — "Whenever a Kithkin card is put into your hand from
//!   your library, conjure a duplicate of that card into your hand.\nWhenever
//!   you attack, Kithkin creature cards in your hand perpetually get +1/+1."
//! * Jessie Zane, Fangbringer — "Deathtouch\nWhen Jessie Zane enters and
//!   whenever you cast a Snake spell, conjure a card named Ambush Viper into the
//!   top six cards of your library at random. It perpetually gains "When this
//!   creature enters, draw a card.""
//! * Divination — "Draw two cards."

use engine::game::log::resolve_log_entries;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::log::LogSegment;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const SPECTATOR: PlayerId = PlayerId(u8::MAX);

/// P0 in the first main phase with mana, eight Islands in the library and
/// `cards`; returns the ids of `cards` in order.
fn game(cards: &[(&str, Zone)]) -> (GameRunner, Vec<ObjectId>) {
    let db = shared_card_db().expect("these tests require the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..8 {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
        scenario.add_real_card(P1, "Island", Zone::Library, db);
    }
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|kind| std::iter::repeat_n(kind, 5))
    .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
    .collect();
    scenario.with_mana_pool(P0, mana);
    let ids = cards
        .iter()
        .map(|(name, zone)| scenario.add_real_card(P0, name, *zone, db))
        .collect();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    (runner, ids)
}

/// Passes priority until the stack is empty, drafting the first offered card
/// and discarding the first card that was not conjured. The one optional effect
/// is the graveyard sentence of Hollowhenge Wrangler, which does nothing here.
fn resolve_all(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..40 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return events,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::SpellbookDraft { options, .. } => GameAction::SubmitSpellbookDraft {
                card: options[0].clone(),
            },
            WaitingFor::DiscardChoice { cards, .. } => {
                let conjured = conjured(&events).map(|(id, _)| id);
                GameAction::SelectCards {
                    cards: cards
                        .iter()
                        .copied()
                        .filter(|id| Some(*id) != conjured)
                        .take(1)
                        .collect(),
                }
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            other => panic!("unexpected prompt {other:?}"),
        };
        events.extend(runner.act(action).expect("the action is legal").events);
    }
    panic!("the stack never emptied: {:?}", runner.state().waiting_for);
}

fn conjured(events: &[GameEvent]) -> Option<(ObjectId, String)> {
    events.iter().find_map(|event| match event {
        GameEvent::ObjectConjured {
            object_id, name, ..
        } => Some((*object_id, name.clone())),
        _ => None,
    })
}

fn conjure_event_reaches(runner: &GameRunner, events: &[GameEvent], viewer: PlayerId) -> bool {
    conjured(&filter_events_for_viewer(events, runner.state(), viewer)).is_some()
}

/// The conjure's log line as text. No line of the batch may carry the id.
fn conjure_log_line(runner: &GameRunner, events: &[GameEvent], card: ObjectId) -> String {
    let entries = resolve_log_entries(events, runner.state(), runner.state());
    assert!(
        !entries
            .iter()
            .flat_map(|entry| &entry.segments)
            .any(|segment| matches!(
                segment, LogSegment::CardName { object_id, .. } if *object_id == card
            )),
        "the shared log must not identify the conjured object: {entries:?}"
    );
    let lines: Vec<String> = entries
        .iter()
        .map(|entry| {
            entry
                .segments
                .iter()
                .map(|segment| match segment {
                    LogSegment::Text(text) => text.clone(),
                    LogSegment::CardName { name, .. } => name.clone(),
                    LogSegment::Zone(zone) => format!("{zone:?}"),
                    _ => String::new(),
                })
                .collect()
        })
        .filter(|line: &String| line.starts_with("Conjured: "))
        .collect();
    assert_eq!(lines.len(), 1, "one line per conjure: {lines:?}");
    lines[0].clone()
}

fn created_ids_seen_by(runner: &GameRunner, viewer: PlayerId) -> Vec<ObjectId> {
    filter_state_for_viewer(runner.state(), viewer).last_created_token_ids
}

#[test]
fn nobody_learns_which_card_weftwinder_put_into_the_library() {
    let (mut runner, ids) = game(&[("Sliver Weftwinder", Zone::Hand)]);
    runner
        .cast(ids[0])
        .alternative_cast(AlternativeCastDecision::Normal)
        .commit();
    let events = resolve_all(&mut runner);
    let (card, name) = conjured(&events).expect("Weftwinder conjures a Sliver");
    assert_eq!(runner.state().objects[&card].zone, Zone::Library);
    assert_eq!(runner.state().last_created_token_ids, [card]);

    for viewer in [P0, P1, SPECTATOR] {
        assert!(!conjure_event_reaches(&runner, &events, viewer));
        assert!(created_ids_seen_by(&runner, viewer).is_empty());
        let view = filter_state_for_viewer(runner.state(), viewer);
        assert_ne!(view.objects[&card].name, name);
    }
    let line = conjure_log_line(&runner, &events, card);
    assert!(line.starts_with("Conjured: a card into"), "{line}");
    assert!(!line.contains(&name));
}

#[test]
fn a_card_drafted_into_hand_is_shown_only_to_its_owner() {
    let (mut runner, ids) = game(&[
        ("Key to the Archive", Zone::Hand),
        ("Divination", Zone::Hand),
    ]);
    runner.cast(ids[0]).commit();
    let events = resolve_all(&mut runner);
    let (card, name) = conjured(&events).expect("Key drafts a card");
    assert_eq!(runner.state().objects[&card].zone, Zone::Hand);
    assert_eq!(runner.state().last_created_token_ids, [card]);

    assert!(conjure_event_reaches(&runner, &events, P0));
    for viewer in [P1, SPECTATOR] {
        assert!(!conjure_event_reaches(&runner, &events, viewer));
    }
    for viewer in [P0, P1, SPECTATOR] {
        assert!(created_ids_seen_by(&runner, viewer).is_empty());
    }
    let line = conjure_log_line(&runner, &events, card);
    assert!(line.starts_with("Conjured: a card into"), "{line}");
    assert!(!line.contains(&name));
}

#[test]
fn a_card_the_instruction_names_stays_named_in_the_log() {
    let (mut runner, ids) = game(&[
        ("Hollowhenge Wrangler", Zone::Battlefield),
        ("Forest", Zone::Hand),
    ]);
    let mut events = runner
        .act(GameAction::ActivateAbility {
            source_id: ids[0],
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Wrangler's ability can be activated")
        .events;
    if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
        events.extend(
            runner
                .act(GameAction::SelectCards {
                    cards: vec![ids[1]],
                })
                .expect("the Forest pays the discard")
                .events,
        );
    }
    events.extend(resolve_all(&mut runner));
    let (card, name) = conjured(&events).expect("Wrangler conjures its card");
    assert_eq!(name, "Hollowhenge Beast");
    assert_eq!(runner.state().objects[&card].zone, Zone::Hand);

    assert!(conjure_event_reaches(&runner, &events, P0));
    assert!(!conjure_event_reaches(&runner, &events, P1));
    let line = conjure_log_line(&runner, &events, card);
    assert!(
        line.starts_with("Conjured: Hollowhenge Beast into"),
        "{line}"
    );
}

#[test]
fn a_duplicate_of_a_card_in_hand_is_not_named_in_the_log() {
    let (mut runner, ids) = game(&[
        ("Kithkin Brinefarer", Zone::Battlefield),
        ("Divination", Zone::Hand),
        ("Kithkin Zealot", Zone::Library),
    ]);
    let library = &mut runner.state_mut().players[0].library;
    library.retain(|id| *id != ids[2]);
    library.push_front(ids[2]);
    runner.cast(ids[1]).commit();
    let events = resolve_all(&mut runner);
    let (card, name) = conjured(&events).expect("Brinefarer duplicates the drawn Kithkin");
    assert_eq!(name, "Kithkin Zealot");

    assert!(conjure_event_reaches(&runner, &events, P0));
    assert!(!conjure_event_reaches(&runner, &events, P1));
    let line = conjure_log_line(&runner, &events, card);
    assert!(line.starts_with("Conjured: a card into"), "{line}");
}

#[test]
fn a_perpetual_change_does_not_mark_the_conjured_card_in_the_library() {
    let (mut runner, ids) = game(&[("Jessie Zane, Fangbringer", Zone::Hand)]);
    runner.cast(ids[0]).commit();
    let events = resolve_all(&mut runner);
    let (card, name) = conjured(&events).expect("Jessie Zane conjures her card");
    assert_eq!(name, "Ambush Viper");
    let viper = &runner.state().objects[&card];
    assert_eq!(viper.zone, Zone::Library);
    assert!(!viper.perpetual_mods.is_empty());
    for viewer in [P0, P1, SPECTATOR] {
        let view = filter_state_for_viewer(runner.state(), viewer);
        assert!(view.objects[&card].perpetual_mods.is_empty());
    }
}

/// A saved game can hold an event written before the audience was recorded.
#[test]
fn an_older_conjure_event_is_shown_to_nobody() {
    let (runner, ids) = game(&[("Divination", Zone::Hand)]);
    let event: GameEvent = serde_json::from_value(serde_json::json!({
        "type": "ObjectConjured",
        "data": { "object_id": ids[0], "name": "Divination" }
    }))
    .expect("the older event still loads");
    for viewer in [P0, P1, SPECTATOR] {
        assert!(!conjure_event_reaches(
            &runner,
            std::slice::from_ref(&event),
            viewer
        ));
    }
    assert_eq!(
        conjure_log_line(&runner, &[event], ids[0]),
        "Conjured: a card"
    );
}
