//! Tests for the Conspiracy runtime (CR 905 / CR 702.106). Declared from
//! `game/mod.rs` so `conspiracy.rs` stays implementation-only (no inline tests).
//!
//! These exercise the building blocks directly: the `CoreType::Conspiracy`
//! round-trip, the command-zone source predicate, the game-start placement
//! (face up vs hidden-agenda face down), the controller=owner reseat (CR 905.5),
//! the hidden-agenda reveal (CR 905.4a + CR 702.106), the `synthesize_conspiracy`
//! zone stamping (CR 113.6b), and the static-source-index inclusion that makes a
//! face-up conspiracy's command-zone continuous statics gather like an emblem's.

use super::conspiracy::{
    agenda_name_count, apply_face_down_conspiracy_characteristics, card_has_hidden_agenda,
    conspiracies_in_command_zone, functions_from_command_zone, is_conspiracy,
    start_with_conspiracy, turn_hidden_agenda_face_up,
};
use super::filter::{matches_target_filter, matches_target_filter_for_zone, FilterContext};
use super::functioning_abilities::{
    active_static_definitions, active_trigger_definitions, game_functioning_statics,
};
use super::morph::{turn_face_up_offer, turn_face_up_prepare, TurnFaceUpOffer};
use crate::database::synthesis::synthesize_conspiracy;
use crate::types::ability::{
    AbilityDefinition, AbilityKind, Effect, ReplacementDefinition, StaticDefinition, TargetFilter,
    TriggerDefinition,
};
use crate::types::card::CardFace;
use crate::types::card_type::CoreType;
use crate::types::game_state::{GameState, StaticSourceIndex};
use crate::types::identifiers::{CardId, ObjectId};
use crate::types::player::PlayerId;
use crate::types::replacements::ReplacementEvent;
use crate::types::statics::StaticMode;
use crate::types::triggers::TriggerMode;
use crate::types::zones::Zone;
use std::str::FromStr;
use std::sync::Arc;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

/// Build a `CardFace` for a conspiracy carrying the given statics/triggers, then
/// run `synthesize_conspiracy` (the production stamping step) so the
/// trigger/static zones reflect the real card-build path.
fn synthesized_conspiracy_face(
    statics: Vec<StaticDefinition>,
    triggers: Vec<TriggerDefinition>,
) -> CardFace {
    let mut face = CardFace::default();
    face.card_type.core_types.push(CoreType::Conspiracy);
    face.static_abilities = statics;
    face.triggers = triggers;
    synthesize_conspiracy(&mut face);
    face
}

/// Create a conspiracy object owned by `owner`, applying a synthesized face's
/// definitions. The object is created in `state.objects` only — NOT placed in
/// any zone vector; the caller (or `start_with_conspiracy`) decides placement.
/// `face_down` and `controller` are left at the `GameObject::new` defaults
/// (face up, controller == owner) so individual tests can override them.
fn create_conspiracy_object(
    state: &mut GameState,
    name: &str,
    face: &CardFace,
    owner: PlayerId,
) -> ObjectId {
    let id = ObjectId(state.next_object_id);
    state.next_object_id += 1;
    let mut obj = crate::game::game_object::GameObject::new(
        id,
        CardId(id.0),
        owner,
        name.to_string(),
        Zone::Command,
    );
    obj.card_types = face.card_type.clone();
    for st in &face.static_abilities {
        obj.static_definitions.push(st.clone());
    }
    for trig in &face.triggers {
        obj.trigger_definitions.push(trig.clone());
    }
    state.objects.insert(id, obj);
    id
}

/// A vanilla face-up command-zone continuous static (no extra zone designation
/// beyond what `synthesize_conspiracy` stamps).
fn continuous_static() -> StaticDefinition {
    StaticDefinition::new(StaticMode::Continuous)
}

// ---------------------------------------------------------------------------
// CoreType round-trip
// ---------------------------------------------------------------------------

#[test]
fn coretype_conspiracy_roundtrip() {
    // CR 905: Conspiracy is a nontraditional, non-permanent card type that
    // offers no protection quality.
    assert_eq!(CoreType::Conspiracy.to_string(), "Conspiracy");
    assert_eq!(CoreType::from_str("Conspiracy"), Ok(CoreType::Conspiracy));
    assert_eq!(CoreType::Conspiracy.protection_quality_str(), None);
    assert!(!CoreType::Conspiracy.is_permanent_type());

    // serde round-trip.
    let json = serde_json::to_string(&CoreType::Conspiracy).unwrap();
    let back: CoreType = serde_json::from_str(&json).unwrap();
    assert_eq!(back, CoreType::Conspiracy);
}

// ---------------------------------------------------------------------------
// Identification + command-zone source predicate
// ---------------------------------------------------------------------------

#[test]
fn is_conspiracy_identifies_conspiracy_cards() {
    let mut state = GameState::new_two_player(7);
    let face = synthesized_conspiracy_face(vec![], vec![]);
    let consp = create_conspiracy_object(&mut state, "Worldknit", &face, P0);
    assert!(is_conspiracy(state.objects.get(&consp).unwrap()));

    let mut creature_face = CardFace::default();
    creature_face.card_type.core_types.push(CoreType::Creature);
    let creature = create_conspiracy_object(&mut state, "Grizzly Bears", &creature_face, P0);
    assert!(!is_conspiracy(state.objects.get(&creature).unwrap()));
}

#[test]
fn functions_from_command_zone_face_up_only() {
    let mut state = GameState::new_two_player(7);
    let face = synthesized_conspiracy_face(vec![], vec![]);
    let id = create_conspiracy_object(&mut state, "Worldknit", &face, P0);

    // Face up in the command zone → functions (CR 905.4).
    state.command_zone.push_back(id);
    assert!(functions_from_command_zone(state.objects.get(&id).unwrap()));

    // Face down (hidden agenda, CR 905.4a) → does not yet function.
    state.objects.get_mut(&id).unwrap().face_down = true;
    assert!(!functions_from_command_zone(
        state.objects.get(&id).unwrap()
    ));

    // Not in the command zone → does not function from it.
    state.objects.get_mut(&id).unwrap().face_down = false;
    state.objects.get_mut(&id).unwrap().zone = Zone::Battlefield;
    assert!(!functions_from_command_zone(
        state.objects.get(&id).unwrap()
    ));

    // Non-conspiracy command-zone object (e.g. a commander) → not a conspiracy
    // source.
    let mut cmdr_face = CardFace::default();
    cmdr_face.card_type.core_types.push(CoreType::Creature);
    let cmdr = create_conspiracy_object(&mut state, "Commander", &cmdr_face, P0);
    assert!(!functions_from_command_zone(
        state.objects.get(&cmdr).unwrap()
    ));
}

// ---------------------------------------------------------------------------
// Game-start placement (CR 905.4 / CR 905.4a / CR 905.5)
// ---------------------------------------------------------------------------

#[test]
fn start_with_conspiracy_face_up_reseats_controller_to_owner() {
    let mut state = GameState::new_two_player(7);
    let face = synthesized_conspiracy_face(vec![], vec![]);
    let id = create_conspiracy_object(&mut state, "Power Play", &face, P0);
    // Deliberately set a wrong controller to prove CR 905.5 reseats it.
    state.objects.get_mut(&id).unwrap().controller = P1;

    start_with_conspiracy(&mut state, id, false);

    let obj = state.objects.get(&id).unwrap();
    assert_eq!(obj.zone, Zone::Command);
    assert!(!obj.face_down, "CR 905.4: non-hidden-agenda starts face up");
    assert_eq!(obj.controller, P0, "CR 905.5: owner is the controller");
    assert!(state.command_zone.contains(&id));
}

#[test]
fn start_with_conspiracy_hidden_agenda_starts_face_down() {
    let mut state = GameState::new_two_player(7);
    let face = synthesized_conspiracy_face(vec![], vec![]);
    let id = create_conspiracy_object(&mut state, "Secret Summoning", &face, P0);

    start_with_conspiracy(&mut state, id, true);

    let obj = state.objects.get(&id).unwrap();
    assert_eq!(obj.zone, Zone::Command);
    assert!(obj.face_down, "CR 905.4a: hidden agenda starts face down");
    assert!(state.command_zone.contains(&id));
}

#[test]
fn start_with_conspiracy_does_not_duplicate_command_zone_entry() {
    let mut state = GameState::new_two_player(7);
    let face = synthesized_conspiracy_face(vec![], vec![]);
    let id = create_conspiracy_object(&mut state, "Worldknit", &face, P0);

    start_with_conspiracy(&mut state, id, false);
    start_with_conspiracy(&mut state, id, false);

    assert_eq!(state.command_zone.iter().filter(|&&x| x == id).count(), 1);
}

// ---------------------------------------------------------------------------
// Listing controlled, functioning conspiracies (CR 905.4 / CR 905.5)
// ---------------------------------------------------------------------------

#[test]
fn conspiracies_in_command_zone_filters_face_down_and_other_controllers() {
    let mut state = GameState::new_two_player(7);
    let face = synthesized_conspiracy_face(vec![], vec![]);

    let up = create_conspiracy_object(&mut state, "Worldknit", &face, P0);
    start_with_conspiracy(&mut state, up, false);

    let hidden = create_conspiracy_object(&mut state, "Secret Summoning", &face, P0);
    start_with_conspiracy(&mut state, hidden, true);

    let opponent = create_conspiracy_object(&mut state, "Power Play", &face, P1);
    start_with_conspiracy(&mut state, opponent, false);

    let p0 = conspiracies_in_command_zone(&state, P0);
    assert_eq!(p0, vec![up], "only P0's face-up conspiracy");

    let p1 = conspiracies_in_command_zone(&state, P1);
    assert_eq!(p1, vec![opponent]);
}

// ---------------------------------------------------------------------------
// Hidden-agenda reveal (CR 905.4a + CR 702.106)
// ---------------------------------------------------------------------------

#[test]
fn turn_hidden_agenda_face_up_reveals_and_is_guarded() {
    let mut state = GameState::new_two_player(7);
    let face = synthesized_conspiracy_face(vec![], vec![]);
    let id = create_conspiracy_object(&mut state, "Secret Summoning", &face, P0);
    start_with_conspiracy(&mut state, id, true);

    // An opponent cannot turn it face up.
    assert!(!turn_hidden_agenda_face_up(
        &mut state,
        id,
        P1,
        &mut Vec::new()
    ));
    assert!(state.objects.get(&id).unwrap().face_down);

    // CR 116.2j: the free action is offered outside the paid turn-face-up
    // authority, which only ever reports paid-cost sources.
    assert_eq!(turn_face_up_offer(&state, P1, id), None);
    assert_eq!(
        turn_face_up_offer(&state, P0, id),
        Some(TurnFaceUpOffer::Ready)
    );
    assert!(turn_face_up_prepare(&state, id, P0).is_err());

    // The controller can.
    assert!(turn_hidden_agenda_face_up(
        &mut state,
        id,
        P0,
        &mut Vec::new()
    ));
    assert!(!state.objects.get(&id).unwrap().face_down);

    // Already face up → no-op.
    assert!(!turn_hidden_agenda_face_up(
        &mut state,
        id,
        P0,
        &mut Vec::new()
    ));
}

// ---------------------------------------------------------------------------
// Synthesis stamping (CR 113.6b)
// ---------------------------------------------------------------------------

#[test]
fn synthesize_conspiracy_stamps_command_zone_on_abilities() {
    let static_def = continuous_static();
    let trigger = TriggerDefinition::new(TriggerMode::SpellCast);
    let face = synthesized_conspiracy_face(vec![static_def], vec![trigger]);

    assert!(
        face.static_abilities[0]
            .active_zones
            .contains(&Zone::Command),
        "CR 113.6b: conspiracy statics function from the command zone"
    );
    assert!(
        face.triggers[0].trigger_zones.contains(&Zone::Command),
        "CR 113.6b: conspiracy triggers function from the command zone"
    );
}

#[test]
fn synthesize_conspiracy_ignores_non_conspiracy_faces() {
    let mut face = CardFace::default();
    face.card_type.core_types.push(CoreType::Creature);
    face.static_abilities = vec![continuous_static()];
    synthesize_conspiracy(&mut face);
    assert!(!face.static_abilities[0]
        .active_zones
        .contains(&Zone::Command));
}

#[test]
fn face_down_conspiracy_opt_in_abilities_do_not_function() {
    let mut state = GameState::new_two_player(7);
    let face = synthesized_conspiracy_face(
        vec![continuous_static()],
        vec![TriggerDefinition::new(TriggerMode::SpellCast)],
    );
    let id = create_conspiracy_object(&mut state, "Secret Summoning", &face, P0);
    start_with_conspiracy(&mut state, id, true);

    let obj = state.objects.get(&id).unwrap();
    assert_eq!(
        active_static_definitions(&state, obj).count(),
        0,
        "CR 905.4a: a face-down hidden-agenda conspiracy's statics do not function"
    );
    assert_eq!(
        active_trigger_definitions(&state, obj).count(),
        0,
        "CR 905.4a: a face-down hidden-agenda conspiracy's triggers do not function"
    );
    assert!(
        !game_functioning_statics(&state).any(|(source, _)| source.id == id),
        "the game-scope static iterator must also exclude face-down conspiracies"
    );
}

#[test]
fn face_up_conspiracy_opt_in_abilities_function() {
    let mut state = GameState::new_two_player(7);
    let face = synthesized_conspiracy_face(
        vec![continuous_static()],
        vec![TriggerDefinition::new(TriggerMode::SpellCast)],
    );
    let id = create_conspiracy_object(&mut state, "Worldknit", &face, P0);
    start_with_conspiracy(&mut state, id, false);

    let obj = state.objects.get(&id).unwrap();
    assert_eq!(active_static_definitions(&state, obj).count(), 1);
    assert_eq!(active_trigger_definitions(&state, obj).count(), 1);
    assert!(game_functioning_statics(&state).any(|(source, _)| source.id == id));
}

// ---------------------------------------------------------------------------
// Static-source-index inclusion — the layer-gather seam (CR 611.2 / CR 114.3)
// ---------------------------------------------------------------------------

#[test]
fn face_up_conspiracy_with_continuous_static_is_indexed_as_command_source() {
    let mut state = GameState::new_two_player(7);
    let face = synthesized_conspiracy_face(vec![continuous_static()], vec![]);
    let id = create_conspiracy_object(&mut state, "Worldknit", &face, P0);
    start_with_conspiracy(&mut state, id, false);

    StaticSourceIndex::rebuild_from_state(&mut state);
    assert!(
        state.static_source_index.command_sources.contains(&id),
        "a face-up conspiracy that sources a continuous effect is a command-zone generator"
    );
}

#[test]
fn face_down_conspiracy_is_not_indexed_as_command_source() {
    let mut state = GameState::new_two_player(7);
    let face = synthesized_conspiracy_face(vec![continuous_static()], vec![]);
    let id = create_conspiracy_object(&mut state, "Secret Summoning", &face, P0);
    start_with_conspiracy(&mut state, id, true);

    StaticSourceIndex::rebuild_from_state(&mut state);
    assert!(
        !state.static_source_index.command_sources.contains(&id),
        "CR 905.4a: a face-down hidden-agenda conspiracy does not yet function"
    );
}

#[test]
fn card_has_hidden_agenda_detects_agenda_text() {
    let mut face = CardFace::default();
    face.card_type.core_types.push(CoreType::Conspiracy);
    face.oracle_text =
        Some("Hidden agenda (Start the game with this conspiracy face down...)".to_string());
    assert!(card_has_hidden_agenda(&face));

    face.oracle_text =
        Some("Double agenda (Start the game with this conspiracy face down...)".to_string());
    assert!(card_has_hidden_agenda(&face));

    assert_eq!(agenda_name_count(&face), 2);

    face.oracle_text = Some("At the beginning of your upkeep, draw a card.".to_string());
    assert!(!card_has_hidden_agenda(&face));
    assert_eq!(agenda_name_count(&face), 0);

    // An agenda is a keyword line, not any mention of the words.
    face.oracle_text = Some("Reveal your hidden agenda.".to_string());
    assert_eq!(agenda_name_count(&face), 0);

    // Non-conspiracy with "hidden agenda" in text is not a hidden agenda conspiracy
    let mut creature_face = CardFace::default();
    creature_face.card_type.core_types.push(CoreType::Creature);
    creature_face.oracle_text = Some("Hidden agenda".to_string());
    assert!(!card_has_hidden_agenda(&creature_face));
}

/// CR 315.5b: a face-down conspiracy's printed name, type, and abilities are not
/// available to anything until it is turned face up, while the internal identity
/// that reveal and eligibility read survives.
#[test]
fn face_down_conspiracy_has_no_characteristics_until_turned_up() {
    let mut state = GameState::new_two_player(7);
    let cda = StaticDefinition::new(StaticMode::from_str("Continuous").unwrap());
    let mut face = synthesized_conspiracy_face(vec![cda], vec![]);
    face.name = "Brago's Favor".to_string();
    face.mana_cost = crate::types::mana::ManaCost::generic(1);
    let id = create_conspiracy_object(&mut state, "Brago's Favor", &face, P0);
    // The production face application, which the reveal snapshot reads back.
    crate::game::printed_cards::apply_card_face_to_object(
        state.objects.get_mut(&id).unwrap(),
        &face,
    );
    start_with_conspiracy(&mut state, id, true);

    let named = TargetFilter::Named {
        name: "Brago's Favor".to_string(),
    };
    let ctx = FilterContext::from_source(&state, id);
    assert!(!matches_target_filter(&state, id, &named, &ctx));
    assert!(
        !matches_target_filter_for_zone(&state, id, Zone::Command, &named, &ctx),
        "CR 315.5b: the command-zone filter path reads no printed name either"
    );

    let obj = state.objects.get(&id).unwrap();
    assert!(is_conspiracy(obj), "internal identity survives");
    assert!(obj.name.is_empty());
    assert!(obj.card_types.core_types.is_empty());
    assert!(obj.static_definitions.is_empty());
    assert_eq!(obj.mana_cost, crate::types::mana::ManaCost::NoCost);
    assert!(
        active_static_definitions(&state, obj).next().is_none(),
        "CR 315.5b: nothing to admit to the layer gather while face down"
    );

    assert!(turn_hidden_agenda_face_up(
        &mut state,
        id,
        P0,
        &mut Vec::new()
    ));
    let ctx = FilterContext::from_source(&state, id);
    assert!(matches_target_filter(&state, id, &named, &ctx));
    assert!(matches_target_filter_for_zone(
        &state,
        id,
        Zone::Command,
        &named,
        &ctx
    ));
    let obj = state.objects.get(&id).unwrap();
    assert_eq!(obj.name, "Brago's Favor");
    assert!(obj.card_types.core_types.contains(&CoreType::Conspiracy));
    assert_eq!(obj.static_definitions.len(), 1);
}

#[test]
fn face_down_conspiracy_visibility_redacted_for_opponent_revealed_for_controller() {
    // One marker per kind of rules payload a conspiracy's face can carry, so the
    // serialized checks below cover every definition list and not just the name.
    const RULES_PAYLOAD: [&str; 4] = [
        "static-rules-payload",
        "trigger-rules-payload",
        "replacement-rules-payload",
        "ability-rules-payload",
    ];
    let mut state = GameState::new_two_player(7);
    let cda = StaticDefinition::new(StaticMode::from_str("Continuous").unwrap())
        .description(RULES_PAYLOAD[0].to_string());
    let trigger =
        TriggerDefinition::new(TriggerMode::SpellCast).description(RULES_PAYLOAD[1].to_string());
    let mut face = synthesized_conspiracy_face(vec![cda], vec![trigger]);
    face.replacements = vec![ReplacementDefinition::new(ReplacementEvent::Moved)
        .description(RULES_PAYLOAD[2].to_string())];
    face.abilities = vec![AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::unimplemented("Marker", "marker"),
    )
    .description(RULES_PAYLOAD[3].to_string())];
    face.name = "Brago's Favor".to_string();
    face.mana_cost = crate::types::mana::ManaCost::generic(1);
    let id = create_conspiracy_object(&mut state, "Brago's Favor", &face, P0);
    crate::game::printed_cards::apply_card_face_to_object(
        state.objects.get_mut(&id).unwrap(),
        &face,
    );
    start_with_conspiracy(&mut state, id, true);

    // Controller projection sees the face-down conspiracy revealed
    let p0_view = crate::game::visibility::filter_state_for_viewer(&state, P0);
    let p0_card = p0_view.objects.get(&id).unwrap();
    assert_eq!(p0_card.name, "Brago's Favor");
    assert!(p0_card.is_conspiracy);
    assert!(p0_card
        .card_types
        .core_types
        .contains(&CoreType::Conspiracy));

    // Opponent projection has identity and rules payload redacted
    let p1_view = crate::game::visibility::filter_state_for_viewer(&state, P1);
    let p1_card = p1_view.objects.get(&id).unwrap();
    assert_eq!(p1_card.name, crate::game::visibility::HIDDEN_CARD_NAME);
    assert!(
        p1_card.is_conspiracy,
        "preserves public display classification"
    );
    assert!(
        p1_card.card_types.core_types.is_empty(),
        "characteristics redacted"
    );
    assert!(p1_card.static_definitions.is_empty(), "statics redacted");
    assert!(p1_card.trigger_definitions.is_empty(), "triggers redacted");
    assert!(
        p1_card.replacement_definitions.is_empty(),
        "replacements redacted"
    );
    assert!(p1_card.abilities.is_empty(), "abilities redacted");
    assert_eq!(p1_card.mana_cost, crate::types::mana::ManaCost::NoCost);

    // Serialization for opponent and unseated observer does not leak name or statics
    for viewer in [Some(P1), None] {
        let wire = serde_json::to_string(&crate::game::derived_views::ClientGameStateRef::wrap(
            &state, viewer,
        ))
        .expect("wire state serializes");
        assert!(!wire.contains("Brago's Favor"), "viewer {viewer:?}");
        assert!(!wire.contains("Continuous"), "viewer {viewer:?}");
        // The engine-authored display classification is not a characteristic, so
        // the client can still seat a face-down conspiracy in its dock without
        // learning which card it is.
        assert!(
            wire.contains("\"is_conspiracy\":true"),
            "display classification for viewer {viewer:?}"
        );
        for payload in RULES_PAYLOAD {
            assert!(!wire.contains(payload), "{payload} for viewer {viewer:?}");
        }
    }

    // Turn face up
    assert!(turn_hidden_agenda_face_up(
        &mut state,
        id,
        P0,
        &mut Vec::new()
    ));

    // Now opponent also sees the card
    let p1_view_after = crate::game::visibility::filter_state_for_viewer(&state, P1);
    let p1_card_after = p1_view_after.objects.get(&id).unwrap();
    assert_eq!(p1_card_after.name, "Brago's Favor");
    assert_eq!(p1_card_after.static_definitions.len(), 1);
    // Reach guard: the same markers do serialize once the card is public, so their
    // absence above is the redaction and not a field the wire never carries.
    let wire = serde_json::to_string(&crate::game::derived_views::ClientGameStateRef::wrap(
        &state,
        Some(P1),
    ))
    .expect("wire state serializes");
    for payload in RULES_PAYLOAD {
        assert!(wire.contains(payload), "{payload} after the turn-up");
    }
    assert!(p1_card_after
        .card_types
        .core_types
        .contains(&CoreType::Conspiracy));
}

/// CR 315.5b: a face-down conspiracy has no triggers, so it has no trigger
/// origins either.
///
/// A conspiracy is a printed card and carries no list of origins today, so no
/// real board reaches this. The object is built by hand to check that this
/// function empties both lists, as turning a permanent face down does. Brago's
/// Favor prints no trigger; the one here is invented. The nearest printed card is
/// Marchesa's Surprise Party ("During your end step, if you meet the condition,
/// you may reveal your choice and turn this card face down").
#[test]
fn face_down_conspiracy_keeps_no_trigger_origins() {
    let mut state = GameState::new_two_player(42);
    let id = create_conspiracy_object(
        &mut state,
        "Brago's Favor",
        &synthesized_conspiracy_face(Vec::new(), Vec::new()),
        P0,
    );
    let obj = state.objects.get_mut(&id).unwrap();
    obj.install_copiable_trigger_base_definitions(
        Arc::new(vec![TriggerDefinition::new(TriggerMode::Phase)]),
        Arc::new(vec![None]),
    )
    .unwrap();

    apply_face_down_conspiracy_characteristics(obj);

    assert!(obj.base_trigger_definitions.is_empty());
    assert!(obj.base_trigger_printed_origins.is_empty());
    assert_eq!(obj.validate_trigger_definitions(), Ok(()));
}
