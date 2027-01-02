use crate::database::card_db::CardDbHandle;
use crate::database::synthesis::KeywordTriggerInstaller;
use crate::database::CardDatabase;
use crate::game::object_reads::Reader;
use crate::types::ability::{
    AbilityDefinition, ChoiceType, ConjureSource, ContinuousModification, CopiableValues, Effect,
    PerpetualModification, PtValue, QuantityExpr, ReplacementCondition, ReplacementDefinition,
    ReplacementMode, ResolvedAbility, RestrictionExpiry, SolveCondition, StaticDefinition,
    TargetFilter, TriggerCondition, TriggerDefinition, TriggerDefinitionOccurrenceRef,
    TriggerPrintedOrigin,
};
// `VoteSubject` is NOT re-imported here: `mod tests`'s only use of it
// (`crate::types::ability::VoteSubject::Named`) is fully qualified, so a gated
// import would be an `unused_imports` error.
#[cfg(test)]
use crate::types::ability::CounterSourceRider;
use crate::types::ability_visit::{
    visit_ability_def, visit_continuous_mod, visit_effect, visit_replacement, visit_static,
    visit_trigger,
};
use crate::types::card::{CardFace, CardLayout, LayoutKind, PrintedCardRef, PrintedLoyalty};
use crate::types::card_type::{CardType, CoreType};
use crate::types::counter::CounterType;
use crate::types::format::GameFormat;
use crate::types::game_state::{
    GameState, LiminalEntrant, MeldPairRecord, OutsideGameFaces, OutsideGamePrintedFaces,
    PendingCastOwner, StackEntryKind,
};
use crate::types::identifiers::ObjectId;
use crate::types::keywords::Keyword;
use crate::types::mana::{ManaColor, ManaCost, ManaCostShard};
use crate::types::replacements::ReplacementEvent;
use crate::types::zones::Zone;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;

use super::effects::spellbook::recover_spellbook_lists;
use super::game_object::{BackFaceData, CaseState, GameObject};
use super::layers::{filter_names_single_object, transient_effect_is_live};
use super::morph::apply_face_down_creature_characteristics;
use super::public_state::{
    bump_state_revision, finalize_public_state, mark_public_state_all_dirty,
};

/// Controls whether card-database rehydration may publish a state immediately.
///
/// Persisted-game restore must defer publication until the restore owner has
/// installed every runtime-only field and the engine has completed its single
/// restore finalization boundary. Ordinary in-memory callers retain the
/// immediate behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardDbRehydrationFinalization {
    Immediate,
    Defer,
}

/// CR 205.3m: Look up printed core types for a card name from deck-pool faces or
/// the card-face registry when a runtime `GameObject` lacks characteristic data.
pub fn printed_core_types_for_name<'a>(state: &'a GameState, name: &str) -> Option<&'a [CoreType]> {
    let key = name.to_lowercase();
    if let Some(face) = state.card_face_registry.get(&key) {
        return Some(&face.card_type.core_types);
    }
    for pool in &state.deck_pools {
        for entries in [
            pool.registered_main.as_ref(),
            pool.registered_sideboard.as_ref(),
            pool.current_main.as_ref(),
            pool.current_sideboard.as_ref(),
            pool.registered_companion.as_ref(),
            pool.current_companion.as_ref(),
            pool.registered_commander.as_ref(),
            pool.current_commander.as_ref(),
        ] {
            for entry in entries {
                if entry.card.name.eq_ignore_ascii_case(name) {
                    return Some(&entry.card.card_type.core_types);
                }
            }
        }
    }
    None
}

/// CR 205.3m + CR 608.2c: Whether an object matches a core card type, including
/// printed-type fallback for name-only library objects (issue #1604 class).
pub fn object_has_core_type(state: &GameState, object_id: ObjectId, card_type: CoreType) -> bool {
    let Some(obj) = state.objects.get(&object_id) else {
        return false;
    };
    if obj.card_types.core_types.contains(&card_type) {
        return true;
    }
    printed_core_types_for_name(state, &obj.name).is_some_and(|types| types.contains(&card_type))
}

pub fn printed_ref_from_face(card_face: &CardFace) -> Option<PrintedCardRef> {
    card_face
        .scryfall_oracle_id
        .as_ref()
        .map(|oracle_id| PrintedCardRef {
            oracle_id: oracle_id.clone(),
            face_name: card_face.name.clone(),
        })
}

/// The faces `db` holds for the printed card `identity` names: the named face,
/// then the card's other face when it has one.
pub(crate) fn printed_ref_faces<'a>(
    db: &'a CardDatabase,
    identity: &PrintedCardRef,
) -> impl Iterator<Item = &'a CardFace> + 'a {
    db.get_face_by_printed_ref(identity)
        .into_iter()
        .chain(db.get_other_face_by_printed_ref(identity))
}

/// CR 400.11b: effects can bring cards into the game from outside it; the
/// saved face is what was recorded, the database holds the current parse, and
/// either can be what the game runs. Yields `saved` first, then, with a
/// database, the current faces of the same card: by its printed identity when
/// the saved face has one, otherwise by its name.
pub(crate) fn outside_card_faces<'a>(
    saved: &'a CardFace,
    db: Option<&'a CardDatabase>,
) -> impl Iterator<Item = &'a CardFace> + 'a {
    let current = db.map(|db| match printed_ref_from_face(saved) {
        Some(identity) => printed_ref_faces(db, &identity).collect(),
        None => db
            .get_by_name(&saved.name)
            .map(|rules| crate::database::synthesis::layout_faces(&rules.layout))
            .unwrap_or_default(),
    });
    std::iter::once(saved).chain(current.into_iter().flatten())
}

fn printed_colors_from_face(card_face: &CardFace) -> Vec<ManaColor> {
    if let Some(colors) = &card_face.color_override {
        return colors.clone();
    }
    // CR 702.114a + CR 604.3: Devoid is a characteristic-defining ability
    // ("this object is colorless") that functions in all zones. MTGJSON normally
    // supplies `color_override: Some([])` for devoid cards, so this branch is only
    // a missing-data backstop; explicit color overrides remain authoritative.
    if card_face
        .keywords
        .iter()
        .any(|k| matches!(k, Keyword::Devoid))
    {
        return Vec::new();
    }
    derive_colors_from_mana_cost(&card_face.mana_cost)
}

pub fn apply_card_face_to_object(obj: &mut GameObject, card_face: &CardFace) {
    // A deck entry can carry a face that was not read from the card data.
    let card_face = &*crate::database::card_db::with_spellbook_lists(card_face);
    // CR 400.7 + CR 614.3: refreshing printed characteristics does not move
    // this object to a new zone, so preserve its installed resolution
    // replacements with their duration and consumption state intact.
    let carried_live_replacements = obj.replacement_definitions.clone();
    // CR 717.2b: capture the pre-call init flag so we can distinguish
    // first-time face application from re-application by
    // `rehydrate_game_from_card_db`. Used below to gate `class_level` seeding.
    let was_initialized = obj.base_characteristics_initialized;

    let power = parse_pt(&card_face.power);
    let toughness = parse_pt(&card_face.toughness);
    let printed_loyalty = PrintedLoyalty::from_raw(card_face.loyalty.as_deref());
    let loyalty = printed_loyalty.map(PrintedLoyalty::off_stack_value);
    // CR 310.4a: Printed defense number for battles.
    let defense = card_face
        .defense
        .as_ref()
        .and_then(|value| value.parse::<u32>().ok());
    let keywords = card_face.keywords.clone();
    let color = printed_colors_from_face(card_face);

    obj.name = card_face.name.clone();
    obj.set_power(power);
    obj.set_toughness(toughness);
    // CR 306.5b: `obj.loyalty` here is the face's printed loyalty, stored as
    // base data. The live loyalty-counter map is seeded only when the object
    // enters the battlefield, through the CR 614.1c intrinsic replacement
    // channel (`enter_with_counters` on the ZoneChange ProposedEvent).
    obj.set_loyalty(loyalty);
    obj.printed_loyalty = printed_loyalty;
    // CR 310.4a: `obj.defense` is the face's printed defense, stored as base
    // data. Defense counters are seeded through the CR 614.1c intrinsic
    // replacement when the battle enters the battlefield.
    obj.set_defense(defense);
    obj.card_types = card_face.card_type.clone();
    if card_face
        .card_type
        .core_types
        .contains(&crate::types::card_type::CoreType::Conspiracy)
    {
        obj.is_conspiracy = true;
    }
    obj.mana_cost = card_face.mana_cost.clone();
    obj.replace_keywords(keywords.clone());
    let mut abilities = card_face.abilities.clone();
    for ability in &mut abilities {
        ability.normalize_parsed_replacement_flags();
    }
    let mut replacements = card_face.replacements.clone();
    for replacement in &mut replacements {
        replacement.fix_legacy_parse_time_consumed_flag();
    }
    obj.base_replacement_definitions = Arc::new(replacements);
    obj.replacement_definitions =
        crate::game::game_object::reseed_replacements_carrying_resolution_effects(
            &carried_live_replacements,
            &obj.base_replacement_definitions,
        );
    obj.abilities = Arc::new(abilities.clone());
    obj.static_definitions = card_face.static_abilities.clone().into();
    obj.static_grant_timestamps.clear();
    // CR 702.148a-b: Carry the cleave-cost ability set onto the object so the
    // casting flow can swap it in when the spell is cast for its cleave cost.
    obj.cleave_variant = card_face.cleave_variant.clone();
    obj.color = color.clone();
    obj.set_copiable_base_power(power);
    obj.set_copiable_base_toughness(toughness);
    obj.set_layer_base_power(power);
    obj.set_layer_base_toughness(toughness);
    obj.base_name = card_face.name.clone();
    obj.base_loyalty = loyalty;
    obj.base_printed_loyalty = printed_loyalty;
    obj.base_defense = defense;
    obj.base_card_types = card_face.card_type.clone();
    obj.base_mana_cost = card_face.mana_cost.clone();
    obj.base_keywords = keywords;
    obj.base_abilities = Arc::new(abilities);
    let trigger_definitions = Arc::new(card_face.triggers.clone());
    if !was_initialized {
        obj.base_trigger_definitions = trigger_definitions;
        obj.materialize_base_trigger_definitions();
    } else if super::effects::spellbook::same_triggers_except_books(
        &obj.base_trigger_definitions,
        &card_face.triggers,
    ) {
        // Rehydrating the same face must preserve the recorded base-set
        // generation; payload equality here is only an intentional-face
        // restoration discriminator, never a live trigger identity decision.
        // An older save has no spellbook lists, so take the face's definitions.
        obj.base_trigger_definitions = trigger_definitions;
        obj.materialize_base_trigger_definitions();
    } else {
        obj.install_trigger_base_definitions(trigger_definitions)
            .expect("trigger base-set generation must not overflow");
    }
    obj.base_static_definitions = Arc::new(card_face.static_abilities.clone());
    obj.base_color = color;
    obj.base_characteristics_initialized = true;
    obj.printed_ref = printed_ref_from_face(card_face);
    // Display-identity baseline: the layer reset restores `printed_ref` from
    // this each pass (see `game_object::base_printed_ref`).
    obj.base_printed_ref = obj.printed_ref.clone();
    obj.source_related_token_ids = card_face.metadata.related_token_ids.clone();
    obj.spellbook = card_face.metadata.spellbook.clone();
    // Evidence that this face's printed text did not parse cleanly. Carried onto
    // the object so a consumer can tell "this card has no such ability" apart from
    // "the parser could not read that clause".
    obj.parse_warnings = card_face.parse_warnings.clone();
    obj.modal = card_face.modal.clone();
    obj.additional_cost = card_face.additional_cost.clone();
    obj.strive_cost = card_face.strive_cost.clone();
    obj.casting_restrictions = card_face.casting_restrictions.clone();
    obj.casting_options = card_face.casting_options.clone();

    // CR 717.2b: "A level is a designation that any permanent can have. A
    // Class retains its level even if it stops being a Class. Levels are not
    // a copiable characteristic." — once a Class advances past level 1, that
    // level must persist for as long as the permanent stays on the
    // battlefield. `apply_card_face_to_object` is invoked both for first-time
    // face application (deck loading, conjure, scenario seed) AND by
    // `rehydrate_game_from_card_db`, which iterates every object on state
    // load / multiplayer state-sync. Gating on the pre-call value of
    // `base_characteristics_initialized` (`was_initialized`) ensures the
    // level-1 seed runs only on first-time application; subsequent
    // rehydration preserves the runtime level. Re-entry resets are handled
    // separately by `reset_for_battlefield_entry` per CR 400.7.
    // CR 717.3: Each Class enchantment enters the battlefield at level 1.
    if !was_initialized && card_face.card_type.subtypes.iter().any(|s| s == "Class") {
        obj.class_level = Some(1);
    }

    // Digital-only Alchemy: stamp "Starting intensity N" onto the object. Gated
    // on `intensity == 0` (not `!was_initialized`) so a DFC whose starting
    // intensity lives on the back face still picks it up on transform, while
    // re-stamping a card that has already accumulated intensity never resets it.
    if obj.intensity == 0 {
        if let Some(n) = card_face.keywords.iter().find_map(|k| match k {
            crate::types::keywords::Keyword::StartingIntensity(n) => Some(*n),
            _ => None,
        }) {
            obj.intensity = n;
        }
    }

    // CR 306.5c + CR 310.4c: Rehydration must not clobber live counter-tracked
    // loyalty/defense. `rehydrate_game_from_card_db` re-applies printed faces
    // mid-game (multiplayer sync); the counter map is authoritative on the
    // battlefield, while off-battlefield loyalty/defense intentionally remains
    // the printed value per CR 306.5a / CR 310.4a.
    if was_initialized && obj.zone == Zone::Battlefield {
        if let Some(&loyalty_counters) =
            obj.counters(Reader::Bookkeeping).get(&CounterType::Loyalty)
        {
            obj.set_loyalty(Some(loyalty_counters));
        }
        if let Some(&defense_counters) =
            obj.counters(Reader::Bookkeeping).get(&CounterType::Defense)
        {
            obj.set_defense(Some(defense_counters));
        }
    }

    // CR 720.3b: refreshing the face replaces the condition, not the designation.
    obj.case_state = case_state_with_condition(
        obj,
        card_face
            .solve_condition
            .as_ref()
            .map(|condition| Arc::new(condition.clone())),
    );
    if card_face.card_type.subtypes.iter().any(|s| s == "Room") {
        obj.room_unlocks.get_or_insert_with(Default::default);
    }
    if card_face
        .card_type
        .subtypes
        .iter()
        .any(|s| s.eq_ignore_ascii_case("Attraction"))
    {
        obj.attraction_lights = if card_face.attraction_lights.is_empty() {
            super::attractions::default_attraction_lights()
        } else {
            card_face.attraction_lights.clone()
        };
    }
    // Face install rewrites the printed base: restore the derived art baseline.
    obj.restore_token_art_baseline();
    // CR 123.5 + CR 123.6 + CR 123.7: a saved public-zone object retains its
    // stickers across rehydration, so re-apply their live name and ability
    // effects on top of the refreshed printed baseline. P/T stickers are
    // re-applied by the ordered layer pass.
    if !obj.stickers.is_empty() {
        super::stickers::apply_name_and_ability_stickers(obj);
    }
}

pub fn apply_card_face_to_back_face(back_face: &mut BackFaceData, card_face: &CardFace) {
    let power = parse_pt(&card_face.power);
    let toughness = parse_pt(&card_face.toughness);
    let printed_loyalty = PrintedLoyalty::from_raw(card_face.loyalty.as_deref());
    let loyalty = printed_loyalty.map(PrintedLoyalty::off_stack_value);
    // CR 310.4a: Back-face printed defense for DFCs that transform into battles.
    let defense = card_face
        .defense
        .as_ref()
        .and_then(|value| value.parse::<u32>().ok());
    let color = printed_colors_from_face(card_face);

    back_face.name = card_face.name.clone();
    back_face.power = power;
    back_face.toughness = toughness;
    back_face.loyalty = loyalty;
    back_face.printed_loyalty = printed_loyalty;
    back_face.defense = defense;
    back_face.card_types = card_face.card_type.clone();
    back_face.mana_cost = card_face.mana_cost.clone();
    back_face.keywords = card_face.keywords.clone();
    back_face.abilities = card_face.abilities.clone();
    back_face.trigger_definitions = card_face.triggers.clone().into();
    back_face.trigger_printed_origins.clear();
    back_face.replacement_definitions = card_face.replacements.clone().into();
    back_face.static_definitions = card_face.static_abilities.clone().into();
    back_face.color = color;
    back_face.printed_ref = printed_ref_from_face(card_face);
    back_face.modal = card_face.modal.clone();
    back_face.additional_cost = card_face.additional_cost.clone();
    back_face.strive_cost = card_face.strive_cost.clone();
    back_face.casting_restrictions = card_face.casting_restrictions.clone();
    back_face.casting_options = card_face.casting_options.clone();
    // Same copy, same reason, as `apply_card_face_to_object`: evidence that THIS
    // face's printed text did not parse cleanly travels with the face.
    back_face.parse_warnings = card_face.parse_warnings.clone();
}

pub fn apply_back_face_to_object(obj: &mut GameObject, back_face: BackFaceData) {
    // CR 712.15: a transform changes this same permanent's face, so carry its
    // still-live resolution effects across the characteristic rebaseline.
    let carried_live_replacements = obj.replacement_definitions.clone();
    obj.name = back_face.name.clone();
    obj.set_power(back_face.power);
    obj.set_toughness(back_face.toughness);
    obj.set_loyalty(back_face.loyalty);
    obj.printed_loyalty = back_face.printed_loyalty;
    obj.set_defense(back_face.defense);
    obj.card_types = back_face.card_types.clone();
    obj.mana_cost = back_face.mana_cost.clone();
    obj.replace_keywords(back_face.keywords.clone());
    obj.abilities = Arc::new(back_face.abilities.clone());
    obj.static_definitions = back_face.static_definitions.clone();
    obj.static_grant_timestamps.clear();
    obj.color = back_face.color.clone();
    obj.set_copiable_base_power(back_face.power);
    obj.set_copiable_base_toughness(back_face.toughness);
    obj.set_layer_base_power(back_face.power);
    obj.set_layer_base_toughness(back_face.toughness);
    obj.base_name = back_face.name.clone();
    obj.base_loyalty = back_face.loyalty;
    obj.base_printed_loyalty = back_face.printed_loyalty;
    obj.base_defense = back_face.defense;
    obj.base_card_types = back_face.card_types;
    obj.base_mana_cost = back_face.mana_cost.clone();
    obj.base_keywords = back_face.keywords;
    obj.base_abilities = Arc::new(back_face.abilities);
    let trigger_definitions = Arc::new(back_face.trigger_definitions.iter_all().cloned().collect());
    if back_face.trigger_printed_origins.is_empty() {
        obj.install_trigger_base_definitions(trigger_definitions)
            .expect("trigger base-set generation must not overflow");
    } else {
        obj.install_copiable_trigger_base_definitions(
            trigger_definitions,
            Arc::new(back_face.trigger_printed_origins),
        )
        .expect("trigger base-set generation must not overflow");
    }
    obj.base_replacement_definitions = Arc::new(
        back_face
            .replacement_definitions
            .iter_all()
            .cloned()
            .collect(),
    );
    obj.replacement_definitions =
        crate::game::game_object::reseed_replacements_carrying_resolution_effects(
            &carried_live_replacements,
            &obj.base_replacement_definitions,
        );
    obj.base_static_definitions =
        Arc::new(back_face.static_definitions.iter_all().cloned().collect());
    obj.base_color = back_face.color;
    obj.base_characteristics_initialized = true;
    // Display-identity baseline tracks the now-displayed face. Cloned BEFORE the
    // move below, which consumes `back_face.printed_ref`.
    obj.base_printed_ref = back_face.printed_ref.clone();
    obj.printed_ref = back_face.printed_ref;
    obj.modal = back_face.modal;
    obj.additional_cost = back_face.additional_cost;
    obj.strive_cost = back_face.strive_cost;
    obj.casting_restrictions = back_face.casting_restrictions;
    obj.casting_options = back_face.casting_options;
    // The displayed face's diagnostics replace the outgoing face's. Both
    // directions matter and both are this one line: a back face the parser could
    // not fully read starts gating here, and transforming back off it stops.
    obj.parse_warnings = back_face.parse_warnings;
    // Face swap rewrites the printed base: restore the derived art baseline.
    obj.restore_token_art_baseline();
}

/// CR 708.8 + CR 708.9: put back the real face stored while `obj` was face down,
/// with its own base power and toughness without the perpetual bonus.
pub(crate) fn restore_face_down_stash(obj: &mut GameObject, back_face: BackFaceData) {
    apply_back_face_to_object(obj, back_face);
    // After the face: its base setters clear the shown base.
    obj.set_shown_perpetual_base(obj.stored_perpetual_base());
    obj.set_stored_perpetual_base(None);
    obj.reset_layer_base_pt();
}

/// Show the stored `face` through `install`. Digital-only Alchemy (no CR entry): each
/// face keeps its own base power and toughness without the perpetual bonus, so the two
/// values change places with the faces.
pub(crate) fn exchange_shown_face(
    obj: &mut GameObject,
    face: BackFaceData,
    install: fn(&mut GameObject, BackFaceData),
) {
    let turned_away = obj.shown_perpetual_base();
    install(obj, face);
    // After the face: its base setters clear the shown base.
    obj.set_shown_perpetual_base(obj.stored_perpetual_base());
    obj.set_stored_perpetual_base(turned_away);
    obj.reset_layer_base_pt();
}

/// CR 400.7 + CR 712.6a (#7565): swap the object's live face with its stored
/// back face, preserving the stored slot's `layout_kind`. The layout is a
/// printed property of the CARD PAIR, not of whichever half happens to be
/// stashed — the base snapshot hard-codes `None`, so every bare
/// snapshot/apply/store dance silently erased the marker after one back-face
/// round trip, muting the split/MDFC cast-face prompt and every other
/// `layout_kind` consumer. Single authority for all symmetric face swaps.
pub fn swap_object_faces(obj: &mut GameObject) {
    let Some(stored) = obj.back_face.take() else {
        return;
    };
    let layout_kind = stored.layout_kind;
    // CR 707.2 + CR 613.1: the face turned away is stored as its copiable
    // values (the base fields), never its layer-modified live values, so
    // continuous effects apply over it again from its printed values when it
    // returns. In every zone: CR 611.3a effects modify cards off the
    // battlefield too (Painter's Servant). `sync_missing_base_characteristics`
    // first materializes a base no layer pass has seeded, as every layer reset does.
    obj.sync_missing_base_characteristics();
    let mut snapshot = snapshot_object_base_face(obj);
    snapshot.layout_kind = layout_kind;
    exchange_shown_face(obj, stored, apply_back_face_to_object);
    obj.back_face = Some(snapshot);
}

/// CR 306.5b + CR 310.4b + CR 614.1c: Seed the intrinsic "enters with N
/// counters" replacement for planeswalkers (loyalty counters equal to printed
/// loyalty) and battles (defense counters equal to printed defense).
///
/// Returned as `(counter_type, count)` entries suitable for pushing
/// onto `ProposedEvent::ZoneChange::enter_with_counters`. The replacement
/// pipeline then dispatches each entry through `add_counter_with_replacement`
/// so Doubling Season / Hardened Scales / Vorinclex apply per CR 614.1a.
///
/// Returns an empty vec for non-planeswalker, non-battle permanents or when
/// the face carries no printed loyalty/defense number.
/// CR 306.5b + CR 310.4b: A planeswalker enters with loyalty counters equal to
/// its printed loyalty; a battle enters with defense counters equal to its
/// printed defense. Computes those intrinsic counters from the loyalty/defense
/// values of the face the permanent will have *on entry* — the caller passes
/// the entering face's values, which is the back face for a transformed entry
/// (CR 712.11a) or the copied permanent's values for a token copy (CR 707.2).
/// Keeping this separate from [`intrinsic_etb_counters`] lets every entry path
/// (cast, effect-driven entry, play, transform-return, token-copy) seed the
/// counter map — the single source of truth for loyalty (CR 306.5c) — without
/// duplicating the rule.
pub fn intrinsic_face_counters(
    loyalty: Option<u32>,
    defense: Option<u32>,
) -> Vec<(CounterType, u32)> {
    let mut counters = Vec::new();
    if let Some(loy) = loyalty {
        if loy > 0 {
            counters.push((CounterType::Loyalty, loy));
        }
    }
    if let Some(def) = defense {
        if def > 0 {
            counters.push((CounterType::Defense, def));
        }
    }
    counters
}

/// CR 715.3a: A Saga entering the battlefield puts a lore counter on it.
fn intrinsic_saga_lore_counter(card_types: &CardType) -> Option<(CounterType, u32)> {
    if card_types.subtypes.iter().any(|s| s == "Saga") {
        Some((CounterType::Lore, 1))
    } else {
        None
    }
}

/// CR 306.5b + CR 310.4b: loyalty/defense a face enters with. A Saga's
/// CR 715.3a lore counter is NOT seeded here — it is the Saga face's own
/// replacement (`parse_saga_chapters`), which the pipeline applies through
/// CR 614.12.
///
/// `printed_loyalty` is authoritative when present: in particular, an
/// explicit printed X must remain zero outside the resolving-spell path.
/// Older serialized objects and lightweight engine constructors predate that
/// provenance field, but their fixed `loyalty` baseline is still the printed
/// loyalty number required by CR 306.5b.
pub fn intrinsic_face_entry_counters(
    printed_loyalty: Option<PrintedLoyalty>,
    fallback_loyalty: Option<u32>,
    resolving_spell_x: Option<u32>,
    defense: Option<u32>,
) -> Vec<(CounterType, u32)> {
    let loyalty = printed_loyalty
        .map(|value| value.entry_counter_count(resolving_spell_x))
        .or(fallback_loyalty);
    intrinsic_face_counters(loyalty, defense)
}

/// CR 306.5b + CR 310.4b + CR 715.3a: Intrinsic counters for the face a
/// permanent will have on entry — loyalty/defense from the entering face plus
/// the Saga lore counter when the entering face is a Saga (an "enters as a
/// copy" entry reads the copied face's values here; a transformed entry uses
/// [`intrinsic_face_entry_counters`] instead, see CR 614.12).
pub fn intrinsic_entry_counters_for_face(
    printed_loyalty: Option<PrintedLoyalty>,
    fallback_loyalty: Option<u32>,
    resolving_spell_x: Option<u32>,
    defense: Option<u32>,
    card_types: &CardType,
) -> Vec<(CounterType, u32)> {
    let mut counters = intrinsic_face_entry_counters(
        printed_loyalty,
        fallback_loyalty,
        resolving_spell_x,
        defense,
    );
    if let Some(lore) = intrinsic_saga_lore_counter(card_types) {
        counters.push(lore);
    }
    counters
}

/// CR 306.5b + CR 310.4b + CR 702.156a: the counters a permanent enters with
/// from its intrinsic replacement effects (printed loyalty, printed defense,
/// Ravenous X).
pub fn intrinsic_etb_counters(
    obj: &GameObject,
    resolving_spell_x: Option<u32>,
) -> Vec<(CounterType, u32)> {
    let loyalty = obj
        .printed_loyalty
        .map(|value| value.entry_counter_count(resolving_spell_x))
        .or(obj.loyalty(Reader::Rule));
    let mut counters = intrinsic_face_counters(loyalty, obj.defense(Reader::Rule));
    // CR 702.156a + CR 107.3m: Ravenous is an intrinsic ETB replacement
    // effect. The paid X is stamped on the object when the spell leaves the
    // stack, before the ZoneChange replacement pipeline applies counters.
    if obj.has_keyword(&Keyword::Ravenous) {
        if let Some(x_paid) = obj.cost_x_paid {
            if x_paid > 0 {
                counters.push((CounterType::Plus1Plus1, x_paid));
            }
        }
    }
    counters
}

/// CR 614.1c: The counters a permanent enters with from a "~ enters with N
/// <type> counters on it" ability (Atraxa's Skitterfang → three oil counters;
/// Hangarback Walker / Walking Ballista copies → +1/+1). The parser models this
/// as a `Moved`→Battlefield replacement whose `execute` puts counters on the
/// entering object itself.
///
/// Cast/play/effect entries apply these by running the replacement during the
/// ZoneChange pass. The token-copy path, however, builds the object directly on
/// the battlefield (CR 707.2) and never runs that pass, so it must seed these
/// counters the same way it seeds intrinsic loyalty (`intrinsic_face_counters`).
/// This extracts them from the copiable replacement set so a token copy of an
/// "enters with counters" creature enters with them.
///
/// This reads mandatory fixed counts whose conditions are known to hold for
/// an uncast entrant (CR 702.138b). Counts that depend on the game state need
/// the normal replacement pass.
pub fn self_etb_counter_replacements(
    replacements: &[ReplacementDefinition],
) -> Vec<(CounterType, u32)> {
    self_etb_counter_replacement_entries(replacements)
        .map(|(_, counter_type, count)| (counter_type, count))
        .collect()
}

/// CR 614.1c: [`self_etb_counter_replacements`] with each entry's own definition, so a
/// caller can ask whether the entrant still has that ability as it would exist on the
/// battlefield (CR 614.12) before applying its counters.
pub fn self_etb_counter_replacement_entries(
    replacements: &[ReplacementDefinition],
) -> impl Iterator<Item = (&ReplacementDefinition, CounterType, u32)> {
    replacements.iter().filter_map(|repl| {
        if repl.event != ReplacementEvent::Moved
            || repl.destination_zone != Some(Zone::Battlefield)
            || !matches!(repl.mode, ReplacementMode::Mandatory)
            || !matches!(repl.valid_card, Some(TargetFilter::SelfRef))
        {
            return None;
        }

        // CR 702.138b: a token entering directly was never cast with Escape.
        match &repl.condition {
            None => {}
            Some(ReplacementCondition::Not { condition })
                if matches!(condition.as_ref(), ReplacementCondition::CastViaEscape) => {}
            Some(_) => return None,
        }

        let Effect::PutCounter {
            counter_type,
            count: QuantityExpr::Fixed { value },
            target: TargetFilter::SelfRef,
        } = &*repl.execute.as_ref()?.effect
        else {
            return None;
        };
        (*value > 0).then(|| (repl, counter_type.clone(), *value as u32))
    })
}

pub(crate) fn base_trigger_printed_origins(
    obj: &GameObject,
) -> Arc<Vec<Option<crate::types::ability::TriggerPrintedOrigin>>> {
    if !obj.base_trigger_printed_origins.is_empty() {
        return Arc::new(obj.base_trigger_printed_origins.clone());
    }
    Arc::new(
        obj.base_printed_ref
            .clone()
            .map(|printed_ref| {
                obj.base_trigger_definitions
                    .iter()
                    .enumerate()
                    .map(|(printed_occurrence, _)| {
                        Some(crate::types::ability::TriggerPrintedOrigin {
                            printed_ref: printed_ref.clone(),
                            printed_occurrence,
                        })
                    })
                    .collect()
            })
            .unwrap_or_else(|| vec![None; obj.base_trigger_definitions.len()]),
    )
}

pub fn intrinsic_copiable_values(obj: &GameObject) -> CopiableValues {
    // CR 707.2 + CR 710.2: a flipped flip permanent's `base_*` fields hold the
    // ALTERNATIVE half (written there by `flip::apply_flipped_face_to_object`),
    // but flipped is a status (CR 110.5) and status is not copied. The copiable
    // values are the normal half, which `flip` keeps stashed in `back_face`.
    if let Some(values) = crate::game::flip::flipped_normal_copiable_values(obj) {
        return values;
    }
    // CR 709.4 + CR 709.5 + CR 709.5b: a Room off the battlefield has both halves'
    // characteristics (combined outside the stack, CR 709.4; on the stack each half
    // still exists as a copiable value, CR 709.5b), and which half each characteristic
    // is in is a copiable value. On the battlefield entry has already assigned the doors
    // (`reset_for_battlefield_entry`); elsewhere the snapshot assigns them the same way.
    let room_text = (crate::game::room::has_shared_type_line(&obj.base_card_types)
        && obj.zone != Zone::Battlefield)
        .then(|| crate::game::room::door_assigned_text(obj));
    let (trigger_definitions, trigger_printed_origins, static_definitions) = match room_text {
        Some(text) => (
            text.triggers,
            // Empty: each origin derives from the printed reference, as on the object.
            if text.trigger_printed_origins.is_empty() {
                base_trigger_printed_origins(obj)
            } else {
                Arc::new(text.trigger_printed_origins)
            },
            text.statics,
        ),
        None => (
            Arc::clone(&obj.base_trigger_definitions),
            base_trigger_printed_origins(obj),
            Arc::clone(&obj.base_static_definitions),
        ),
    };
    CopiableValues {
        name: obj.base_name.clone(),
        mana_cost: obj.base_mana_cost.clone(),
        color: obj.base_color.clone(),
        card_types: obj.base_card_types.clone(),
        power: obj.copiable_base_power(Reader::Bookkeeping),
        toughness: obj.copiable_base_toughness(Reader::Bookkeeping),
        perpetual_base_pt: obj.shown_perpetual_base(),
        loyalty: obj.base_loyalty,
        printed_loyalty: obj.base_printed_loyalty,
        keywords: obj.base_keywords.clone(),
        // CopiableValues now shares `Arc<Vec<_>>` with the source object —
        // a copy-effect never mutates the ability set, so refcount sharing
        // is both correct and zero-allocation.
        abilities: Arc::clone(&obj.base_abilities),
        trigger_definitions,
        trigger_printed_origins,
        replacement_definitions: copiable_replacement_definitions(obj),
        static_definitions,
        // CR 709.5 + CR 709.5b: a Room's per-half identities are copiable —
        // the door-stamped defs above carry both halves' TEXT, this carries
        // both halves' names and costs. `None` for every non-Room source
        // (the base types are this snapshot's own Room gate).
        room_halves: obj
            .base_card_types
            .subtypes
            .iter()
            .any(|s| s == "Room")
            .then(|| crate::game::room::own_room_halves(obj)),
        prepare_face: copiable_prepare_face(obj),
        // CR 708.2: the face-down profile has no "To solve" ability.
        solve_condition: (!obj.face_down)
            .then(|| obj.case_state.as_ref()?.solve_condition.clone())
            .flatten(),
        // CR 707.9b exceptions are folded in by `compute_current_copiable_values`,
        // never by the printed form.
        name_origin: Default::default(),
    }
}

/// CR 723.2a + CR 723.2b: the prepare spell an object's copiable values carry —
/// the single capture authority for `CopiableValues::prepare_face`.
///
/// CR 708.2: a face-down object has only the characteristics its face-down
/// rule lists, so it has no prepare spell to copy. Otherwise the stored face is
/// captured only when it is a prepare spell (`LayoutKind::Prepare`): a
/// Transform/Modal/Meld back face is not a copiable value of the face that is
/// up (CR 707.8), and an Adventure/Omen/Flip face is not a prepare spell.
pub(crate) fn copiable_prepare_face(obj: &GameObject) -> Option<Arc<BackFaceData>> {
    if obj.face_down {
        return None;
    }
    // The object's OWN stored face: an intrinsic snapshot stays independent of
    // Layer 1 (a copy effect folds over it in `compute_current_copiable_values`,
    // which replaces the whole value set including `prepare_face`).
    stored_alternative_face(obj)
        .filter(|face| is_prepare_spell_face(face))
        .map(|face| Arc::new(face.clone()))
}

/// CR 723.2a: whether a stored face is a prepare spell (as opposed to a
/// Transform/Modal/Meld back face or an Adventure/Omen/Flip face).
pub(crate) fn is_prepare_spell_face(face: &BackFaceData) -> bool {
    matches!(face.layout_kind, Some(LayoutKind::Prepare))
}

/// CR 723.2b + CR 707.2 + CR 613.1a: the prepare spell this object has right
/// now — the single read authority for "does it have a prepare spell, and what
/// is it". While a Layer-1 copy effect applies, the copy's copiable values
/// replace the object's own (so a Clone of a preparation creature has the
/// prepare spell, and a preparation creature that copies something else has
/// none); otherwise it is the stored prepare face.
pub(crate) fn effective_prepare_face(obj: &GameObject) -> Option<&BackFaceData> {
    if obj.layer1_copy_effect.is_some() {
        return obj.copied_prepare_face.as_deref();
    }
    stored_alternative_face(obj).filter(|face| is_prepare_spell_face(face))
}

fn case_state_with_condition(
    obj: &GameObject,
    solve_condition: Option<Arc<SolveCondition>>,
) -> Option<CaseState> {
    let is_solved = obj.case_state.as_ref().is_some_and(|case| case.is_solved);
    (is_solved || solve_condition.is_some()).then_some(CaseState {
        is_solved,
        solve_condition,
    })
}

/// CR 707.2a + CR 720.3b: a copy replaces the condition, not the designation.
pub(crate) fn effective_case_state(obj: &GameObject) -> Option<CaseState> {
    let condition = if obj.face_down {
        None
    } else if obj.layer1_copy_effect.is_some() {
        obj.copied_solve_condition.clone()
    } else {
        obj.case_state
            .as_ref()
            .and_then(|case| case.solve_condition.clone())
    };
    case_state_with_condition(obj, condition)
}

/// CR 723.2b: the prepare spell a database card face's printed card carries —
/// the sibling-face lookup for producers that hold only a `CardFace` (a
/// format-pool draw), where no battlefield object exists to read it from.
pub(crate) fn printed_prepare_face(
    db: &CardDatabase,
    face: &CardFace,
) -> Option<Arc<BackFaceData>> {
    back_face_for_card_face(db, face)
        .filter(is_prepare_spell_face)
        .map(Arc::new)
}

/// CR 707.2 / CR 707.2b: copiable values are the object's printed/defining
/// characteristics, NOT resolved continuous effects installed by other
/// permanents (CR 611.2b "for as long as you control ~" locks). A
/// `ControllerControlsSource`-gated replacement and a host-lifetime replacement
/// are runtime effects durably stored in `base_replacement_definitions` so they
/// survive a layer reset (evaluate_layers rebuilds live defs from base —
/// layers.rs). A turn-bound, target-bound die-exile rider is resolution-installed
/// in the live replacement store. None is a printed characteristic or copiable
/// value, so a copy of the affected host does not inherit them.
///
/// Zero-alloc fast path: every printed card has no gated def, so the common case
/// keeps sharing the source `Arc<Vec<_>>`. A filtered allocation is paid only
/// when a runtime lock is actually present on the object.
fn copiable_replacement_definitions(obj: &GameObject) -> Arc<Vec<ReplacementDefinition>> {
    if !obj
        .base_replacement_definitions
        .iter()
        .any(is_runtime_non_copiable_replacement)
    {
        return Arc::clone(&obj.base_replacement_definitions);
    }
    Arc::new(
        obj.base_replacement_definitions
            .iter()
            .filter(|def| !is_runtime_non_copiable_replacement(def))
            .cloned()
            .collect(),
    )
}

/// CR 707.2 / CR 611.2b: True for a replacement that is a runtime continuous
/// effect installed by another permanent ("for as long as you control ~"),
/// durably stored in base only for layer-reset survival. Such defs are NOT
/// copiable values and must be excluded from any copiable-values surface
/// (`intrinsic_copiable_values`, the merge/mutate `merged_copiable_values`).
pub(crate) fn is_runtime_control_gated_replacement(def: &ReplacementDefinition) -> bool {
    matches!(
        def.condition,
        Some(ReplacementCondition::ControllerControlsSource { .. })
    )
}

/// CR 614.1a + CR 514.2: True for a runtime replacement attached to a damaged
/// target by an effect such as Torch the Tower or Obliterating Bolt. It is
/// resolution-installed in the live replacement store, is not a copiable value,
/// and ends when that object leaves the battlefield (CR 400.7).
///
/// CR 109.2: a rider whose printed subject names a card type ("a creature dealt
/// damage this way") carries `And[SelfRef, Typed(..)]` rather than a bare
/// `SelfRef`; either way `valid_card` names only the carrier.
pub(crate) fn is_runtime_target_die_exile_replacement(def: &ReplacementDefinition) -> bool {
    def.event == ReplacementEvent::Moved
        && def
            .valid_card
            .as_ref()
            .is_some_and(super::ability_rw::filter_is_self_scoped)
        && matches!(def.expiry, Some(RestrictionExpiry::EndOfTurn))
        && def.destination_zone == Some(Zone::Graveyard)
        && def.execute.as_deref().is_some_and(|execute| {
            matches!(
                *execute.effect,
                Effect::ChangeZone {
                    destination: Zone::Exile,
                    ..
                }
            )
        })
}

/// CR 614.1a + CR 400.7 + CR 707.2: True for a runtime replacement bound to the
/// lifetime of the OBJECT hosting it — the "if it would leave the battlefield,
/// exile it instead" rider installed by Unearth (CR 702.84a) and the
/// parser-driven reanimation cards (Gruesome Encore, Whip of Erebos, …). It is
/// stamped `RestrictionExpiry::UntilHostLeavesPlay`. It
/// is persisted in base only to survive CR 613.1 layer reseeds; it is NOT a
/// copiable value (a copy of the host must not inherit the exile redirect,
/// CR 707.2) and must lapse when the host leaves the battlefield (CR 400.7).
pub(crate) fn is_runtime_host_lifetime_replacement(def: &ReplacementDefinition) -> bool {
    matches!(def.expiry, Some(RestrictionExpiry::UntilHostLeavesPlay))
}

/// CR 611.2b + CR 702.84a: True for a runtime replacement that an effect installs in
/// the BASE store of the object it is attached to: the "for as long as you control ~"
/// lock and the "if it would leave the battlefield, exile it instead" rider. The base
/// store otherwise holds printed text only, so whatever rewrites it from the card data
/// has to keep these on a permanent. Every other runtime replacement lives in the live store alone.
pub(crate) fn is_runtime_base_resident_replacement(def: &ReplacementDefinition) -> bool {
    is_runtime_control_gated_replacement(def) || is_runtime_host_lifetime_replacement(def)
}

pub(crate) fn is_runtime_non_copiable_replacement(def: &ReplacementDefinition) -> bool {
    is_runtime_base_resident_replacement(def) || is_runtime_target_die_exile_replacement(def)
}

/// The base-resident runtime replacements of a permanent, in their stored order.
///
/// CR 400.7 + CR 403.3: they belong to a permanent, so one on a card in any other zone
/// is left over from an entry that never happened (an unearth stopped by Grafdigger's
/// Cage) and is not collected. CR 702.26d: a phased-out permanent has not changed zones.
/// Only one recorded for this object is collected. One saved before the incarnation was
/// recorded is not: the writers of that time could leave it in the stored face of a later
/// object, and the save cannot tell. A load then does with it what it always did.
fn runtime_base_replacements(obj: &GameObject) -> Vec<ReplacementDefinition> {
    if obj.zone != Zone::Battlefield {
        return Vec::new();
    }
    obj.base_replacement_definitions
        .iter()
        .filter(|def| is_runtime_base_resident_replacement(def))
        .filter(|def| def.target_recipient_incarnation == Some(obj.incarnation))
        .cloned()
        .collect()
}

/// CR 611.2b + CR 702.84a: puts the runtime replacements collected by
/// [`runtime_base_replacements`] back after the base store was rewritten with printed
/// text. They go behind the printed entries, where their installer put them, and the
/// live store is seeded from the new base with the `Resolution`-installed effects last.
/// That is the order of a layer pass, and a saved CR 616.1 prompt names its candidates
/// by position in the live store.
fn restore_runtime_base_replacements(obj: &mut GameObject, runtime: Vec<ReplacementDefinition>) {
    if runtime.is_empty() {
        return;
    }
    Arc::make_mut(&mut obj.base_replacement_definitions).extend(runtime);
    obj.replacement_definitions =
        crate::game::game_object::reseed_replacements_carrying_resolution_effects(
            &obj.replacement_definitions,
            &obj.base_replacement_definitions,
        );
}

/// CR 707.2 + CR 713.1b: Build the copiable values for a melded permanent
/// DIRECTLY from the `result` card's face. Meld is LAYER-ONLY: this converter
/// feeds `install_merge_layer_effect`, so the melded permanent presents the
/// combined back faces (the named result card) WITHOUT mutating the survivor's
/// `base_*` — each component returns as its own front face on leave (CR 713.8).
/// Parameterized over any result face (a building block, not a per-card path);
/// mirrors `apply_card_face_to_object`'s field derivations without writing base.
///
/// Also used by `CreateTokenCopyFromPool` (Momir Basic) to build copiable values
/// for a creature card chosen from the format pool, which exists only as a
/// `CardFace` (no battlefield object to read via `compute_current_copiable_values`).
pub(crate) fn copiable_values_from_face(
    result_face: &CardFace,
    prepare_face: Option<Arc<BackFaceData>>,
) -> CopiableValues {
    let printed_ref = printed_ref_from_face(result_face);
    CopiableValues {
        name: result_face.name.clone(),
        mana_cost: result_face.mana_cost.clone(),
        color: printed_colors_from_face(result_face),
        card_types: result_face.card_type.clone(),
        power: parse_pt(&result_face.power),
        toughness: parse_pt(&result_face.toughness),
        perpetual_base_pt: None,
        loyalty: PrintedLoyalty::from_raw(result_face.loyalty.as_deref())
            .map(PrintedLoyalty::off_stack_value),
        printed_loyalty: PrintedLoyalty::from_raw(result_face.loyalty.as_deref()),
        keywords: result_face.keywords.clone(),
        abilities: Arc::new(result_face.abilities.clone()),
        trigger_definitions: Arc::new(result_face.triggers.clone()),
        trigger_printed_origins: Arc::new(
            result_face
                .triggers
                .iter()
                .enumerate()
                .map(|(printed_occurrence, _)| {
                    printed_ref.clone().map(|printed_ref| {
                        crate::types::ability::TriggerPrintedOrigin {
                            printed_ref,
                            printed_occurrence,
                        }
                    })
                })
                .collect(),
        ),
        replacement_definitions: Arc::new(result_face.replacements.clone()),
        // A format-pool face is never a Room half pair.
        room_halves: None,
        // CR 723.2b: a lone `CardFace` carries no sibling face, so the producer
        // that knows the printed card supplies its prepare spell (a format-pool
        // draw via `printed_prepare_face`; a meld result is not a preparation
        // card and passes `None`).
        prepare_face,
        solve_condition: result_face
            .solve_condition
            .as_ref()
            .map(|condition| Arc::new(condition.clone())),
        name_origin: Default::default(),
        static_definitions: Arc::new(result_face.static_abilities.clone()),
    }
}

/// CR 707.2: Keyword abilities are copiable values. When a copy snapshot carries
/// a keyword but its `trigger_definitions` omit the synthesized companion
/// trigger (e.g. Persist without an explicit printed dies trigger), install the
/// missing keyword trigger so copies function correctly.
pub(crate) fn ensure_keyword_triggers_for_copiable_values(values: &mut CopiableValues) {
    let triggers = Arc::make_mut(&mut values.trigger_definitions);
    let origins = Arc::make_mut(&mut values.trigger_printed_origins);
    origins.resize(triggers.len(), None);
    for keyword in &values.keywords {
        for trigger in KeywordTriggerInstaller::triggers_for(keyword) {
            if triggers.iter().any(|existing| existing == &trigger) {
                continue;
            }
            if triggers.iter().any(|existing| {
                KeywordTriggerInstaller::trigger_matches_keyword_kind(existing, keyword)
            }) {
                continue;
            }
            triggers.push(trigger);
            origins.push(None);
        }
    }
}

/// Apply the winning Layer-1 copy effect. The caller supplies the exact
/// continuous-effect occurrence; a copied payload never imports the source
/// object's live trigger occurrences.
pub fn apply_copiable_values(
    obj: &mut GameObject,
    values: &CopiableValues,
    copy_effect: crate::types::ability::CopyEffectInstanceRef,
) {
    obj.name = values.name.clone();
    obj.mana_cost = values.mana_cost.clone();
    obj.color = values.color.clone();
    obj.card_types = values.card_types.clone();
    obj.set_power(values.power);
    obj.set_toughness(values.toughness);
    // CR 613.1a + CR 613.4b: a copy replaces the copiable baseline seen by
    // subsequent layer-7b/base-power reads until the next layer reset. CR 208.4b:
    // that base leaves out a perpetual bonus of the copied object.
    let (base_power, base_toughness) = match values.perpetual_base_pt {
        Some((power, toughness)) => (Some(power), Some(toughness)),
        None => (values.power, values.toughness),
    };
    obj.set_layer_base_power(base_power);
    obj.set_layer_base_toughness(base_toughness);
    obj.set_loyalty(values.loyalty);
    obj.printed_loyalty = values.printed_loyalty;
    obj.replace_keywords(values.keywords.clone());
    // All four ability sets are Arc-shared — refcount bumps, no deep copy.
    obj.abilities = Arc::clone(&values.abilities);
    obj.trigger_definitions = values
        .trigger_definitions
        .iter()
        .cloned()
        .enumerate()
        .map(|(copied_slot, definition)| {
            crate::types::ability::TriggerEntry::new(
                crate::types::ability::TriggerDefinitionOccurrenceRef::CopiedValue {
                    copy_effect,
                    copied_slot,
                    printed_origin: values
                        .trigger_printed_origins
                        .get(copied_slot)
                        .cloned()
                        .flatten(),
                },
                definition,
            )
        })
        .collect();
    // CR 613.1a + CR 707.2: a copy effect applies COPIABLE VALUES —
    // "the values derived from the text printed on the object" (CR 707.2), which
    // closes "Other effects ..., status, counters, and stickers are not copied."
    // A copy replaces copiable characteristics, while a resolution-created
    // replacement remains attached to this same permanent. A Clone / Vesuvan /
    // Mirrorweave / Copy-Enchantment recipient must keep the effects it already
    // carries. Without this, the Layer-1a assignment here would destroy them MID-PASS, before the
    // tail settle and before the CR 613.2b Layer-1b reseed (which rebuilds the
    // carried set by reading `live` and so cannot recover them).
    // `copiable_replacement_definitions` already encodes the producer half of this
    // invariant; this is its recipient half.
    obj.replacement_definitions =
        crate::game::game_object::reseed_replacements_carrying_resolution_effects(
            &obj.replacement_definitions,
            &values.replacement_definitions,
        );
    // CR 707.2: "other effects" aren't replaced by a copy either. A spell that
    // becomes a copy (Kallist Rhoka) still can't be countered if the mana spent on
    // it said so (Cavern of Souls).
    let cast_prohibition = (obj.zone == crate::types::zones::Zone::Stack)
        .then(|| crate::game::zones::cast_counterprohibition(obj))
        .flatten();
    obj.static_definitions = Arc::clone(&values.static_definitions).into();
    if let Some(prohibition) = cast_prohibition {
        obj.static_definitions.push(prohibition);
    }
    obj.static_grant_timestamps.clear();
    // CR 709.5b + CR 707.2: carry the copied Room half data. Layer-derived —
    // the Step-1 seed clears it, so it expires with this copy effect.
    obj.copied_room_halves = values.room_halves.clone();
    // CR 723.2b + CR 707.2: the prepare spell is a copiable value, so a Layer-1
    // copy of a preparation creature gains it (and a copy of anything else
    // loses it). Layer-derived, not written into the stored `back_face`;
    // `effective_prepare_face` selects between the two.
    obj.copied_prepare_face = values.prepare_face.clone();
    obj.copied_solve_condition
        .clone_from(&values.solve_condition);
    // CR 707.9b + CR 707.3 + CR 613.1a: EVERY applied copy assigns the name
    // origin — a later ordinary copy therefore resets an earlier exception,
    // and a chained copy of an exception-named copy keeps the folded
    // exception as its final name.
    obj.layer1_name_origin = Some(values.name_origin);
}

/// Materialize copiable values onto a newly constructed object (for example a
/// duplicate conjure). This is a new base set, not an imaginary ongoing copy
/// continuous effect, so final explicit and keyword-companion slots receive
/// printed/base identities.
pub fn install_copiable_values_as_base(obj: &mut GameObject, values: &CopiableValues) {
    obj.name = values.name.clone();
    obj.mana_cost = values.mana_cost.clone();
    obj.color = values.color.clone();
    obj.card_types = values.card_types.clone();
    obj.set_power(values.power);
    obj.set_toughness(values.toughness);
    obj.set_loyalty(values.loyalty);
    obj.printed_loyalty = values.printed_loyalty;
    obj.replace_keywords(values.keywords.clone());
    obj.abilities = Arc::clone(&values.abilities);
    obj.replacement_definitions = Arc::clone(&values.replacement_definitions).into();
    obj.static_definitions = Arc::clone(&values.static_definitions).into();
    obj.static_grant_timestamps.clear();

    obj.base_name = values.name.clone();
    obj.base_mana_cost = values.mana_cost.clone();
    obj.base_color = values.color.clone();
    obj.base_card_types = values.card_types.clone();
    obj.set_copiable_base_power(values.power);
    obj.set_copiable_base_toughness(values.toughness);
    // After the base setters: they clear the shown base.
    obj.set_shown_perpetual_base(values.perpetual_base_pt);
    obj.reset_layer_base_pt();
    obj.base_loyalty = values.loyalty;
    obj.base_printed_loyalty = values.printed_loyalty;
    obj.base_keywords = values.keywords.clone();
    obj.base_abilities = Arc::clone(&values.abilities);
    obj.base_replacement_definitions = Arc::clone(&values.replacement_definitions);
    obj.base_static_definitions = Arc::clone(&values.static_definitions);
    obj.install_copiable_trigger_base_definitions(
        Arc::clone(&values.trigger_definitions),
        Arc::clone(&values.trigger_printed_origins),
    )
    .expect("trigger base-set generation must not overflow");
    // CR 709.5b: a materialized duplicate of a Room keeps both printed halves.
    // The base slots hold the LEFT half and a synthesized back face the right
    // one — identity only (name and door cost): the halves' TEXT rides in the
    // door-stamped definition sets installed above, and `own_room_halves`
    // re-derives printed order from this exact shape (`modal_back_face` false).
    if let Some(halves) = &values.room_halves {
        // CR 707.9b: an exception-named copy ("except its name is X") keeps X
        // as its copiable name even when materialized (reachable via
        // Impossible Man copying a Room + Snowborn Simulacra / Vona de Iedo
        // conjuring a duplicate of that permanent). The half identities still
        // provide door existence and unlock costs. Which HALF name such an
        // object would show per door is undefined by the CR; keeping X
        // wholesale is the conservative reading.
        if values.name_origin != crate::types::ability::CopiedNameOrigin::Exception {
            obj.name = halves.left.name.clone();
            obj.base_name = halves.left.name.clone();
        }
        obj.mana_cost = halves.left.mana_cost.clone();
        obj.base_mana_cost = halves.left.mana_cost.clone();
        obj.modal_back_face = false;
        obj.back_face = stored_alternative_of_values(values);
    }
    // CR 723.2b + CR 707.2: a materialized copy of an object with a prepare
    // spell (a token copy, a conjured duplicate) has that prepare spell too, so
    // it can become prepared (CR 723.3a) and its CR 723.3c copy takes the
    // prepare spell's characteristics. Mutually exclusive with the Room branch
    // above: a Room is not a preparation card.
    if values.prepare_face.is_some() {
        obj.back_face = stored_alternative_of_values(values);
    }
    // CR 707.2a + CR 720.3b: materialize the abilities, not the donor's designation.
    obj.case_state = values.solve_condition.as_ref().map(|condition| CaseState {
        is_solved: false,
        solve_condition: Some(Arc::clone(condition)),
    });
    // CR 707.9b: a folded name EXCEPTION is part of the materialized base —
    // the Step-1 seed restores the runtime marker from this every pass.
    obj.base_name_origin = (values.name_origin
        == crate::types::ability::CopiedNameOrigin::Exception)
        .then_some(crate::types::ability::CopiedNameOrigin::Exception);
    obj.base_characteristics_initialized = true;
}

/// CR 709.5b + CR 723.2b: the alternative characteristics a materialized copy stores beside its
/// face — a Room's other half (identity only: name and door cost; the halves' text rides in the
/// door-stamped definitions) or a prepare spell. `None` for any other values.
pub(crate) fn stored_alternative_of_values(values: &CopiableValues) -> Option<BackFaceData> {
    if let Some(halves) = &values.room_halves {
        return halves.right.as_ref().map(|right| BackFaceData {
            name: right.name.clone(),
            mana_cost: right.mana_cost.clone(),
            ..Default::default()
        });
    }
    values.prepare_face.as_deref().cloned()
}

/// CR 723.2b + CR 709.5b: where `obj` stores its own alternative characteristics: the
/// double-faced copy slot when set, else `back_face`.
pub(crate) fn stored_alternative_face(obj: &GameObject) -> Option<&BackFaceData> {
    obj.double_faced_token_alternative
        .as_ref()
        .or(obj.back_face.as_ref())
}

pub fn snapshot_object_face(obj: &GameObject) -> BackFaceData {
    BackFaceData {
        name: obj.name.clone(),
        power: obj.power(Reader::Bookkeeping),
        toughness: obj.toughness(Reader::Bookkeeping),
        loyalty: obj.loyalty(Reader::Bookkeeping),
        printed_loyalty: obj.printed_loyalty,
        defense: obj.defense(Reader::Bookkeeping),
        card_types: obj.card_types.clone(),
        mana_cost: obj.mana_cost.clone(),
        keywords: obj.keywords.clone(),
        // BackFaceData still stores Vec<T>; deep-clone when snapshotting.
        abilities: (*obj.abilities).clone(),
        trigger_definitions: obj
            .trigger_definitions
            .iter_all()
            .map(|entry| entry.definition.clone())
            .collect(),
        trigger_printed_origins: if obj.base_trigger_printed_origins.is_empty()
            && !obj.trigger_definitions.iter_all().any(|entry| {
                matches!(
                    &entry.occurrence,
                    TriggerDefinitionOccurrenceRef::CopiedValue { .. }
                )
            }) {
            Vec::new()
        } else {
            obj.trigger_definitions
                .iter_all()
                .map(|entry| match &entry.occurrence {
                    TriggerDefinitionOccurrenceRef::Printed { printed_index, .. } => {
                        if obj.base_trigger_printed_origins.is_empty() {
                            obj.base_printed_ref.clone().map(|printed_ref| {
                                crate::types::ability::TriggerPrintedOrigin {
                                    printed_ref,
                                    printed_occurrence: *printed_index,
                                }
                            })
                        } else {
                            obj.base_trigger_printed_origins
                                .get(*printed_index)
                                .cloned()
                                .flatten()
                        }
                    }
                    TriggerDefinitionOccurrenceRef::CopiedValue { printed_origin, .. } => {
                        printed_origin.clone()
                    }
                    TriggerDefinitionOccurrenceRef::KeywordCompanion { .. }
                    | TriggerDefinitionOccurrenceRef::CopyRetained { .. }
                    | TriggerDefinitionOccurrenceRef::Granted { .. }
                    | TriggerDefinitionOccurrenceRef::ExpandedGrant { .. }
                    | TriggerDefinitionOccurrenceRef::Unmaterialized => None,
                })
                .collect()
        },
        // CR 613.1 + CR 614.1a + CR 614.3: a face snapshot captures the face's
        // characteristic baseline, not a live replacement effect. Keep the
        // resolution-installed effect on the same object and reseed it after the
        // face baseline is restored.
        //
        // This filter is load-bearing for correctness, not tidiness.
        // `apply_back_face_to_object` writes the baseline here and separately
        // reseeds the same object's live effects. A `Resolution`-origin def reaching base
        // breaks the precondition that
        // `game_object::reseed_replacements_carrying_resolution_effects` relies on
        // ("no baseline ever contains a `Resolution` member"): the carry-over would
        // then compute `base ++ live_resolution` on EVERY layer pass, growing the
        // shield count by one per pass without bound — a Maze of Ith / regeneration /
        // Fog shield would prevent N damage events instead of one. Load-bearing for
        // the live-snapshot writers that remain (the face-down entry stash,
        // specialize, conspiracy setup, the reload fallback); face swaps use
        // `snapshot_object_base_face`, whose replacement store never holds a
        // `Resolution` def.
        //
        // Same guard `copiable_replacement_definitions` (producer side) and
        // `GameObject::sync_missing_base_characteristics` (back-fill side) already
        // apply. Filtering HERE rather than at the base write stops a snapshot
        // from restoring a stale, possibly already-consumed shield.
        replacement_definitions: obj
            .replacement_definitions
            .iter_all()
            .filter(|d| !d.is_resolution_installed())
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        // Snapshot: deref the Arc to satisfy `Definitions::from(Vec<T>)`.
        static_definitions: (*obj.base_static_definitions).clone().into(),
        color: obj.color.clone(),
        printed_ref: obj.printed_ref.clone(),
        modal: obj.modal.clone(),
        additional_cost: obj.additional_cost.clone(),
        strive_cost: obj.strive_cost.clone(),
        casting_restrictions: obj.casting_restrictions.clone(),
        casting_options: obj.casting_options.clone(),
        // The outgoing face's diagnostics ride out with it, so the return trip
        // restores them rather than inheriting whatever the other face had.
        parse_warnings: obj.parse_warnings.clone(),
        layout_kind: None,
        is_swap_snapshot: true,
    }
}

/// Snapshot an object's **printed/base** characteristics into a [`BackFaceData`],
/// deliberately ignoring any live fields that continuous effects (CR 613) may
/// have altered.
///
/// CR 707.2 + CR 613.1: this is the snapshot for every face stash that records a
/// face from an object whose live fields may carry continuous effects: face
/// swaps in any zone ([`swap_object_faces`] and the `transform.rs` stash), flip
/// (`flip::stash_flip_face`), and turning a permanent face down via a spell or
/// ability (CR 708.2a). The live fields may include layer-applied modifications
/// (e.g. a +1/+1 anthem making a 2/2 appear as 3/3, or Painter's Servant's color
/// on a card in hand). If those inflated values were stored in `back_face`,
/// [`apply_back_face_to_object`] would write them into both live and base when
/// the face returns (CR 708.8 for face-down), causing the effect to reapply from
/// an already-inflated baseline and produce a permanently-wrong value. Callers
/// materialize an uninitialized base first
/// (`GameObject::sync_missing_base_characteristics`).
///
/// Fields with no base equivalent (`modal`, `additional_cost`, `strive_cost`,
/// `casting_restrictions`, `casting_options`) are invariant after card creation
/// and are taken directly from the live object.
pub fn snapshot_object_base_face(obj: &GameObject) -> BackFaceData {
    BackFaceData {
        name: obj.base_name.clone(),
        power: obj.copiable_base_power(Reader::Bookkeeping),
        toughness: obj.copiable_base_toughness(Reader::Bookkeeping),
        loyalty: obj.base_loyalty,
        printed_loyalty: obj.base_printed_loyalty,
        defense: obj.base_defense,
        card_types: obj.base_card_types.clone(),
        mana_cost: obj.base_mana_cost.clone(),
        keywords: obj.base_keywords.clone(),
        abilities: (*obj.base_abilities).clone(),
        // Share the Arc rather than deep-cloning the Vec — semantically
        // identical and avoids an allocation on every face-down resolution.
        trigger_definitions: Arc::clone(&obj.base_trigger_definitions).into(),
        trigger_printed_origins: obj.base_trigger_printed_origins.clone(),
        replacement_definitions: Arc::clone(&obj.base_replacement_definitions).into(),
        static_definitions: Arc::clone(&obj.base_static_definitions).into(),
        color: obj.base_color.clone(),
        printed_ref: obj.base_printed_ref.clone(),
        // Casting metadata: invariant after card creation, no base equivalent.
        modal: obj.modal.clone(),
        additional_cost: obj.additional_cost.clone(),
        strive_cost: obj.strive_cost.clone(),
        casting_restrictions: obj.casting_restrictions.clone(),
        casting_options: obj.casting_options.clone(),
        // Face-derived, with no base/live split to choose between: nothing writes
        // `parse_warnings` except a face install, so the live field IS the printed
        // face's diagnostics and the layer system never touches it.
        parse_warnings: obj.parse_warnings.clone(),
        layout_kind: None,
        is_swap_snapshot: true,
    }
}

// ---------------------------------------------------------------------------
// Conjure-target effect walker
//
// `Effect::Conjure` (digital-only, no CR entry) creates a card from outside the
// game (`game/effects/conjure.rs`). The handler resolves the conjured face from
// `GameState::card_face_registry`, which previously held *every* card face in the
// database — a full-DB clone on each game init. `rehydrate_game_from_card_db` now
// scopes the registry to the transitive closure of outside-the-game names over the
// seed faces present in the game (objects + deck pools), by two legs: meld results
// always, and conjure targets and spellbook faces only when the game's format
// admits digital-only cards (`GameFormat::admits_digital_only_cards`).
//
// These wrappers yield every conjure name reachable from a `CardFace`. The
// traversal itself lives in `crate::types::ability_visit`, which owns the
// wildcard-free `Effect` / `ContinuousModification` / `AbilityCost` matches: a
// future variant carrying a nested `Box<Effect>` / `Box<AbilityDefinition>` is a
// compile error there. These wrappers supply only the conjure/meld
// name-extraction leaf (`collect_conjure_names`).
//
// The reusable visitor this file's TODO asked for now exists:
// `crate::types::ability_visit`. `game/coverage.rs` is still NOT migrated — its
// pass builds `ParsedItem` trees rather than yielding `Effect`s, and
// `types::ability_visit::ability_tree_any` is deliberately narrower (it has a `_ => {}`
// wildcard); broadening it would change the coverage report. See the
// `types::ability_visit` module doc.
// ---------------------------------------------------------------------------

/// Outside-the-game card names a game's faces can reach, split by what kind of
/// card can produce them. The paper leg is every format's (meld's third card,
/// CR 701.42; a CR 707.13 copy created from a name); the digital leg exists only
/// on Arena-only cards. Named for the AXIS rather than for its first producer,
/// so a second paper producer does not have to seed a leg called `meld`.
#[derive(Default)]
struct OutsideGameSeeds {
    paper: Vec<String>,
    digital: Vec<String>,
}

/// Which legs of [`OutsideGameSeeds`] a game can reach.
#[derive(Clone, Copy)]
enum OutsideGameLegs {
    Paper,
    PaperAndDigital,
}

impl OutsideGameLegs {
    fn of(format: GameFormat) -> Self {
        if format.admits_digital_only_cards() {
            OutsideGameLegs::PaperAndDigital
        } else {
            OutsideGameLegs::Paper
        }
    }
}

impl OutsideGameSeeds {
    /// Move into `out` the seed legs `legs` admits.
    fn drain_admitted_by(self, legs: OutsideGameLegs, out: &mut Vec<String>) {
        out.extend(self.paper);
        match legs {
            OutsideGameLegs::Paper => {}
            OutsideGameLegs::PaperAndDigital => out.extend(self.digital),
        }
    }
}

/// Collect every outside-the-game name reachable from a single card face's
/// ability set.
fn collect_conjure_names_from_face(face: &CardFace, out: &mut OutsideGameSeeds) {
    for ability in &face.abilities {
        walk_ability_def(ability, out);
    }
    for trigger in &face.triggers {
        walk_trigger(trigger, out);
    }
    for static_def in &face.static_abilities {
        walk_static(static_def, out);
    }
    for replacement in &face.replacements {
        walk_replacement(replacement, out);
    }
    // Alchemy spellbook: every card a spellbook draft can produce must be in the
    // registry to be instantiable by the conjure path.
    out.digital.extend(face.metadata.spellbook.iter().cloned());
}

/// The conjure/meld name extraction that `visit_effect` used to inline. Split
/// out so the traversal itself is reusable (see `types::ability_visit`).
fn collect_conjure_names(effect: &Effect, out: &mut OutsideGameSeeds) {
    match effect {
        Effect::Conjure { cards, .. } => {
            // Only named-conjure has a static card name to seed into the face
            // registry. Duplicate-conjure copies a card already in play (its face
            // travels on the referenced object), so there is nothing to preload.
            for conjure_card in cards {
                if let ConjureSource::Named { name } = &conjure_card.source {
                    out.digital.push(name.clone());
                }
            }
        }
        // CR 707.13: the literal form of "create a copy of a card named X" has a
        // static name to seed, exactly like a named conjure. The chosen-name form
        // (`name: None`) has none HERE — its candidate names live on the choice,
        // seeded by the `Choose` arm below.
        Effect::CreateCardCopyByName {
            name: Some(name), ..
        } => out.paper.push(name.clone()),
        // CR 201.4 + CR 707.13: a CLOSED card-name domain is an Oracle-printed
        // list of cards the ability can materialize (Garth One-Eye's six), so
        // every one of them has to be in the registry before the copy is created —
        // otherwise the resolver looks up a name that was never preloaded and
        // creates nothing. Scoped to the closed domain on purpose: the OPEN
        // "choose a card name" prompt ranges over every card in Magic, which is
        // the reason `card_face_registry` is a scoped preload and not the whole
        // database.
        Effect::Choose {
            choice_type: ChoiceType::CardName { options, .. },
            ..
        } => out.paper.extend(options.iter().cloned()),
        // CR 701.42 / CR 713.1b: the melded permanent presents the `result`
        // card's characteristics, but `result` is an outside-the-game third card.
        // Seed its name so `build_conjure_registry` preloads its `CardFace` into
        // `card_face_registry`. `source` and `partner` are live battlefield
        // objects the resolver finds by printed identity — they need no registry
        // seeding.
        Effect::Meld { result, .. } => out.paper.push(result.clone()),
        Effect::DraftFromSpellbook {
            book: Some(book), ..
        } => out.digital.extend(book.iter().cloned()),
        _ => {}
    }
}

fn walk_ability_def(def: &AbilityDefinition, out: &mut OutsideGameSeeds) {
    let _ = visit_ability_def(def, &mut |effect| {
        collect_conjure_names(effect, out);
        ControlFlow::Continue(())
    });
}

fn walk_trigger(trigger: &TriggerDefinition, out: &mut OutsideGameSeeds) {
    let _ = visit_trigger(trigger, &mut |effect| {
        collect_conjure_names(effect, out);
        ControlFlow::Continue(())
    });
}

fn walk_replacement(replacement: &ReplacementDefinition, out: &mut OutsideGameSeeds) {
    let _ = visit_replacement(replacement, &mut |effect| {
        collect_conjure_names(effect, out);
        ControlFlow::Continue(())
    });
}

fn walk_static(static_def: &StaticDefinition, out: &mut OutsideGameSeeds) {
    let _ = visit_static(static_def, &mut |effect| {
        collect_conjure_names(effect, out);
        ControlFlow::Continue(())
    });
}

fn walk_resolved(ability: &ResolvedAbility, out: &mut OutsideGameSeeds) {
    walk_effect(&ability.effect, out);
    for mode in &ability.mode_abilities {
        walk_ability_def(mode, out);
    }
    for (_, child) in ability.child_links() {
        walk_resolved(child, out);
    }
}

fn walk_effect(effect: &Effect, out: &mut OutsideGameSeeds) {
    let _ = visit_effect(effect, &mut |e| {
        collect_conjure_names(e, out);
        ControlFlow::Continue(())
    });
}

/// Collect every outside-the-game name seeded by the faces present in the game:
/// each object's printed face (resolved via the database) plus every deck-pool
/// face (carried inline as `DeckEntry.card`).
/// An object's own abilities, copy effects and waiting abilities seed too: a token or a
/// departed source can leave no other face with the same instruction.
fn collect_seed_conjure_names(state: &GameState, db: &CardDatabase) -> OutsideGameSeeds {
    let mut names = OutsideGameSeeds::default();

    for object in state.objects.values() {
        for ability in object.base_abilities.iter() {
            walk_ability_def(ability, &mut names);
        }
        for trigger in object.base_trigger_definitions.iter() {
            walk_trigger(trigger, &mut names);
        }
        for static_def in object.base_static_definitions.iter() {
            walk_static(static_def, &mut names);
        }
        for replacement in object.base_replacement_definitions.iter() {
            walk_replacement(replacement, &mut names);
        }
        if let Some(printed_ref) = &object.printed_ref {
            if let Some(face) = db.get_face_by_printed_ref(printed_ref) {
                collect_conjure_names_from_face(face, &mut names);
            }
        }
    }

    for modification in state
        .transient_continuous_effects
        .iter()
        .flat_map(|effect| &effect.modifications)
    {
        let _ = visit_continuous_mod(modification, &mut |effect| {
            collect_conjure_names(effect, &mut names);
            ControlFlow::<()>::Continue(())
        });
    }
    state.for_each_loop_ability_carrier(&mut |_, ability| walk_resolved(ability, &mut names));
    for ability in state.resolution_stack.paused_abilities() {
        walk_resolved(ability, &mut names);
    }
    for owner in PendingCastOwner::ALL {
        if let Some(pending) = state.pending_cast_at(owner) {
            walk_resolved(&pending.ability, &mut names);
        }
    }

    for pool in &state.deck_pools {
        let entry_lists = [
            &pool.registered_main,
            &pool.registered_sideboard,
            &pool.current_main,
            &pool.current_sideboard,
            &pool.registered_companion,
            &pool.current_companion,
            &pool.registered_commander,
            &pool.current_commander,
        ];
        for entry_list in entry_lists {
            for entry in entry_list.iter() {
                collect_conjure_names_from_face(&entry.card, &mut names);
            }
        }
    }

    names
}

/// Build the scoped outside-the-game face registry: the transitive closure of
/// faces reachable from the seed faces present in the game, taking the seed legs
/// the game's format admits. The closure follows those names (a conjured card may
/// itself conjure another) to a fixpoint, applying the same format gate at every
/// step. Returns the registry plus every admitted name encountered along the way
/// (used by the debug-only walker-coverage safety net).
pub(crate) fn build_conjure_registry(
    state: &GameState,
    db: &CardDatabase,
) -> (HashMap<String, CardFace>, Vec<String>) {
    let legs = OutsideGameLegs::of(state.format_config.format);
    let mut pending = Vec::new();
    collect_seed_conjure_names(state, db).drain_admitted_by(legs, &mut pending);
    resolve_outside_game_closure(pending, legs, db)
}

/// Resolve `pending` outside-the-game names, and every name their faces reach
/// under `legs`, to a fixpoint. Returns the resolved faces keyed as the Conjure
/// and meld resolvers look them up, plus every admitted name encountered.
fn resolve_outside_game_closure(
    mut pending: Vec<String>,
    legs: OutsideGameLegs,
    db: &CardDatabase,
) -> (HashMap<String, CardFace>, Vec<String>) {
    // Fed only from `pending`, so a gated-out name can never reach the debug
    // safety net in `rehydrate_card_db_metadata` or `card_subset.rs`'s universe.
    let mut all_collected = pending.clone();

    // Transitive closure: resolve each pending name, insert its face, and walk
    // it for further conjure names until the frontier is empty.
    let mut registry: HashMap<String, CardFace> = HashMap::new();
    while let Some(name) = pending.pop() {
        // The Conjure handler keys lookups by `name.to_lowercase()`
        // (game/effects/conjure.rs); mirror that exactly so resolution hits.
        let key = name.to_lowercase();
        if registry.contains_key(&key) {
            continue;
        }
        let Some(face) = db.get_face_by_name(&name) else {
            continue;
        };
        let before = pending.len();
        let mut seeds = OutsideGameSeeds::default();
        collect_conjure_names_from_face(face, &mut seeds);
        seeds.drain_admitted_by(legs, &mut pending);
        all_collected.extend_from_slice(&pending[before..]);
        registry.insert(key, face.clone());
    }

    (registry, all_collected)
}

/// Faces from outside the game `face` can reach, resolved for both sides of
/// the digital-only format gate. A card entering mid-game carries these so its
/// entry can extend the game's registry without consulting the database.
pub fn outside_game_faces_for(face: &CardFace, db: &CardDatabase) -> OutsideGameFaces {
    let closure = |legs| {
        let mut seeds = OutsideGameSeeds::default();
        collect_conjure_names_from_face(face, &mut seeds);
        let mut pending = Vec::new();
        seeds.drain_admitted_by(legs, &mut pending);
        resolve_outside_game_closure(pending, legs, db).0
    };
    let paper = closure(OutsideGameLegs::Paper);
    let sorted = |faces: HashMap<String, CardFace>| {
        let mut faces: Vec<(String, CardFace)> = faces.into_iter().collect();
        faces.sort_by(|(a, _), (b, _)| a.cmp(b));
        faces.into_iter().map(|(_, face)| face).collect::<Vec<_>>()
    };
    let digital = closure(OutsideGameLegs::PaperAndDigital)
        .into_iter()
        .filter(|(key, _)| !paper.contains_key(key))
        .collect();
    OutsideGameFaces {
        paper: sorted(paper),
        digital: sorted(digital),
    }
}

/// CR 701.42a: add the outside-the-game faces a card entering mid-game can
/// reach — its meld pair's combined back — to `card_face_registry`, under this
/// game's digital-only format gate, exactly as if it had started in the game.
pub fn extend_card_face_registry(state: &mut GameState, faces: &OutsideGameFaces) {
    let digital: &[CardFace] = match OutsideGameLegs::of(state.format_config.format) {
        OutsideGameLegs::Paper => &[],
        OutsideGameLegs::PaperAndDigital => &faces.digital,
    };
    let missing: Vec<&CardFace> = faces
        .paper
        .iter()
        .chain(digital)
        .filter(|face| {
            !state
                .card_face_registry
                .contains_key(&face.name.to_lowercase())
        })
        .collect();
    if missing.is_empty() {
        return;
    }
    let registry = Arc::make_mut(&mut state.card_face_registry);
    for face in missing {
        registry.insert(face.name.to_lowercase(), face.clone());
    }
}

/// CR 712 / CR 713 / CR 716 / CR 723: Build the other printed face for a face-complete
/// card source. This is shared by normal database hydration and debug card
/// batches so a paused batch can retain DFC/Adventure/Omen/Meld/Prepare data
/// without consulting the card database again on resume.
pub fn back_face_for_card_face(db: &CardDatabase, card_face: &CardFace) -> Option<BackFaceData> {
    let printed_ref = printed_ref_from_face(card_face);
    back_face_for_card_face_with_printed_ref(db, card_face, printed_ref.as_ref())
}

fn back_face_for_card_face_with_printed_ref(
    db: &CardDatabase,
    card_face: &CardFace,
    printed_ref: Option<&PrintedCardRef>,
) -> Option<BackFaceData> {
    let second_face = db
        .get_by_name(&card_face.name)
        .and_then(|card_rules| match &card_rules.layout {
            // CR 709.3: Split cards expose both halves; attach whichever half is not `card_face`.
            CardLayout::Split(front, back) => {
                let other = if front.name.eq_ignore_ascii_case(&card_face.name) {
                    back
                } else {
                    front
                };
                Some((LayoutKind::Split, other))
            }
            // CR 716: Adventurer cards have alternative Adventure characteristics.
            CardLayout::Adventure(_, back) => Some((LayoutKind::Adventure, back)),
            // CR 712 / CR 713: Transforming, modal, meld, and omen cards need their other face.
            CardLayout::Transform(_, back) => Some((LayoutKind::Transform, back)),
            CardLayout::Modal(_, back) => Some((LayoutKind::Modal, back)),
            CardLayout::Meld(_, back) => Some((LayoutKind::Meld, back)),
            CardLayout::Omen(_, back) => Some((LayoutKind::Omen, back)),
            // CR 710.1b: a flip card's alternative name, text box, type line,
            // power, and toughness live on its bottom half. Stored in the same
            // `back_face` slot so `flip::flip_permanent` can apply it — the
            // `LayoutKind::Flip` tag is what keeps it out of every double-faced
            // path (`transform::is_double_faced_permanent`,
            // `transform::transform_permanent`, MDFC/Adventure face choice).
            CardLayout::Flip(_, back) => Some((LayoutKind::Flip, back)),
            // CR 723: Preparation cards expose prepare-spell characteristics.
            CardLayout::Prepare(_, back) => Some((LayoutKind::Prepare, back)),
            _ => None,
        })
        .or_else(|| {
            let layout_kind = card_face
                .scryfall_oracle_id
                .as_deref()
                .and_then(|id| db.get_layout_kind(id))
                .unwrap_or(LayoutKind::Single);
            printed_ref
                .and_then(|printed_ref| db.get_other_face_by_printed_ref(printed_ref))
                .map(|face| (layout_kind, face))
        });
    let (layout_kind, face) = second_face?;

    let mut back = BackFaceData {
        name: String::new(),
        power: None,
        toughness: None,
        loyalty: None,
        printed_loyalty: None,
        defense: None,
        card_types: Default::default(),
        mana_cost: Default::default(),
        keywords: Vec::new(),
        abilities: Vec::new(),
        trigger_definitions: crate::types::definitions::Definitions::default(),
        replacement_definitions: crate::types::definitions::Definitions::default(),
        static_definitions: crate::types::definitions::Definitions::default(),
        color: Vec::new(),
        printed_ref: None,
        modal: None,
        additional_cost: None,
        strive_cost: None,
        casting_restrictions: Vec::new(),
        casting_options: Vec::new(),
        // Empty seed; `apply_card_face_to_back_face` below fills it from the face.
        parse_warnings: Vec::new(),
        layout_kind: None,
        is_swap_snapshot: false,
        trigger_printed_origins: Vec::new(),
    };
    apply_card_face_to_back_face(&mut back, face);
    if layout_kind != LayoutKind::Single {
        back.layout_kind = Some(layout_kind);
    }
    Some(back)
}

/// CR 712 / CR 716 / CR 723: Attach the other printed face to `obj.back_face`
/// when absent. Required for transformed zone changes (Fable of the
/// Mirror-Breaker chapter III, Ajani flip triggers), adventurer casts, MDFC
/// casts, and prepare spell access. Without this, `deliver_replaced_zone_change`
/// silently skips transform when `back_face` is `None` and saga ETB lore-counter
/// replacements fire on the front face.
pub fn populate_back_face_if_dfc(obj: &mut GameObject, db: &CardDatabase, card_face: &CardFace) {
    if obj.back_face.is_none() {
        obj.back_face =
            back_face_for_card_face_with_printed_ref(db, card_face, obj.printed_ref.as_ref());
    }
}

/// CR 400.11b + CR 702.102d + CR 709.3 + CR 712.6a + CR 713.5a: Resolve the canonical
/// database-face-order `(front, back)` pair for `card_face` against `db`.
/// Always places face index 0 (left half of a split/Fuse card, front face of
/// a DFC/MDFC/Adventure/Flip/Omen/Meld/Prepare) in `front` and face index 1
/// in `back`, regardless of which face `card_face` represents.
fn canonical_printed_faces<'a>(
    db: &'a CardDatabase,
    card_face: &'a CardFace,
) -> (&'a CardFace, Option<BackFaceData>) {
    let front = card_face
        .metadata
        .off_stack_face
        .as_deref()
        .or_else(|| db.canonical_front_face_of(card_face))
        .unwrap_or(card_face);
    let front_ref = printed_ref_from_face(front);
    let back = back_face_for_card_face_with_printed_ref(db, front, front_ref.as_ref());
    (front, back)
}

/// CR 400.11b + CR 702.102d + CR 709.3 + CR 709.4a + CR 712.6a: Resolve the
/// canonical `(front, back)` pair for an outside-the-game `CardFace`,
/// consulting `state.card_db` first and falling back to
/// `state.outside_game_back_faces`. Returns `None` for single-faced cards or
/// faces with no known second face.
pub(crate) fn resolve_outside_game_printed_pair(
    state: &GameState,
    card_face: &CardFace,
) -> Option<(CardFace, BackFaceData)> {
    if let Some(db) = state.card_db.as_deref() {
        let (front, back) = canonical_printed_faces(db, card_face);
        return back.map(|back| (front.clone(), back));
    }
    let lookup = printed_ref_from_face(card_face)
        .and_then(|r| state.outside_game_back_faces.get(&r))
        .or_else(|| {
            card_face
                .metadata
                .off_stack_face
                .as_deref()
                .and_then(printed_ref_from_face)
                .and_then(|r| state.outside_game_back_faces.get(&r))
        });
    lookup.map(|entry| (entry.front.clone(), entry.back.clone()))
}

/// CR 400.11b + CR 702.102d + CR 709.3 + CR 712.6a + CR 713.5a: Initialize a newly
/// materialized outside-game `GameObject` in canonical database face order
/// (face index 0 as the live face, face index 1 in `back_face` with
/// `layout_kind`, plus `specialize_faces`). Consults `state.card_db` first,
/// falling back to `state.outside_game_back_faces` when `card_db` was not
/// installed (e.g. `load_and_hydrate_decks` without `install_card_db`).
pub(crate) fn initialize_printed_card_from_face(
    state: &mut GameState,
    obj_id: ObjectId,
    card_face: &CardFace,
) {
    let card_db = state
        .card_db
        .as_ref()
        .map(|handle| Arc::clone(handle.arc()));
    let printed_faces = Arc::clone(&state.outside_game_back_faces);
    let Some(obj) = state.objects.get_mut(&obj_id) else {
        return;
    };
    if let Some(db) = card_db.as_deref() {
        let (front, back) = canonical_printed_faces(db, card_face);
        apply_card_face_to_object(obj, front);
        if obj.back_face.is_none() {
            obj.back_face = back;
        }
        populate_specialize_faces(obj, db, front);
        return;
    }
    let cached = printed_ref_from_face(card_face)
        .and_then(|r| printed_faces.get(&r))
        .or_else(|| {
            card_face
                .metadata
                .off_stack_face
                .as_deref()
                .and_then(printed_ref_from_face)
                .and_then(|r| printed_faces.get(&r))
        });
    if let Some(printed) = cached {
        apply_card_face_to_object(obj, &printed.front);
        if obj.back_face.is_none() {
            obj.back_face = Some(printed.back.clone());
        }
    } else {
        let primary_face = card_face
            .metadata
            .off_stack_face
            .as_deref()
            .unwrap_or(card_face);
        apply_card_face_to_object(obj, primary_face);
    }
}

/// CR 702.146a + CR 712.6b: Restore the swap-snapshot provenance bit on state
/// serialized before that bit existed.
///
/// The pre-change contract was implicit: [`snapshot_object_face`] erased
/// `layout_kind`, and readers took that erasure to mean "this stored face is the
/// object's stashed other half". `BackFaceData::is_swap_snapshot` replaced it
/// with an explicit marker, which `serde(default)` reads as `false` for every
/// earlier save — so a permanent that was already face-swapped when the game was
/// stored loads with its provenance gone. Disturb pays for that directly: the
/// keyword sits on the card's FRONT face and the card is cast transformed
/// (CR 702.146a), so [`crate::game::keywords::effective_disturb_cost`] can only
/// reach it through the stashed face, and only through this marker.
///
/// The legacy signature is the erased layout AND the object's own record that it
/// is currently showing its alternative face. Those flags are set by the same
/// authorities that take the snapshot — face-down (CR 708.2a), flip
/// (CR 710.1b), transform (CR 712), specialize — so this asks the instance that
/// already knows instead of inferring a swap from the stored face's shape.
/// Requiring both halves is what keeps a still-unswapped printed back face out:
/// such a face carries none of those flags, so an absent layout alone can never
/// promote it to a snapshot.
///
/// Must run BEFORE [`reapply_printed_faces_from_card_db`], which repairs the
/// erased `layout_kind` and would otherwise consume the signature this reads.
/// The bit is read at query time and is not part of the public view, so a
/// restoration needs no revision bump of its own.
fn restore_legacy_swap_snapshot_provenance(state: &mut GameState) {
    let object_ids: Vec<_> = state.objects.keys().copied().collect();
    for object_id in object_ids {
        let Some(obj) = state.objects.get_mut(&object_id) else {
            continue;
        };
        let shows_alternative_face =
            obj.face_down || obj.flipped || obj.transformed || obj.specialized_color.is_some();
        if !shows_alternative_face {
            continue;
        }
        let Some(back_face) = obj.back_face.as_mut() else {
            continue;
        };
        if back_face.is_swap_snapshot || back_face.layout_kind.is_some() {
            continue;
        }
        back_face.is_swap_snapshot = true;
    }
}

/// Digital-only Alchemy (no CR entry): v0.151.0 and older counted a perpetual bonus as
/// base power and toughness (CR 208.4b) and recorded no base without it. Recover that
/// base for each face where the save establishes it, and leave the others as saved.
///
/// Must run BEFORE [`reapply_printed_faces_from_card_db`], like the pass above.
fn restore_legacy_perpetual_bases(state: &mut GameState, db: &CardDatabase) {
    let old_ids: Vec<_> = state
        .objects
        .iter()
        .filter(|(_, obj)| {
            obj.perpetual_pt_bases.is_none() && obj.perpetual_mods.iter().any(edits_pt)
        })
        .map(|(id, _)| *id)
        .collect();
    if old_ids.is_empty() {
        return;
    }
    let copied_ids = objects_under_a_copy_effect(state);
    let printed_pt = |face: &CardFace| parse_pt(&face.power).zip(parse_pt(&face.toughness));
    let mut changed = false;
    for object_id in old_ids {
        let obj = state
            .objects
            .get_mut(&object_id)
            .expect("id from live keys");
        let edits = &obj.perpetual_mods;
        // The display reference of a copy names the copied card.
        let shows_copy = obj.base_printed_ref.is_none() && copied_ids.contains(&object_id);
        let own_face = obj
            .base_printed_ref
            .as_ref()
            .or(obj.printed_ref.as_ref())
            .filter(|_| !shows_copy)
            .and_then(|reference| db.get_face_by_printed_ref(reference));
        // CR 708.2: the edits of the card under a face-down body are not in the body's base.
        let face_down_body = obj.face_down
            && matches!(obj.zone, Zone::Stack | Zone::Battlefield)
            && obj.back_face.is_some();
        let saved_shown = obj
            .copiable_base_power(Reader::Bookkeeping)
            .zip(obj.copiable_base_toughness(Reader::Bookkeeping));
        let shown = saved_shown.and_then(|saved| match own_face {
            _ if face_down_body || shows_copy => None,
            Some(face) if !obj.is_token => {
                sole_base(&legacy_unboosted_bases(saved, printed_pt(face)?, edits)?)
            }
            // A reload did not rewrite a token, or a card that is not in the database.
            _ if obj.back_face.is_none() && !obj.face_down => {
                let base = without_last_bonuses(saved, edits)?;
                // But a token can be a copied spell that a reload had rewritten.
                match own_face.and_then(printed_pt) {
                    Some(printed) => legacy_unboosted_bases(saved, printed, edits)?
                        .iter()
                        .all(|other| *other == base)
                        .then_some(base),
                    None => Some(base),
                }
            }
            _ => None,
        });
        let saved_stored = obj
            .back_face
            .as_ref()
            .and_then(|stored| stored.power.zip(stored.toughness));
        let stored = saved_stored.filter(|_| !obj.is_token).and_then(|saved| {
            let face = match &obj.back_face.as_ref()?.printed_ref {
                Some(reference) => db.get_face_by_printed_ref(reference),
                None => own_face.filter(|_| face_down_body),
            }?;
            sole_base(&legacy_unboosted_bases(saved, printed_pt(face)?, edits)?)
        });

        // Even when nothing is recovered: the next save is not an old one.
        obj.ensure_perpetual_pt_record();
        obj.set_shown_perpetual_base(shown.filter(|_| shown != saved_shown));
        obj.set_stored_perpetual_base(stored.filter(|_| stored != saved_stored));
        if obj.shown_perpetual_base().is_some() {
            obj.reset_pt_to_base();
            changed = true;
        }
    }
    if changed {
        super::layers::mark_layers_full(state);
    }
}

/// Whether a perpetual edit changes power and toughness.
fn edits_pt(edit: &PerpetualModification) -> bool {
    match edit {
        PerpetualModification::SetBasePowerToughness { .. }
        | PerpetualModification::ModifyPowerToughness { .. }
        | PerpetualModification::Become { .. } => true,
        PerpetualModification::GrantKeywords { .. }
        | PerpetualModification::ModifyCost { .. }
        | PerpetualModification::GrantAbility { .. } => false,
    }
}

fn sole_base(bases: &HashSet<(i32, i32)>) -> Option<(i32, i32)> {
    bases.iter().copied().next().filter(|_| bases.len() == 1)
}

/// Every base v0.150.0 could have baked into `saved`. There a setter replaced the base and
/// dropped the earlier bonuses, and a bonus added to it. A reload rewrote the base to the
/// printed one but kept the list of edits, and a face takes only the edits made while it
/// is shown, so any of the edits can be missing from `saved`.
fn legacy_unboosted_bases(
    saved: (i32, i32),
    printed: (i32, i32),
    edits: &[PerpetualModification],
) -> Option<HashSet<(i32, i32)>> {
    // (base with the bonuses, base without them)
    let mut readings = HashSet::from([(printed, printed)]);
    for edit in edits {
        let edited: Vec<_> = readings
            .iter()
            .filter_map(|&(baked, base)| match edit {
                PerpetualModification::ModifyPowerToughness {
                    power: QuantityExpr::Fixed { value: power },
                    toughness: QuantityExpr::Fixed { value: toughness },
                    keywords: _,
                } => Some((
                    (
                        baked.0.saturating_add(*power),
                        baked.1.saturating_add(*toughness),
                    ),
                    base,
                )),
                PerpetualModification::SetBasePowerToughness { power, toughness }
                | PerpetualModification::Become {
                    power, toughness, ..
                } => Some(((*power, *toughness), (*power, *toughness))),
                // `apply_perpetual_modification` never records a live expression.
                PerpetualModification::ModifyPowerToughness { .. }
                | PerpetualModification::GrantKeywords { .. }
                | PerpetualModification::ModifyCost { .. }
                | PerpetualModification::GrantAbility { .. } => None,
            })
            .collect();
        readings.extend(edited);
        // ponytail: repeated doubling doubles the readings, so give up on a card with this
        // many. It stays as saved.
        if readings.len() > 10_000 {
            return None;
        }
    }
    Some(
        readings
            .into_iter()
            .filter(|(baked, _)| *baked == saved)
            .map(|(_, base)| base)
            .collect(),
    )
}

/// `saved` without the bonuses given after the last setter. `None` when that setter did
/// not set what is left.
fn without_last_bonuses(saved: (i32, i32), edits: &[PerpetualModification]) -> Option<(i32, i32)> {
    let mut base = saved;
    for edit in edits.iter().rev() {
        match edit {
            PerpetualModification::ModifyPowerToughness {
                power: QuantityExpr::Fixed { value: power },
                toughness: QuantityExpr::Fixed { value: toughness },
                keywords: _,
            } => {
                base = (
                    base.0.saturating_sub(*power),
                    base.1.saturating_sub(*toughness),
                );
            }
            PerpetualModification::SetBasePowerToughness { power, toughness }
            | PerpetualModification::Become {
                power, toughness, ..
            } => return (base == (*power, *toughness)).then_some(base),
            PerpetualModification::ModifyPowerToughness { .. }
            | PerpetualModification::GrantKeywords { .. }
            | PerpetualModification::ModifyCost { .. }
            | PerpetualModification::GrantAbility { .. } => {}
        }
    }
    Some(base)
}

pub fn rehydrate_game_from_card_db(state: &mut GameState, db: &CardDatabase) {
    rehydrate_game_from_card_db_with_finalization(
        state,
        db,
        CardDbRehydrationFinalization::Immediate,
    );
}

/// Install the shared card-database handle on `state`.
///
/// The single authority for `GameState::card_db`. Every path that builds or
/// restores a game must call this: the Momir Basic emblem's random creature
/// draw (CR 707.2 + CR 202.3) queries the whole card corpus at resolution
/// time through this handle, and without it the emblem can create nothing.
///
/// Deliberately separate from [`rehydrate_game_from_card_db`], which takes a
/// borrowed `&CardDatabase` and therefore has no `Arc` to share. Callers that
/// own the database as an `Arc` (the WASM engine's `CARD_DB`, the server's
/// session store) call both.
pub fn install_card_db(state: &mut GameState, db: std::sync::Arc<CardDatabase>) {
    state.card_db = Some(CardDbHandle::new(db));
}

/// Repair the display route of Horde token-layout objects from saves written
/// before creation stamped it: such an object persists `is_horde_deck_token`
/// with default `Card` routing and no `printed_ref`, so the reapply above
/// skips it and the client discards its token art ref for `Card` routing
/// (a revealed graveyard Event renders as a blank placeholder).
///
/// The predicate mirrors the layer authority (`seed_live_characteristics_from_base`
/// routes `Token` iff `is_token && base_printed_ref.is_none()`), which heals
/// battlefield recipients on every pass — this covers exactly the
/// off-battlefield population the layers pass never visits. Real cards keep
/// `Card` routing: classic Horde library cards carry `is_token = false`,
/// token-copies of real cards carry `base_printed_ref`, and a live
/// `printed_ref` the reapply confirmed is conservatively left alone. Display
/// only: contributes no `changed_any`, so no revision bump, layer flush, or
/// finalization follows. Hidden library and Boss-pile objects repair here too
/// and are re-concealed per-projection by `redact_printed_identity`.
/// Also recovers the corrected Horde token art ref through the existing preset
/// identity (CR 111.3: characteristics define token game state, while art
/// selection is a client presentation concern): an object whose stored
/// `token_image_ref` resolves via `known_token_preset_by_id`, whose preset
/// carries its own ref, and whose stored ref differs from the preset's has
/// the whole `TokenImageRef` replaced with `horde_token_image_ref(preset)` —
/// the creation stamp, reused verbatim, never field-merged. The ref predicate
/// is deliberately decoupled from the routing predicate above, so objects that
/// already route as `Token` but carry a stale ref (post-routing-repair saves,
/// future overlay corrections) heal on the next restore too.
fn repair_horde_token_display_routes(state: &mut GameState) {
    use crate::game::game_object::DisplaySource;

    // `ObjectMap` offers no `values_mut`: collect ids first, then mutate
    // through `get_mut` (the `reapply_printed_faces_from_card_db` pattern).
    let object_ids: Vec<_> = state.objects.keys().copied().collect();
    for object_id in object_ids {
        let repair = state.objects.get(&object_id).is_some_and(|obj| {
            obj.is_horde_deck_token
                && obj.is_token
                && obj.printed_ref.is_none()
                && obj.base_printed_ref.is_none()
                && obj.display_source != DisplaySource::Token
        });
        if repair {
            state
                .objects
                .get_mut(&object_id)
                .expect("id from live keys")
                .display_source = DisplaySource::Token;
        }
        // Ref recovery through the stored preset identity: whole-ref
        // replacement with the creation stamp. Decoupled from `repair` above
        // by design (see doc comment): already-`Token`-routed objects with a
        // stale ref heal here too.
        let healed_ref = state.objects.get(&object_id).and_then(|obj| {
            if !(obj.is_horde_deck_token && obj.is_token) {
                return None;
            }
            let stored = obj.token_image_ref.as_ref()?;
            let preset = crate::game::token_presets::known_token_preset_by_id(&stored.preset_id)?;
            // An imageless preset cannot supply a corrected ref; leave it alone.
            preset.token_image_ref.as_ref()?;
            let expected = crate::game::deck_loading::horde_token_image_ref(preset);
            if *stored != expected {
                Some(expected)
            } else {
                None
            }
        });
        if let Some(expected) = healed_ref {
            state
                .objects
                .get_mut(&object_id)
                .expect("id from live keys")
                .token_image_ref = Some(expected);
        }
    }
}

/// Rehydrate printed-card state while explicitly choosing whether this call is
/// its public-state boundary. Restore owners use [`CardDbRehydrationFinalization::Defer`]
/// so the prepared restore token can perform the sole finalization after all
/// runtime fields are present.
pub fn rehydrate_game_from_card_db_with_finalization(
    state: &mut GameState,
    db: &CardDatabase,
    finalization: CardDbRehydrationFinalization,
) {
    restore_legacy_copy_solve_conditions(state, db);
    // A recovered trigger can be the only seed for its draft choices.
    recover_spellbook_lists(state, db);
    rehydrate_card_db_metadata(state, db);
    rehydrate_printed_faces(state, db, finalization);
    rehydrate_recovery_checkpoint_faces(state, db);
}

/// The printed-face restore of one executable board: the live game, or the
/// recovery checkpoint a parked payment settles onto.
fn rehydrate_printed_faces(
    state: &mut GameState,
    db: &CardDatabase,
    finalization: CardDbRehydrationFinalization,
) {
    restore_legacy_swap_snapshot_provenance(state);
    restore_legacy_perpetual_bases(state, db);
    let (changed_any, changed_battlefield) = reapply_printed_faces_from_card_db(state, db);
    repair_battlefield_trigger_index_after_face_reapply(state, changed_battlefield);
    repair_horde_token_display_routes(state);

    if changed_any || state.layers_dirty.is_dirty() {
        bump_state_revision(state);
        mark_public_state_all_dirty(state);
        if matches!(finalization, CardDbRehydrationFinalization::Immediate) {
            finalize_public_state(state);
        }
    }
}

/// The display face is a candidate, not proof: restore only the condition of an
/// ability stored in the copy.
fn restore_legacy_copy_solve_conditions(state: &mut GameState, db: &CardDatabase) {
    for effect in state.transient_continuous_effects.iter_mut() {
        for modification in effect.modifications.iter_mut() {
            let ContinuousModification::CopyValues { values, display } = modification else {
                continue;
            };
            if values.solve_condition.is_some() {
                continue;
            }
            let Some(reference) = &display.printed_ref else {
                continue;
            };
            let Some(face) = db.get_face_by_printed_ref(reference) else {
                continue;
            };
            let origins = &values.trigger_printed_origins;
            // CR 720.3a: every Case has the same solve trigger, so its condition
            // identifies it. An older save can hold an earlier form of that trigger.
            let has_solve_trigger =
                values
                    .trigger_definitions
                    .iter()
                    .enumerate()
                    .any(|(index, saved)| {
                        matches!(saved.condition, Some(TriggerCondition::SolveConditionMet))
                            && origins
                                .get(index)
                                .and_then(Option::as_ref)
                                .is_none_or(|origin| origin.printed_ref == *reference)
                    });
            if has_solve_trigger {
                values.solve_condition = face
                    .solve_condition
                    .as_ref()
                    .map(|condition| Arc::new(condition.clone()));
            }
        }
    }
}

/// A staged payment's recovery checkpoint is a second executable board: its
/// prompt is answered on it and settlement installs it as the game. It takes
/// the same printed-face restore as the board that carries it, so settling the
/// payment cannot put back the characteristics the host just refreshed. Its
/// zones, payment state and prompt are kept as accepted; the registries it
/// reads are the live state's (`payment_transaction::hydrated_checkpoint`).
fn rehydrate_recovery_checkpoint_faces(state: &mut GameState, db: &CardDatabase) {
    let Some(checkpoint) = state
        .payment_transaction
        .as_deref_mut()
        .and_then(|transaction| transaction.recovered.as_deref_mut())
    else {
        return;
    };
    restore_legacy_copy_solve_conditions(&mut checkpoint.state, db);
    recover_spellbook_lists(&mut checkpoint.state, db);
    rehydrate_printed_faces(
        &mut checkpoint.state,
        db,
        CardDbRehydrationFinalization::Defer,
    );
}

/// Populate Conjure registry and card-name validation lists on first rehydrate.
fn rehydrate_card_db_metadata(state: &mut GameState, db: &CardDatabase) {
    if state.meld_pair_registry.is_empty() {
        state.meld_pair_registry = Arc::new(build_meld_pair_registry(db));
    }
    // Populate the outside-the-game card-face registry (read by the Conjure
    // handler and by `game/meld.rs`). Scoped to the faces this game's format can
    // actually reach.
    if state.card_face_registry.is_empty() {
        let (registry, collected_names) = build_conjure_registry(state, db);

        // Safety net: a walker that misses a nested effect/ability carrier would
        // silently ship a broken conjure. Fire only for names the database
        // *could* resolve — names it cannot resolve (typos, Alchemy-only,
        // export-filtered) are legitimately absent today.
        #[cfg(debug_assertions)]
        for name in &collected_names {
            debug_assert!(
                db.get_face_by_name(name).is_none() || registry.contains_key(&name.to_lowercase()),
                "conjure walker missed resolvable card '{name}' — a nested \
                 effect/ability carrier is not traversed by walk_effect"
            );
        }
        #[cfg(not(debug_assertions))]
        let _ = collected_names;

        state.card_face_registry = std::sync::Arc::new(registry);
    }

    // MTR 7.2 + CR 305.6: Limited games with sideboards include an arbitrary
    // supply of the five basic lands outside the game. Seed any missing basic
    // land faces into `card_face_registry` so `limited_basic_land_face` can
    // serve database-backed printed faces even when `state.card_db` is absent.
    if crate::game::effects::search_outside_game::has_limited_basic_land_supply(state) {
        let missing_basics: Vec<(String, CardFace)> = crate::types::ability::BasicLandType::all()
            .iter()
            .filter_map(|land_type| {
                let name = land_type.as_subtype_str();
                let key = name.to_lowercase();
                if state.card_face_registry.contains_key(&key) {
                    return None;
                }
                db.get_face_by_name(name).cloned().map(|face| (key, face))
            })
            .collect();
        if !missing_basics.is_empty() {
            Arc::make_mut(&mut state.card_face_registry).extend(missing_basics);
        }
    }

    // Restore the `#[serde(skip)]` "name a card" validation list. Without this,
    // a NamedChoice { choice_type: CardName, options: [] } (e.g. Petrified Hamlet's
    // "choose a land card name") leaves the AI with zero legal candidates after a
    // game is restored from a persisted snapshot, deadlocking the session.
    if state.all_card_names.is_empty() {
        state.all_card_names = db.card_names();
    }

    // CR 400.11 + CR 400.11b: stock the sealed-booster shelf for a game that can
    // open a pack. Gated on the card scan AND emptiness for the same two reasons
    // the Momir pool is: the scan walks the whole game's ability trees and the
    // stocking walks the whole printed corpus, and `rehydrate_card_db_metadata`
    // also runs on the mid-game debug-spawn path. `booster_shelf` is
    // `#[serde(skip)]`, so this is also the rebuild after any deserialize; it is
    // seeded from the persisted `rng_seed` rather than drawn from `state.rng`,
    // so rebuilding never advances the game stream a restore-count-dependent
    // number of steps. A restore of a later Bo3 game rebuilds set products from
    // that game's own seed rather than the shelf carried from game one; see
    // `match_flow::restart_between_games_with_starting_player`.
    if state.booster_shelf.is_empty() && crate::game::boosters::game_opens_booster_packs(state, db)
    {
        state.booster_shelf = Arc::new(match &state.booster_pack_pool {
            Some(names) => crate::game::boosters::build_pool_shelf(db, names),
            None => crate::game::boosters::build_shelf(db, state.rng_seed),
        });
    }

    // CR 709.3 + CR 712.6a + CR 400.11b: Populate companion back-face metadata
    // for multi-face cards in outside-the-game pools AFTER stocking
    // `booster_shelf` so split/DFC cards in sideboards, companions, active
    // prompts, and booster shelves are all captured on first rehydration.
    populate_outside_game_back_faces(state, db);
}

fn populate_outside_game_back_faces(state: &mut GameState, db: &CardDatabase) {
    use crate::types::game_state::{BoosterShelf, OutsideGameChoiceSource, WaitingFor};
    use std::collections::BTreeMap;

    let mut discovered: BTreeMap<PrintedCardRef, OutsideGamePrintedFaces> = BTreeMap::new();
    let mut record = |face: &CardFace| {
        let face_ref = printed_ref_from_face(face);
        if let Some(ref r) = face_ref {
            if state.outside_game_back_faces.contains_key(r) || discovered.contains_key(r) {
                return;
            }
        }
        let (front, Some(back)) = canonical_printed_faces(db, face) else {
            return;
        };
        let front_ref = printed_ref_from_face(front);
        let needs_face = face_ref.as_ref().is_some_and(|r| {
            !state.outside_game_back_faces.contains_key(r) && !discovered.contains_key(r)
        });
        let needs_front = front_ref.as_ref().is_some_and(|r| {
            !state.outside_game_back_faces.contains_key(r) && !discovered.contains_key(r)
        });
        if !needs_face && !needs_front {
            return;
        }
        let entry = OutsideGamePrintedFaces {
            front: front.clone(),
            back,
        };
        if needs_face {
            if let Some(r) = face_ref {
                if front_ref.as_ref() != Some(&r) || !needs_front {
                    discovered.insert(r, entry.clone());
                }
            }
        }
        if needs_front {
            if let Some(r) = front_ref {
                discovered.insert(r, entry);
            }
        }
    };

    for pool in &state.deck_pools {
        for entry in pool
            .registered_main
            .iter()
            .chain(pool.current_main.iter())
            .chain(pool.registered_sideboard.iter())
            .chain(pool.current_sideboard.iter())
            .chain(pool.registered_companion.iter())
            .chain(pool.current_companion.iter())
        {
            record(&entry.card);
        }
    }
    for player in &state.players {
        if let Some(companion) = &player.companion {
            record(&companion.card.card);
        }
    }
    if let WaitingFor::OutsideGameChoice { choices, .. } = &state.waiting_for {
        for choice in choices {
            match &choice.source {
                OutsideGameChoiceSource::Sideboard { card, .. } => record(card),
                OutsideGameChoiceSource::Companion { card }
                | OutsideGameChoiceSource::BoosterPack { card, .. }
                | OutsideGameChoiceSource::LimitedBasicLand { card, .. } => record(card),
                OutsideGameChoiceSource::FaceUpExile { .. } => {}
            }
        }
    }
    match state.booster_shelf.as_ref() {
        BoosterShelf::Cube(cards) => {
            for card in cards {
                record(card);
            }
        }
        BoosterShelf::Products(products) => {
            for product in products {
                for card in product
                    .commons
                    .iter()
                    .chain(&product.uncommons)
                    .chain(&product.rares)
                    .chain(&product.mythics)
                {
                    record(card);
                }
            }
        }
    }

    if !discovered.is_empty() {
        Arc::make_mut(&mut state.outside_game_back_faces).extend(discovered);
    }
}

/// CR 701.42b + CR 713.1: derive the physical meld-pair authority from card
/// database layout metadata and the parsed meld instruction. A forged effect
/// whose three named faces are not all database-backed meld faces is excluded.
fn build_meld_pair_registry(db: &CardDatabase) -> HashMap<String, MeldPairRecord> {
    // CR 701.42a + CR 713.1a: a meld instruction is printed on one card of a
    // meld pair, so only meld cards' faces can carry one.
    meld_pairs_from_faces(db, db.faces_with_layout(LayoutKind::Meld))
}

fn meld_pairs_from_faces<'a>(
    db: &CardDatabase,
    faces: impl Iterator<Item = &'a CardFace>,
) -> HashMap<String, MeldPairRecord> {
    let mut registry = HashMap::new();
    for face in faces {
        let mut effects = Vec::new();
        collect_meld_effects_from_face(face, &mut effects);
        for (source, partner, result) in effects {
            if !meld_front_maps_to_result(db, source, result)
                || !meld_front_maps_to_result(db, partner, result)
            {
                continue;
            }
            let key = meld_pair_key(source, partner);
            registry.insert(
                key,
                MeldPairRecord {
                    source: source.clone(),
                    partner: partner.clone(),
                    result: result.clone(),
                },
            );
        }
    }
    registry
}

fn meld_pair_key(source: &str, partner: &str) -> String {
    format!("{}\0{}", source.to_lowercase(), partner.to_lowercase())
}

fn meld_front_maps_to_result(db: &CardDatabase, front: &str, result: &str) -> bool {
    let mtgjson_layout_matches = db.get_by_name(front).is_some_and(|rules| {
        matches!(
            &rules.layout,
            CardLayout::Meld(printed_front, combined_back)
                if printed_front.name.eq_ignore_ascii_case(front)
                    && combined_back.name.eq_ignore_ascii_case(result)
        )
    });
    if mtgjson_layout_matches {
        return true;
    }

    // The production card-data export intentionally stores faces rather than
    // reconstructed `CardRules`. Recover the same exact front -> combined-back
    // relation from the shared oracle id and layout discriminant; checking only
    // `LayoutKind::Meld` would admit a forged result from a different meld pair.
    let Some(front_face) = db.get_face_by_name(front) else {
        return false;
    };
    let Some(printed_ref) = printed_ref_from_face(front_face) else {
        return false;
    };
    matches!(
        db.get_layout_kind(&printed_ref.oracle_id),
        Some(LayoutKind::Meld)
    ) && db
        .get_other_face_by_printed_ref(&printed_ref)
        .is_some_and(|combined_back| combined_back.name.eq_ignore_ascii_case(result))
}

fn collect_meld_effects_from_face<'a>(
    face: &'a CardFace,
    out: &mut Vec<(&'a String, &'a String, &'a String)>,
) {
    for ability in &face.abilities {
        collect_meld_effects_from_ability(ability, out);
    }
    for trigger in &face.triggers {
        if let Some(execute) = trigger.execute.as_deref() {
            collect_meld_effects_from_ability(execute, out);
        }
    }
}

fn collect_meld_effects_from_ability<'a>(
    ability: &'a AbilityDefinition,
    out: &mut Vec<(&'a String, &'a String, &'a String)>,
) {
    if let Effect::Meld {
        source,
        partner,
        result,
        ..
    } = ability.effect.as_ref()
    {
        out.push((source, partner, result));
    }
    if let Some(sub) = ability.sub_ability.as_deref() {
        collect_meld_effects_from_ability(sub, out);
    }
    if let Some(otherwise) = ability.else_ability.as_deref() {
        collect_meld_effects_from_ability(otherwise, out);
    }
    for mode in &ability.mode_abilities {
        collect_meld_effects_from_ability(mode, out);
    }
}

fn restore_missing_back_face_layout(
    back_face: &mut BackFaceData,
    db: &CardDatabase,
    card_face: &CardFace,
) {
    if back_face.layout_kind.is_some() {
        return;
    }
    back_face.layout_kind = db
        .get_by_name(&card_face.name)
        .and_then(|rules| match &rules.layout {
            CardLayout::Split(..) => Some(LayoutKind::Split),
            CardLayout::Adventure(..) => Some(LayoutKind::Adventure),
            CardLayout::Transform(..) => Some(LayoutKind::Transform),
            CardLayout::Modal(..) => Some(LayoutKind::Modal),
            CardLayout::Meld(..) => Some(LayoutKind::Meld),
            CardLayout::Omen(..) => Some(LayoutKind::Omen),
            // CR 710.1b: restore the flip tag to keep the stored alternative
            // half out of the double-faced paths.
            CardLayout::Flip(..) => Some(LayoutKind::Flip),
            // CR 723.2b + CR 723.2c: the prepare spell is a copiable alternative
            // of one card. Its tag keeps it out of the double-faced paths.
            CardLayout::Prepare(..) => Some(LayoutKind::Prepare),
            _ => None,
        })
        .or_else(|| {
            // Export-loaded databases have no CardRules.
            card_face
                .scryfall_oracle_id
                .as_deref()
                .and_then(|id| db.get_layout_kind(id))
        });
}

fn populate_specialize_faces(obj: &mut GameObject, db: &CardDatabase, card_face: &CardFace) {
    if obj.specialize_faces.is_none() {
        if let Some(CardLayout::Specialize(_, variants)) =
            db.get_by_name(&card_face.name).map(|rules| &rules.layout)
        {
            obj.specialize_faces =
                Some(super::specialize::specialize_faces_from_variants(variants));
        }
    }
}

/// The objects a live copy effect names.
fn objects_under_a_copy_effect(state: &GameState) -> HashSet<ObjectId> {
    state
        .transient_continuous_effects
        .iter()
        .filter(|effect| {
            effect.modifications.iter().any(|modification| {
                matches!(modification, ContinuousModification::CopyValues { .. })
            }) && transient_effect_is_live(state, effect)
        })
        .filter_map(|effect| filter_names_single_object(&effect.affected, effect.source_id))
        .collect()
}

/// CR 707.2: a copy keeps the copied card's rules text, so a trigger that the version writing
/// the save could not read is taken again from the card that prints it, if this version can
/// read it. `None` when nothing changes.
fn reread_copied_triggers(
    triggers: &[TriggerDefinition],
    origins: &[Option<TriggerPrintedOrigin>],
    db: &CardDatabase,
) -> Option<Arc<Vec<TriggerDefinition>>> {
    let unread = crate::game::coverage::trigger_has_unimplemented_parts;
    if !triggers.iter().any(unread) {
        return None;
    }
    let mut reread = triggers.to_vec();
    let mut changed = false;
    for (trigger, origin) in reread.iter_mut().zip(origins) {
        if !unread(trigger) {
            continue;
        }
        let printed = origin.as_ref().and_then(|origin| {
            db.get_face_by_printed_ref(&origin.printed_ref)?
                .triggers
                .get(origin.printed_occurrence)
        });
        let readable = printed
            .filter(|printed| printed.description == trigger.description && !unread(printed));
        if let Some(printed) = readable {
            // CR 709.5: which half of a Room a trigger is in is copied too, and no card's
            // printed trigger says it.
            *trigger = TriggerDefinition {
                room_door: trigger.room_door,
                ..printed.clone()
            };
            changed = true;
        }
    }
    changed.then(|| Arc::new(reread))
}

fn reread_base_triggers(
    object: &GameObject,
    db: &CardDatabase,
) -> Option<Arc<Vec<TriggerDefinition>>> {
    reread_copied_triggers(
        &object.base_trigger_definitions,
        &base_trigger_printed_origins(object),
        db,
    )
}

/// CR 708.2a: the same for a stored face, such as the real one of a face-down permanent.
/// Returns whether it changed.
fn reread_stored_face_triggers(face: &mut BackFaceData, db: &CardDatabase) -> bool {
    let printed_origins: Vec<_> = if face.trigger_printed_origins.is_empty() {
        (0..face.trigger_definitions.len())
            .map(|printed_occurrence| {
                Some(crate::types::ability::TriggerPrintedOrigin {
                    printed_ref: face.printed_ref.clone()?,
                    printed_occurrence,
                })
            })
            .collect()
    } else {
        face.trigger_printed_origins.clone()
    };
    let reread = reread_copied_triggers(&face.trigger_definitions.0, &printed_origins, db);
    let changed = reread.is_some();
    if let Some(triggers) = reread {
        face.trigger_definitions = triggers.into();
    }
    changed
}

/// CR 614.12: a token whose entry waits on a choice is not on the battlefield yet, so its
/// copied triggers are read again here, with the values that later tokens will copy and the
/// spells that a copy is still to be made of.
fn reread_triggers_of_future_tokens(state: &mut GameState, db: &CardDatabase) -> bool {
    let mut changed = false;
    for entry in state.liminal_entries.values_mut() {
        if let LiminalEntrant::Token(token) = &mut entry.object {
            if let Some(triggers) = reread_base_triggers(token.projected(), db) {
                token.set_base_trigger_definitions(triggers);
                changed = true;
            }
        }
    }
    for spell in state.spells_held_for_copying_mut() {
        if let Some(triggers) = reread_base_triggers(spell, db) {
            spell.set_base_trigger_definitions(triggers);
            changed = true;
        }
    }
    changed
        | state.reread_copied_triggers(|values| {
            reread_copied_triggers(
                &values.trigger_definitions,
                &values.trigger_printed_origins,
                db,
            )
        })
}

/// CR 613.2a: the same for a permanent that became a copy, whose copied text is in the effect.
fn reread_triggers_of_copy_effects(state: &mut GameState, db: &CardDatabase) -> bool {
    let mut changed = false;
    for effect in state.transient_continuous_effects.iter_mut() {
        for modification in effect.modifications.iter_mut() {
            let ContinuousModification::CopyValues { values, .. } = modification else {
                continue;
            };
            if let Some(triggers) = reread_copied_triggers(
                &values.trigger_definitions,
                &values.trigger_printed_origins,
                db,
            ) {
                values.trigger_definitions = triggers;
                changed = true;
            }
        }
    }
    changed
}

/// Refresh printed faces, or only native metadata for a saved Layer-1 copy.
/// Does not finalize public state or flush layers.
fn reapply_printed_faces_from_card_db(state: &mut GameState, db: &CardDatabase) -> (bool, bool) {
    let object_ids: Vec<_> = state.objects.keys().copied().collect();
    let mut refreshed_ids = Vec::new();
    let mut changed_any = false;
    let mut changed_battlefield = false;
    let copied_ids = objects_under_a_copy_effect(state);

    for object_id in object_ids {
        let stored_face = state
            .objects
            .get_mut(&object_id)
            .and_then(|object| object.back_face.as_mut());
        if let Some(face) = stored_face {
            changed_any |= reread_stored_face_triggers(face, db);
        }
        let Some(object) = state.objects.get(&object_id) else {
            continue;
        };
        let zone = object.zone;
        // Equal printed refs use the normal refresh; there is no different face to protect.
        // CR 613.2a: otherwise live effects restore copy and merge overlays.
        // CR 702.26f: an expired copy can stay frozen in the live fields until phase-in.
        // Old saves and new conjured duplicates have no own reference. Then another shown name
        // is the sign of an expired copy. A copy of a card with the same name is not recognized.
        if (object.base_printed_ref.is_none() || object.printed_ref != object.base_printed_ref)
            && (copied_ids.contains(&object_id)
                || (object.is_phased_out_permanent()
                    && (object.base_printed_ref.is_some()
                        || (!object.face_down
                            && object
                                .printed_ref
                                .as_ref()
                                .is_some_and(|shown| shown.face_name != object.base_name)))))
        {
            changed_battlefield |= zone == Zone::Battlefield;
            // CR 613.2a: its own triggers come back when the copy effect ends.
            if let Some(triggers) = reread_base_triggers(object, db) {
                if let Some(object) = state.objects.get_mut(&object_id) {
                    object.base_trigger_definitions = triggers;
                    changed_any = true;
                }
            }
            let Some(object) = state.objects.get(&object_id) else {
                continue;
            };
            // CR 111.3: token art does not identify the token's stored faces.
            if !object.component_is_represented_by_a_card() {
                continue;
            }
            let Some(card_face) = object
                .base_printed_ref
                .as_ref()
                .and_then(|identity| db.get_face_by_printed_ref(identity))
            else {
                continue;
            };
            let obj = state
                .objects
                .get_mut(&object_id)
                .expect("id from live keys");
            if let Some(back_face) = obj.back_face.as_mut() {
                restore_missing_back_face_layout(back_face, db, card_face);
            } else if !obj.is_face_down_component() {
                // CR 701.27a + CR 708.2a: recover the other face, not a face-down stash.
                obj.back_face = back_face_for_card_face_with_printed_ref(
                    db,
                    card_face,
                    obj.base_printed_ref.as_ref(),
                );
            }
            populate_specialize_faces(obj, db, card_face);
            changed_any = true;
            continue;
        }

        let Some(printed_ref) = object.printed_ref.as_ref() else {
            continue;
        };

        let Some(card_face) = db.get_face_by_printed_ref(printed_ref).cloned() else {
            continue;
        };

        // CR 112.1 + CR 611.2c: the paid rules modification belongs to this
        // actual spell, including its parked resolving carrier and an
        // announced cast still in its origin zone, until Stack exit.
        let cast_prohibition = if zone == Zone::Stack
            || crate::game::casting::is_spell_being_cast(state, object_id)
        {
            state
                .stack
                .iter()
                .chain(state.resolving_stack_entry.iter())
                .any(|entry| {
                    entry.id == object_id
                        && entry.source_id == object_id
                        && matches!(entry.kind, StackEntryKind::Spell { card_id, .. } if card_id == object.card_id)
                })
                .then(|| crate::game::zones::cast_counterprohibition(object))
                .flatten()
        } else {
            None
        };
        // CR 719.3b + CR 719.4 + CR 601.2a: a saved prototype form is live only
        // for the spell (including one still being cast, which is on the stack)
        // and the permanent it becomes; in every other zone the card has only
        // its normal characteristics.
        let in_prototype_lifetime = matches!(zone, Zone::Stack | Zone::Battlefield)
            || crate::game::casting::is_spell_being_cast(state, object_id);
        // A Room on the battlefield gets both halves from the card data. Without the other half's
        // face that isn't possible: the face stored in the save can hold text of both halves.
        let other_room_half = restorable_room_half(state, db, object, &card_face);
        if let Some(obj) = state.objects.get_mut(&object_id) {
            let is_face_down_battlefield = obj.face_down && obj.zone == Zone::Battlefield;
            // Digital-only Alchemy (no CR entry): the printed card does not have a card's
            // perpetual edits, so its saved characteristics stay, as a token's do.
            let serialized_in_full = obj.is_token || !obj.perpetual_mods.is_empty();
            // Saved characteristics that stay still hold these; adding them back would
            // double them.
            let runtime_replacements = if serialized_in_full {
                Vec::new()
            } else {
                runtime_base_replacements(obj)
            };

            if is_face_down_battlefield {
                if obj.back_face.is_none() {
                    obj.back_face = Some(snapshot_object_face(obj));
                }
            } else if obj.is_token {
                // CR 111.1 + CR 707.2: A token's characteristics are synthesized
                // at creation (e.g. a copy token created with "isn't legendary",
                // or a non-legendary token copy of a legendary creature) and are
                // persisted in full as part of its serialized state — they are
                // NOT derived from any printed card. A token-copy of a real card
                // carries that card's `printed_ref` purely as a display/art hint
                // (see `token_copy::resolve`), so re-applying the printed face's
                // copiable values here would clobber the token's synthesized
                // characteristics — wrongly re-adding the Legendary supertype to
                // a non-legendary token copy of a legendary card and triggering
                // the legend rule (CR 704.5j) on load. Restore only the display
                // pointer the DB lookup confirmed; leave game characteristics
                // untouched, except a copied trigger the save could not read.
                if let Some(triggers) = reread_base_triggers(obj, db) {
                    obj.set_base_trigger_definitions(triggers);
                }
                obj.printed_ref = printed_ref_from_face(&card_face);
                obj.base_printed_ref = obj.printed_ref.clone();
            } else {
                match other_room_half {
                    _ if serialized_in_full => {
                        obj.printed_ref = printed_ref_from_face(&card_face);
                        obj.base_printed_ref = obj.printed_ref.clone();
                    }
                    Some(other_half) => reapply_room_faces(obj, other_half, &card_face),
                    None => apply_card_face_to_object(obj, &card_face),
                }
                if in_prototype_lifetime {
                    refreshed_ids.push(object_id);
                } else if obj.prototype_form.is_some() {
                    // CR 719.4 + CR 400.7: a form still carried off the stack
                    // and battlefield (a state saved while replay left it in
                    // place) is expired; drop it so a later normal cast cannot
                    // revive it.
                    crate::game::casting::clear_prototype_form(obj);
                }
                // CR 611.2b + CR 702.84a: a load or an undo must not end these two
                // effects. The refresh above wrote the printed replacements only.
                restore_runtime_base_replacements(obj, runtime_replacements);
                // CR 702.103b: Rehydration re-stamps printed characteristics from
                // card-data.json, which clobbers the synthesized Aura subtype while
                // `bestow_form` remains set (issue #3253). Re-apply the bestow
                // type-changing effect so WASM/client views see a legal Aura.
                if obj.bestow_form.is_some() {
                    crate::game::casting::apply_bestow_aura_form(obj);
                }
            }

            if let Some(back_face) = obj.back_face.as_mut() {
                if let Some(back_ref) = back_face.printed_ref.clone() {
                    if let Some(back_card_face) = db.get_face_by_printed_ref(&back_ref) {
                        if serialized_in_full {
                            // CR 111.1 + CR 707.2: token back-face
                            // characteristics are serialized copiable values,
                            // not values to re-derive from the printed card. An
                            // edited card's other face can hold its edits.
                            back_face.printed_ref = printed_ref_from_face(back_card_face);
                        } else {
                            apply_card_face_to_back_face(back_face, back_card_face);
                        }
                    } else if is_face_down_battlefield && !serialized_in_full {
                        apply_card_face_to_back_face(back_face, &card_face);
                    }
                } else if is_face_down_battlefield && !serialized_in_full {
                    apply_card_face_to_back_face(back_face, &card_face);
                }
                // CR 712.9: Restore layout_kind if it was cleared (e.g. after MDFC
                // front-face choice). Ensures bounced MDFCs can prompt face choice again.
                // CR 111.1 + CR 707.2 + CR 111.10i: a token's stored face is serialized
                // copiable values, and its layout is part of its double-faced identity —
                // an Incubator's Phyrexian face, or a copy of one, has none. The display
                // reference names whatever the token copies (Encouraging Aviator under
                // Mirrorweave), so inferring from it would make a double-faced token
                // single-faced.
                if !obj.is_token {
                    restore_missing_back_face_layout(back_face, db, &card_face);
                }
            }

            // CR 710.1c: a flip card's color and mana cost don't change if the
            // permanent is flipped. A flipped permanent's `printed_ref` names
            // the ALTERNATIVE half, which carries no printed mana cost, so the
            // `apply_card_face_to_object` reapply above would blank it on every
            // reload. Restore both from the (just-refreshed) normal half stashed
            // in `back_face` — the same values `flip::flip_permanent`
            // deliberately left untouched when it flipped the permanent.
            crate::game::flip::restore_normal_cost_and_color_if_flipped(obj);

            if is_face_down_battlefield {
                // CR 708.2a: This reload path only runs while `printed_ref` is
                // still set (see the `obj.printed_ref.clone()` guard above);
                // effect-driven face-down entries (Cyber-Controller) clear
                // `printed_ref` and carry their `FaceDownProfile` characteristics
                // directly, so they never reach here. The vanilla 2/2 default
                // reproduces the morph/manifest reload behavior.
                apply_face_down_creature_characteristics(
                    obj,
                    &crate::types::ability::FaceDownProfile::vanilla_2_2(),
                );
                changed_any = true;
                changed_battlefield = true;
                continue;
            }

            populate_specialize_faces(obj, db, &card_face);

            populate_back_face_if_dfc(obj, db, &card_face);
            if let Some(prohibition) = cast_prohibition {
                if !obj
                    .static_definitions
                    .iter_all()
                    .any(|definition| *definition == prohibition)
                {
                    obj.static_definitions.push(prohibition);
                }
            }
        }

        changed_any = true;
        if zone == crate::types::zones::Zone::Battlefield {
            changed_battlefield = true;
        }
    }

    // CR 719.3b: Printed base refresh must retain the saved alternative
    // characteristics of a prototyped spell or the permanent it becomes; the
    // batch holds only objects inside that lifetime (CR 719.4).
    super::layers::apply_prototype_characteristics(state, refreshed_ids);
    changed_any |= reread_triggers_of_future_tokens(state, db);
    if reread_triggers_of_copy_effects(state, db) {
        changed_any = true;
        changed_battlefield = true;
    }
    (changed_any, changed_battlefield)
}

/// CR 709.5: the other half of a Room on the battlefield, if a load may restore both halves.
/// `None` leaves the permanent as the ordinary refresh does.
///
/// An older version that loaded a game while a permanent was a copy of a Room made it that Room
/// for good, without the orientation of the copied Room. So the printed order has to be known and
/// fit the orientation, and the save has to show that the permanent is this Room. Two things show
/// it. Only battlefield entry gives a permanent's own text its doors, and that load removed them.
/// And the game's cast history names the object as it was cast.
fn restorable_room_half(
    state: &GameState,
    db: &CardDatabase,
    object: &GameObject,
    shown: &CardFace,
) -> Option<BackFaceData> {
    use crate::game::game_object::RoomDoor;
    if object.zone != Zone::Battlefield
        || !crate::game::room::has_shared_type_line(&shown.card_type)
    {
        return None;
    }
    let door = if db.printed_face_order(&shown.name)? == 0 {
        RoomDoor::Left
    } else {
        RoomDoor::Right
    };
    let other_half = back_face_for_card_face(db, shown)?;
    let own_text_has_doors = object
        .base_trigger_definitions
        .iter()
        .map(|trigger| trigger.room_door)
        .chain(
            object
                .base_static_definitions
                .iter()
                .map(|definition| definition.room_door),
        )
        .any(|door| door.is_some());
    let was_cast_as_this_room = || {
        state
            .spells_cast_this_game_by_player
            .values()
            .flatten()
            .any(|cast| {
                cast.spell_object_id == Some(object.id)
                    && (cast.name == shown.name || cast.name == other_half.name)
            })
    };
    let restorable = door == crate::game::room::live_face_door(object)
        && (own_text_has_doors || was_cast_as_this_room());
    restorable.then_some(other_half)
}

/// The load refresh of a Room on the battlefield. It sets the printed triggers and static
/// abilities of both halves, each with its door, as battlefield entry does
/// (`GameObject::install_room_door_text`). CR 709.5: a locked half doesn't have its rules text;
/// that is decided later, from the doors. The other printed values come from the shown face, as in
/// any other refresh through `apply_card_face_to_object`.
fn reapply_room_faces(obj: &mut GameObject, other_half: BackFaceData, card_face: &CardFace) {
    let mut printed = obj.clone();
    printed.base_printed_ref = printed_ref_from_face(card_face);
    printed.base_trigger_definitions = Arc::new(card_face.triggers.clone());
    printed.base_trigger_printed_origins.clear();
    printed.base_static_definitions = Arc::new(card_face.static_abilities.clone());
    printed.back_face = Some(other_half);
    let text = crate::game::room::door_assigned_text(&printed);

    // A save can hold the shown half alone. The full list keeps that half's slots and appends
    // the other half's, so the base set is still the same one and references to it stay valid.
    if *obj.base_trigger_definitions == card_face.triggers {
        obj.base_trigger_definitions = Arc::clone(&text.triggers);
    }
    let mut room_face = card_face.clone();
    room_face.triggers = Arc::unwrap_or_clone(text.triggers);
    room_face.static_abilities = Arc::unwrap_or_clone(text.statics);
    apply_card_face_to_object(obj, &room_face);
    obj.base_trigger_printed_origins = text.trigger_printed_origins;
}

/// CR 603.6a: `apply_card_face_to_object` may replace `trigger_definitions`
/// without touching the derived index. Rebuild so upkeep triggers (e.g. Mystic
/// Remora cumulative upkeep) stay indexed before the next event consult.
fn repair_battlefield_trigger_index_after_face_reapply(
    state: &mut GameState,
    changed_battlefield: bool,
) {
    if changed_battlefield {
        crate::game::layers::mark_layers_full(state);
        crate::types::game_state::TriggerIndex::rebuild_from_battlefield(state);
    }
}

fn parse_pt(val: &Option<PtValue>) -> Option<i32> {
    val.as_ref().map(|pt| match pt {
        PtValue::Fixed(n) => *n,
        // No game state at deck-load time; dynamic P/T resolves to 0.
        PtValue::Variable(_) | PtValue::Quantity(_) => 0,
    })
}

fn shard_colors(shard: &ManaCostShard) -> Vec<ManaColor> {
    match shard {
        ManaCostShard::White | ManaCostShard::TwoWhite | ManaCostShard::PhyrexianWhite => {
            vec![ManaColor::White]
        }
        ManaCostShard::Blue | ManaCostShard::TwoBlue | ManaCostShard::PhyrexianBlue => {
            vec![ManaColor::Blue]
        }
        ManaCostShard::Black | ManaCostShard::TwoBlack | ManaCostShard::PhyrexianBlack => {
            vec![ManaColor::Black]
        }
        ManaCostShard::Red | ManaCostShard::TwoRed | ManaCostShard::PhyrexianRed => {
            vec![ManaColor::Red]
        }
        ManaCostShard::Green | ManaCostShard::TwoGreen | ManaCostShard::PhyrexianGreen => {
            vec![ManaColor::Green]
        }
        ManaCostShard::WhiteBlue | ManaCostShard::PhyrexianWhiteBlue => {
            vec![ManaColor::White, ManaColor::Blue]
        }
        ManaCostShard::WhiteBlack | ManaCostShard::PhyrexianWhiteBlack => {
            vec![ManaColor::White, ManaColor::Black]
        }
        ManaCostShard::BlueBlack | ManaCostShard::PhyrexianBlueBlack => {
            vec![ManaColor::Blue, ManaColor::Black]
        }
        ManaCostShard::BlueRed | ManaCostShard::PhyrexianBlueRed => {
            vec![ManaColor::Blue, ManaColor::Red]
        }
        ManaCostShard::BlackRed | ManaCostShard::PhyrexianBlackRed => {
            vec![ManaColor::Black, ManaColor::Red]
        }
        ManaCostShard::BlackGreen | ManaCostShard::PhyrexianBlackGreen => {
            vec![ManaColor::Black, ManaColor::Green]
        }
        ManaCostShard::RedWhite | ManaCostShard::PhyrexianRedWhite => {
            vec![ManaColor::Red, ManaColor::White]
        }
        ManaCostShard::RedGreen | ManaCostShard::PhyrexianRedGreen => {
            vec![ManaColor::Red, ManaColor::Green]
        }
        ManaCostShard::GreenWhite | ManaCostShard::PhyrexianGreenWhite => {
            vec![ManaColor::Green, ManaColor::White]
        }
        ManaCostShard::GreenBlue | ManaCostShard::PhyrexianGreenBlue => {
            vec![ManaColor::Green, ManaColor::Blue]
        }
        ManaCostShard::ColorlessWhite => vec![ManaColor::White],
        ManaCostShard::ColorlessBlue => vec![ManaColor::Blue],
        ManaCostShard::ColorlessBlack => vec![ManaColor::Black],
        ManaCostShard::ColorlessRed => vec![ManaColor::Red],
        ManaCostShard::ColorlessGreen => vec![ManaColor::Green],
        ManaCostShard::Colorless
        | ManaCostShard::Snow
        | ManaCostShard::X
        | ManaCostShard::TwoOrMoreColorSource => vec![],
    }
}

pub fn derive_colors_from_mana_cost(mana_cost: &ManaCost) -> Vec<ManaColor> {
    match mana_cost {
        ManaCost::NoCost
        | ManaCost::SelfManaCost
        | ManaCost::SelfManaValue
        | ManaCost::SelfManaCostReduced { .. } => vec![],
        ManaCost::Cost { shards, .. } => {
            let mut colors = Vec::new();
            for shard in shards {
                for color in shard_colors(shard) {
                    if !colors.contains(&color) {
                        colors.push(color);
                    }
                }
            }
            colors
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::PrototypeFormState;
    use crate::types::ability::ChooseOneOfKind;
    use crate::types::ability::{TypeFilter, TypedFilter};
    use crate::types::format::FormatConfig;

    /// CR 614.1a + CR 400.7 + CR 707.2: the resolution-installed die-exile rider is
    /// recognized by the carrier-scoped `valid_card` it carries, bare (a subject with
    /// no card-type noun) or conjoined with the subject's type (CR 109.2). A `Moved`
    /// rider whose `valid_card` has no `SelfRef` conjunct could match other objects,
    /// so it is not the carrier-bound rider.
    #[test]
    fn runtime_die_exile_rider_is_recognized_by_a_carrier_scoped_valid_card() {
        let rider = |valid_card: TargetFilter| {
            let exile = AbilityDefinition::new(
                crate::types::ability::AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    origin: Some(Zone::Battlefield),
                    destination: Zone::Exile,
                    target: TargetFilter::SelfRef,
                    owner_library: false,
                    library_shuffle: Default::default(),
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
            );
            let mut def = ReplacementDefinition::new(ReplacementEvent::Moved)
                .valid_card(valid_card)
                .destination_zone(Zone::Graveyard)
                .execute(exile);
            def.expiry = Some(RestrictionExpiry::EndOfTurn);
            def
        };
        let creature = || TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature));
        // Positive reach: both carrier-scoped shapes are the rider, so the predicate
        // is live and the negative below is not vacuous.
        assert!(is_runtime_target_die_exile_replacement(&rider(
            TargetFilter::SelfRef
        )));
        assert!(is_runtime_target_die_exile_replacement(&rider(
            TargetFilter::And {
                filters: vec![TargetFilter::SelfRef, creature()],
            }
        )));
        // A typed filter with no `SelfRef` conjunct is not carrier-scoped.
        assert!(!is_runtime_target_die_exile_replacement(&rider(
            TargetFilter::And {
                filters: vec![creature()],
            }
        )));
        assert!(!is_runtime_target_die_exile_replacement(&rider(creature())));
    }

    /// Pre-PR saves persist Horde token-layout objects with default `Card`
    /// routing and no `printed_ref`, so the face reapply skips them and a
    /// revealed graveyard Event keeps rendering as a blank placeholder. The
    /// restore boundary repairs the route to `Token`; hidden library and
    /// Boss-pile objects repair too but stay concealed per-projection, and a
    /// token-copy-like object (live `printed_ref` present) is left alone.
    ///
    /// The old-save shape is exact, not hand-waved: the state serializes,
    /// every `display_source` key is stripped (the pre-PR `skip_serializing_if`
    /// omission), and the stripped JSON deserializes before rehydration. The
    /// pinned art ref is the ORIGINAL pre-PR typo'd scryfall_id (444 for
    /// 4a44); the restore repair replaces the whole TokenImageRef from the
    /// stored preset_id via horde_token_image_ref, so the projected graveyard
    /// Event exposes the corrected fac36345-b2fb-4a44-... ref through the
    /// ordinary client exact-ref/graveyard image path with no live search.
    ///
    /// Row map (each row discriminates one guard): Row 1 (Smackdown, old-save
    /// Card routing + typo'd ref) heals route AND ref; Row 2 (Bebop's Rampage,
    /// already-Token routing + cross-wired Smackdown art bytes under its own
    /// preset_id) heals ref only, proving the decoupled predicate and that
    /// recovery keys on preset identity (A recovers A-ref, B recovers B-ref —
    /// no swap); Row 3 (synthetic None / unknown-preset / already-correct
    /// refs — no printed Horde Event exhibits these shapes; overlay survey:
    /// 28 TTMC rows paired 28/28, plus the Cyberman/Dalek bodies the classic
    /// decks resolve by name, 30/30 total; the only known historical
    /// stored-vs-expected disagreement is Smackdown's 444/4a44 typo) pins
    /// each defensive guard; Row 4 keeps the hidden-pile concealment and the
    /// copy-like control; Row 5 pins the display-only boundary (no revision
    /// bump) while the corrected ref is delivered live and projected.
    /// Recovery is single-sourced: preset identity is the authority for Horde art at
    /// restore, so future overlay corrections heal the same way.
    #[test]
    fn restore_repairs_horde_token_display_routes_but_keeps_hidden_piles_concealed() {
        use crate::game::deck_loading::horde_token_image_ref;
        use crate::game::game_object::DisplaySource;
        use crate::game::token_presets::known_token_preset_by_id;
        use crate::types::card::TokenImageRef;
        use crate::types::player::PlayerId;

        let mut state = GameState::new_two_player(42);
        // Row 1 real card: Event: Leatherhead's Smackdown, TTMC #20. Verbatim
        // Oracle text (overlay rules_text): "As a team, the heroes choose a
        // creature with the greatest power among creatures they control.
        // Destroy it. The bosses lose life equal to that creature's power."
        // (preset f13c9091-91b6-51b4-91d5-214180ff03ee, oracle
        // 4e7833c7-e9ff-4550-b2fd-36afe6087e0f; CR 111.3
        // characteristics-vs-art). The old save pins the ORIGINAL pre-PR
        // typo'd scryfall_id (444 for 4a44) below.
        let typo_smackdown_ref = || TokenImageRef {
            scryfall_id: "fac36345-b2fb-444-a499-f68bbe87e736".to_string(),
            scryfall_oracle_id: Some("4e7833c7-e9ff-4550-b2fd-36afe6087e0f".to_string()),
            face_name: None,
            preset_id: "f13c9091-91b6-51b4-91d5-214180ff03ee".to_string(),
        };
        // The corrected ref, computed through the preset identity the repair
        // itself uses — never hand-typed, so the assertions pin the recovery
        // path rather than a duplicate literal.
        let expected_smackdown_ref = horde_token_image_ref(
            known_token_preset_by_id("f13c9091-91b6-51b4-91d5-214180ff03ee")
                .expect("Smackdown preset resolves"),
        );
        assert_eq!(
            expected_smackdown_ref.scryfall_id, "fac36345-b2fb-4a44-a499-f68bbe87e736",
            "the preset carries the corrected post-PR art ref"
        );
        // Row 2 real card: Event: Bebop's Rampage, TTMC #16. Verbatim Oracle
        // text (overlay rules_text): "Bebop's Rampage deals 2 damage to each
        // creature the heroes control." (preset
        // 8fa1fc05-4093-5f4c-9fa1-2e7570f0640d, oracle
        // 49ca922a-86bb-4173-8782-091b751efcd9; CR 111.3). Its stored ref is
        // cross-wired to the Smackdown art bytes while keeping its OWN
        // preset_id: recovery keys on preset identity, never the stored art.
        let crosswired_bebop_ref = || TokenImageRef {
            scryfall_id: expected_smackdown_ref.scryfall_id.clone(),
            scryfall_oracle_id: expected_smackdown_ref.scryfall_oracle_id.clone(),
            face_name: None,
            preset_id: "8fa1fc05-4093-5f4c-9fa1-2e7570f0640d".to_string(),
        };
        let expected_bebop_ref = horde_token_image_ref(
            known_token_preset_by_id("8fa1fc05-4093-5f4c-9fa1-2e7570f0640d")
                .expect("Bebop's Rampage preset resolves"),
        );
        assert_eq!(
            expected_bebop_ref.scryfall_id, "b05811b0-1856-4cf8-9910-44da1a994116",
            "the Bebop preset carries its own art ref (no swap)"
        );
        assert_ne!(
            expected_smackdown_ref, expected_bebop_ref,
            "precondition: the two presets carry distinct refs, so the per-object assertions discriminate a swap"
        );
        // Row 3 is synthetic by necessity (see doc comment): a `None` ref, an
        // unresolvable preset id, and an already-correct ref.
        let unknown_preset_id = "00000000-0000-0000-0000-000000000000";
        assert!(
            known_token_preset_by_id(unknown_preset_id).is_none(),
            "precondition: the synthetic preset id resolves nowhere"
        );
        let unknown_preset_ref = || TokenImageRef {
            scryfall_id: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".to_string(),
            scryfall_oracle_id: None,
            face_name: None,
            preset_id: unknown_preset_id.to_string(),
        };
        // A revealed Event already in the public graveyard (old shape: token
        // flags + art ref, default Card routing, no printed identity).
        let event = create_object(
            &mut state,
            CardId(101),
            PlayerId(1),
            "Event: Leatherhead's Smackdown".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&event).expect("graveyard Event");
            obj.is_token = true;
            obj.is_horde_deck_token = true;
            obj.token_image_ref = Some(typo_smackdown_ref());
            obj.display_source = DisplaySource::Card;
        }
        // Row 2: the second Event. Same old-save shape; its already-Token
        // routing is stamped post-deserialize below (a post-routing-repair
        // save), so only the decoupled ref predicate can heal it.
        let bebop = create_object(
            &mut state,
            CardId(105),
            PlayerId(1),
            "Event: Bebop's Rampage".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&bebop).expect("graveyard Bebop");
            obj.is_token = true;
            obj.is_horde_deck_token = true;
            obj.token_image_ref = Some(crosswired_bebop_ref());
            obj.display_source = DisplaySource::Card;
        }
        // Row 3 legs: a token-layout object with no stored ref, one whose
        // preset id resolves nowhere, and one already carrying the corrected
        // ref (the stored-differs guard's no-op side).
        let none_ref_obj = create_object(
            &mut state,
            CardId(106),
            PlayerId(1),
            "Stale Route Only".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state
                .objects
                .get_mut(&none_ref_obj)
                .expect("ref-less object");
            obj.is_token = true;
            obj.is_horde_deck_token = true;
            obj.display_source = DisplaySource::Card;
        }
        let unknown_ref_obj = create_object(
            &mut state,
            CardId(107),
            PlayerId(1),
            "Unknown Preset".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state
                .objects
                .get_mut(&unknown_ref_obj)
                .expect("unknown-preset object");
            obj.is_token = true;
            obj.is_horde_deck_token = true;
            obj.token_image_ref = Some(unknown_preset_ref());
            obj.display_source = DisplaySource::Card;
        }
        let already_correct_obj = create_object(
            &mut state,
            CardId(108),
            PlayerId(1),
            "Already Correct".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state
                .objects
                .get_mut(&already_correct_obj)
                .expect("already-correct object");
            obj.is_token = true;
            obj.is_horde_deck_token = true;
            obj.token_image_ref = Some(expected_smackdown_ref.clone());
            obj.display_source = DisplaySource::Card;
        }
        // A hidden Horde library card and a face-down Boss-pile card.
        let hidden_library = create_object(
            &mut state,
            CardId(102),
            PlayerId(1),
            "Event: Bebop's Rampage".to_string(),
            Zone::Library,
        );
        {
            let obj = state
                .objects
                .get_mut(&hidden_library)
                .expect("library card");
            obj.is_token = true;
            obj.is_horde_deck_token = true;
            obj.token_image_ref = Some(typo_smackdown_ref());
            obj.display_source = DisplaySource::Card;
        }
        let pile_boss = create_object(
            &mut state,
            CardId(103),
            PlayerId(1),
            "Shredder, Foot Clan Overlord".to_string(),
            Zone::Command,
        );
        state.command_zone.retain(|id| *id != pile_boss);
        {
            let obj = state.objects.get_mut(&pile_boss).expect("pile Boss");
            obj.is_token = true;
            obj.is_horde_deck_token = true;
            obj.token_image_ref = Some(typo_smackdown_ref());
            obj.display_source = DisplaySource::Card;
            obj.face_down = true;
        }
        state.boss_deck.push_back(pile_boss);
        // Control: a token-copy-like object whose live printed identity the
        // repair must not touch.
        let copy_like = create_object(
            &mut state,
            CardId(104),
            PlayerId(1),
            "Token Copy".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&copy_like).expect("control");
            obj.is_token = true;
            obj.is_horde_deck_token = true;
            obj.printed_ref = Some(crate::types::card::PrintedCardRef {
                oracle_id: "control-oracle".to_string(),
                face_name: "Token Copy".to_string(),
            });
            obj.display_source = DisplaySource::Card;
        }

        let json = serde_json::to_string(&state).expect("serialize pre-PR save");
        let mut value: serde_json::Value = serde_json::from_str(&json).expect("parse save");
        let objects = value
            .get_mut("objects")
            .and_then(|o| o.as_object_mut())
            .expect("saved objects map");
        for obj in objects.values_mut() {
            obj.as_object_mut()
                .expect("saved object")
                .remove("display_source");
        }
        let stripped = serde_json::to_string(&value).expect("re-serialize stripped save");
        assert!(
            !stripped.contains("display_source"),
            "precondition: the old save omits every display route"
        );
        let mut restored: GameState =
            serde_json::from_str(&stripped).expect("a compatible old save loads");
        assert_eq!(
            restored
                .objects
                .get(&event)
                .expect("restored Event")
                .display_source,
            DisplaySource::Card,
            "precondition: the omission deserializes to Card routing"
        );
        // Post-routing-repair save shape for Row 2: a previous restore
        // already stamped `Token` routing, but the ref stayed stale. Only the
        // decoupled ref predicate heals this object; a coupled predicate
        // (ref-heal gated on the routing repair firing) would leave it stale.
        restored
            .objects
            .get_mut(&bebop)
            .expect("restored Bebop")
            .display_source = DisplaySource::Token;

        // Row 5 display-only boundary: capture the publication gate before
        // rehydration; the repair must not move it.
        // Settle via the production path before capture: the deserialized
        // construction shape carries a transient layer-dirty flag, and the
        // rehydrate gate fires on it regardless of the repair. Flushing first
        // models a save at rest, so the gate below depends only on what the
        // rehydrate pass itself changes.
        crate::game::layers::flush_layers(&mut restored);
        let revision_before = restored.state_revision;
        let layers_dirty_before = restored.layers_dirty.is_dirty();
        // (flush marks public state dirty but never bumps the revision).

        // Immediate finalization here vs Defer on the engine-wasm/server-core
        // restore path is immaterial: acceptance reads live objects and the
        // viewer projection, not the revision gate.
        rehydrate_game_from_card_db(&mut restored, &CardDatabase::default());
        // Gate inputs settled above: changed_any stays false and layers stay clean,
        // so no bump or finalize follows from this display-only pass.

        // Row 1: the revealed Event heals route AND ref.
        let event_obj = restored.objects.get(&event).expect("rehydrated Event");
        assert_eq!(
            event_obj.display_source,
            DisplaySource::Token,
            "the revealed Event routes as a token after restore"
        );
        assert_eq!(
            event_obj.token_image_ref,
            Some(expected_smackdown_ref.clone()),
            "the stale ref heals to the corrected preset ref"
        );
        // Row 2: already-Token routing is retained and the cross-wired ref
        // heals to the object's OWN preset ref (Bebop recovers Bebop's art,
        // not the stored Smackdown bytes — no swap).
        let bebop_obj = restored.objects.get(&bebop).expect("rehydrated Bebop");
        assert_eq!(
            bebop_obj.display_source,
            DisplaySource::Token,
            "already-Token routing is retained"
        );
        assert_eq!(
            bebop_obj.token_image_ref,
            Some(expected_bebop_ref.clone()),
            "recovery keys on preset identity, not the stored art bytes"
        );
        // Row 3: routing still heals on every leg, while the ref guards hold.
        let none_obj = restored
            .objects
            .get(&none_ref_obj)
            .expect("rehydrated ref-less object");
        assert_eq!(
            none_obj.display_source,
            DisplaySource::Token,
            "routing heals without a stored ref"
        );
        assert!(
            none_obj.token_image_ref.is_none(),
            "a missing ref stays missing"
        );
        let unknown_obj = restored
            .objects
            .get(&unknown_ref_obj)
            .expect("rehydrated unknown-preset object");
        assert_eq!(
            unknown_obj.display_source,
            DisplaySource::Token,
            "routing heals with an unresolvable preset id"
        );
        assert_eq!(
            unknown_obj.token_image_ref,
            Some(unknown_preset_ref()),
            "an unresolvable preset id stays verbatim"
        );
        let already_obj = restored
            .objects
            .get(&already_correct_obj)
            .expect("rehydrated already-correct object");
        assert_eq!(
            already_obj.token_image_ref,
            Some(expected_smackdown_ref.clone()),
            "an already-correct ref is untouched"
        );
        // Row 4: the copy-like control keeps Card routing.
        assert_eq!(
            restored
                .objects
                .get(&copy_like)
                .expect("control")
                .display_source,
            DisplaySource::Card,
            "a live printed identity keeps Card routing"
        );

        // Hidden piles stay concealed in the delivered viewer snapshot while
        // the revealed Events keep their exposed token art.
        let filtered = crate::game::visibility::filter_state_for_viewer(&restored, PlayerId(0));
        let shown = filtered.objects.get(&event).expect("projected Event");
        assert_eq!(shown.display_source, DisplaySource::Token);
        assert_eq!(
            shown.token_image_ref,
            Some(expected_smackdown_ref.clone()),
            "the public Event exposes the corrected token art ref"
        );
        let shown_bebop = filtered.objects.get(&bebop).expect("projected Bebop");
        assert_eq!(shown_bebop.display_source, DisplaySource::Token);
        assert_eq!(
            shown_bebop.token_image_ref,
            Some(expected_bebop_ref.clone()),
            "the public Bebop exposes its own corrected token art ref"
        );
        for (id, what) in [(hidden_library, "library card"), (pile_boss, "pile Boss")] {
            let hidden = filtered.objects.get(&id).expect(what);
            assert_eq!(hidden.name, "Hidden Card", "{what} name concealed");
            assert_eq!(
                hidden.display_source,
                DisplaySource::Card,
                "{what} routing concealed"
            );
            assert!(hidden.token_image_ref.is_none(), "{what} art ref concealed");
            assert!(!hidden.is_horde_deck_token, "{what} Horde flag concealed");
        }

        // Row 5: the display-only repair contributes no revision bump and no
        // layer dirtying — a revert that adds changed_any/bump to the new step
        // fails here — while the corrected refs ARE delivered above.
        assert_eq!(
            restored.state_revision, revision_before,
            "display-only repair must not bump the state revision"
        );
        assert_eq!(
            restored.layers_dirty.is_dirty(),
            layers_dirty_before,
            "display-only repair must not dirty the layer state"
        );
    }

    /// Production-restore pin for the Smackdown ref repair (PR #10861 R7-F1):
    /// the predicate-level test above DOES assert the corrected ref (its Row 1
    /// route+ref equalities), so repair-predicate coverage is its job; what it
    /// cannot catch is a regression between the production save-to-snapshot
    /// path and the repair, because it starts from a hand-built graveyard
    /// Event and immediate rehydration. This test drives the whole production
    /// seam instead: normal Turtle Team-Up setup,
    /// a normal wave reveal, the `TrustedGameStateEnvelope` save envelope with
    /// the historical typo'd ref and omitted display routes spliced in at the
    /// serialized boundary, then the shared restore chokepoint both production
    /// owners funnel through (`PersistedGameState` ->
    /// `prepare_for_restore(DeferUntilRehydrated)` ->
    /// `finalize_after_rehydration` with deferred card-DB rehydration +
    /// `install_card_db`), and the first viewer snapshot both owners expose
    /// via `filter_state_for_viewer`.
    ///
    /// Real card: Event: Leatherhead's Smackdown, TTMC #20 (verbatim Oracle
    /// text quoted in the test above; preset
    /// f13c9091-91b6-51b4-91d5-214180ff03ee, oracle
    /// 4e7833c7-e9ff-4550-b2fd-36afe6087e0f; CR 111.3 art-vs-characteristics).
    /// The old-save shape is exact, not hand-waved: the stripped JSON carries
    /// the ORIGINAL typo'd scryfall_id (444 for 4a44) with no `face_name`, and
    /// no `display_source` key anywhere. The expectation is computed through
    /// `horde_token_image_ref` (the repair's own authority), never re-typed.
    ///
    /// Reverting ref recovery leaves the graveyard Event carrying the typo'd
    /// ref, so the corrected-ref equality on the first viewer snapshot fails.
    /// The test above exercises shared rehydration directly. This test
    /// exercises a serialized restore and its first viewer projection. Every
    /// concealment assertion pairs with a positive reach guard (revealed before
    /// serialization and corrected ref exposed after restore).
    #[test]
    fn production_restore_repairs_revealed_smackdown_ref_for_first_viewer_snapshot() {
        use crate::game::deck_loading::{
            horde_token_image_ref, load_deck_into_state, load_horde_library, DeckPayload,
        };
        use crate::game::game_object::DisplaySource;
        use crate::game::token_presets::known_token_preset_by_id;
        use crate::types::format::{ChallengeDeck, FormatConfig};
        use crate::types::game_state::{
            PersistedGameState, PersistedRestoreFinalization, TrustedGameStateEnvelope,
        };
        use crate::types::phase::Phase;

        // Two seats: one survivor plus the Horde (`FormatConfig::horde`
        // admits min 2). The full normal setup hook: emblem, Boss pile,
        // stage-1 deploy (`load_deck_into_state`), then the 27-card event
        // library (`load_horde_library`, token-layout so no card DB is
        // needed — the same calls `boss.rs::turtle_teamup_game` makes).
        let mut state = GameState::new(
            FormatConfig::horde(ChallengeDeck::TurtleTeamUpHorde.default_ruleset()),
            2,
            42,
        );
        let horde = state.format_config.archenemy_player().expect("Horde seat");
        load_deck_into_state(&mut state, &DeckPayload::default());
        load_horde_library(
            &mut state,
            &CardDatabase::default(),
            horde,
            ChallengeDeck::TurtleTeamUpHorde,
        );
        let hero = state
            .players
            .iter()
            .map(|p| p.id)
            .find(|&id| id != horde)
            .expect("a survivor seat");

        // The repair's own authority for the expectation: preset identity in,
        // corrected ref out.
        let expected_smackdown_ref = horde_token_image_ref(
            known_token_preset_by_id("f13c9091-91b6-51b4-91d5-214180ff03ee")
                .expect("Smackdown preset resolves"),
        );

        // Rig the Smackdown on top of the event deck (the established
        // `boss.rs` reveal-driver pattern) and reveal through the normal wave
        // path. The board is bare, so the team choice has an empty offer
        // (`single_pick_offer` Skips) and the Event settles synchronously —
        // no hero prompt parks.
        let library: Vec<ObjectId> = state
            .players
            .iter()
            .find(|p| p.id == horde)
            .expect("horde seat")
            .library
            .iter()
            .copied()
            .collect();
        let smackdown = library
            .into_iter()
            .find(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|o| o.name == "Event: Leatherhead's Smackdown")
            })
            .expect("the event deck must contain Leatherhead's Smackdown");
        {
            let seat = state
                .players
                .iter_mut()
                .find(|p| p.id == horde)
                .expect("horde seat");
            seat.library.retain(|id| *id != smackdown);
            seat.library.push_front(smackdown);
        }
        state.phase = Phase::PreCombatMain;
        state.active_player = horde;
        state.horde_wave_remaining = 1;
        let waiting = crate::game::horde::maybe_reveal_next(&mut state, &mut Vec::new());
        assert!(
            waiting.is_none(),
            "the bare-board Smackdown reveal settles synchronously, got {waiting:?}"
        );
        // Positive reach-guard: the revealed Event is in the Boss graveyard
        // BEFORE serializing, so the later assertions cannot pass vacuously.
        assert!(
            state
                .players
                .iter()
                .find(|p| p.id == horde)
                .expect("horde seat")
                .graveyard
                .contains(&smackdown),
            "the revealed Smackdown must sit in the Boss graveyard pre-serialize"
        );
        // The live object already carries the corrected ref through the
        // creation stamp — the save boundary below is what regresses it.
        assert_eq!(
            state
                .objects
                .get(&smackdown)
                .expect("revealed Event")
                .token_image_ref,
            Some(expected_smackdown_ref.clone()),
            "precondition: the live reveal stamps the corrected ref"
        );
        // Concealment reach-guards: there is something hidden to conceal.
        let hidden_library = *state
            .players
            .iter()
            .find(|p| p.id == horde)
            .expect("horde seat")
            .library
            .front()
            .expect("the event deck still holds cards after one reveal");
        let pile_boss = *state
            .boss_deck
            .front()
            .expect("the Boss pile survives setup");

        // Production envelope (`engine-wasm export_game_state_json` shape),
        // then the pre-PR regression spliced in AT THE SERIALIZED BOUNDARY:
        // every display route omitted, and every Smackdown ref rewritten to
        // the historical typo'd printing (444 for 4a44, no face_name) — the
        // whole-save shape, not just the revealed copy.
        let json = serde_json::to_string(&TrustedGameStateEnvelope::capture(state))
            .expect("serialize the production envelope");
        let mut value: serde_json::Value = serde_json::from_str(&json).expect("parse the envelope");
        let objects = value
            .get_mut("state")
            .and_then(|s| s.get_mut("objects"))
            .and_then(|o| o.as_object_mut())
            .expect("the envelope carries the objects map");
        for obj in objects.values_mut() {
            obj.as_object_mut()
                .expect("saved object")
                .remove("display_source");
        }
        let mut rewrote = 0;
        for obj in objects.values_mut() {
            let is_smackdown = obj
                .get("token_image_ref")
                .and_then(|r| r.get("preset_id"))
                .and_then(serde_json::Value::as_str)
                == Some("f13c9091-91b6-51b4-91d5-214180ff03ee");
            if is_smackdown {
                obj["token_image_ref"] = serde_json::json!({
                    "scryfall_id": "fac36345-b2fb-444-a499-f68bbe87e736",
                    "scryfall_oracle_id": "4e7833c7-e9ff-4550-b2fd-36afe6087e0f",
                    "preset_id": "f13c9091-91b6-51b4-91d5-214180ff03ee",
                });
                rewrote += 1;
            }
        }
        assert!(
            rewrote >= 1,
            "the boundary splice must regress at least the revealed Smackdown"
        );
        let stripped = serde_json::to_string(&value).expect("re-serialize the old save");
        assert!(
            !stripped.contains("display_source"),
            "precondition: the old save omits every display route"
        );

        // The production restore chokepoint both owners share (engine-wasm
        // `prepare_restored_game_state` + `rehydrate_restored_state_from_card_db`,
        // server-core `GameSession::from_persisted` minus server-only fields):
        // serde to `PersistedGameState`, deferred finalization, then the
        // engine-owned finalizer after the deferred card-DB rehydration and
        // `install_card_db` reinstall.
        let db = std::sync::Arc::new(CardDatabase::default());
        let restored: GameState = serde_json::from_str::<PersistedGameState>(&stripped)
            .expect("a compatible old save loads")
            .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
            .expect("the restore prepares")
            .finalize_after_rehydration(|state| {
                state
                    .format_config
                    .validate_for_player_count(state.players.len() as u8)?;
                state.all_card_names = db.card_names();
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    &db,
                    CardDbRehydrationFinalization::Defer,
                );
                install_card_db(state, std::sync::Arc::clone(&db));
                Ok(())
            })
            .expect("the restore finalizes");

        // The FIRST viewer snapshot from the survivor seat — the exact
        // `filter_state_for_viewer` call both production owners expose.
        let shown = crate::game::visibility::filter_state_for_viewer(&restored, hero);

        // THE discriminating assertion: the projected graveyard Event exposes
        // the corrected ref. A restore that drops the ref repair between this
        // path and the snapshot fails here (the typo'd ref survives).
        let shown_event = shown.objects.get(&smackdown).expect("projected Event");
        assert_eq!(shown_event.display_source, DisplaySource::Token);
        assert_eq!(
            shown_event.token_image_ref,
            Some(expected_smackdown_ref.clone()),
            "the first viewer snapshot must show the corrected ref for the graveyard Event"
        );

        // Hidden piles stay concealed in the same snapshot: the remaining
        // event library and the face-down Boss pile.
        for (id, what) in [(hidden_library, "library card"), (pile_boss, "pile Boss")] {
            let hidden = shown.objects.get(&id).expect(what);
            assert_eq!(hidden.name, "Hidden Card", "{what} name concealed");
            assert_eq!(
                hidden.display_source,
                DisplaySource::Card,
                "{what} routing concealed"
            );
            assert!(hidden.token_image_ref.is_none(), "{what} art ref concealed");
            assert!(!hidden.is_horde_deck_token, "{what} Horde flag concealed");
        }
    }

    ///
    /// A same-object face rewrite must carry the live resolution shield while
    /// keeping it out of both printed face snapshots. Each direction is checked
    /// before and after repeated layer evaluation so a dropped shield and a
    /// per-pass duplicate both fail this production-writer regression: let
    /// `swap_object_faces` store the live snapshot again, unfiltered, and base
    /// holds a `Resolution` def and the per-object resolution count grows between
    /// the `evaluate_layers` passes.
    #[test]
    fn transform_round_trip_does_not_duplicate_a_resolution_shield() {
        fn printed_def() -> ReplacementDefinition {
            ReplacementDefinition::new(ReplacementEvent::DamageDone)
                .prevention_shield(crate::types::ability::PreventionAmount::All)
        }
        fn resolution_shield() -> ReplacementDefinition {
            ReplacementDefinition::new(ReplacementEvent::DamageDone)
                .prevention_shield(crate::types::ability::PreventionAmount::All)
                .expiry(crate::types::ability::RestrictionExpiry::EndOfTurn)
        }
        fn resolution_count(state: &GameState, id: ObjectId) -> usize {
            state.objects[&id]
                .replacement_definitions
                .iter_all()
                .filter(|d| d.is_resolution_installed())
                .count()
        }

        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Front Face".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.set_copiable_base_power(Some(2));
            obj.set_copiable_base_toughness(Some(2));
            obj.base_characteristics_initialized = true;
            obj.base_replacement_definitions = Arc::new(vec![printed_def()]);
            obj.replacement_definitions = vec![printed_def()].into();
            obj.install_resolution_replacement(resolution_shield());
            let mut back = snapshot_object_face(obj);
            back.name = "Back Face".to_string();
            obj.back_face = Some(back);
        }
        // Positive reach-guard: the shield really is live before the transform, so
        // the post-transform assertions are not vacuously satisfied by there being
        // nothing to duplicate.
        assert_eq!(resolution_count(&state, id), 1);

        swap_object_faces(state.objects.get_mut(&id).unwrap());
        assert_eq!(
            state.objects[&id].name, "Back Face",
            "reach-guard: the transform must actually have happened"
        );
        assert_eq!(resolution_count(&state, id), 1);
        swap_object_faces(state.objects.get_mut(&id).unwrap());
        assert_eq!(
            state.objects[&id].name, "Front Face",
            "reach-guard: the return transform must actually have happened"
        );
        assert_eq!(resolution_count(&state, id), 1);

        // The invariant the whole carry-over rests on.
        assert!(
            !state.objects[&id]
                .base_replacement_definitions
                .iter()
                .any(|d| d.is_resolution_installed()),
            "a transform round-trip must not seed base with a `Resolution` def: \
             base = {:?}",
            state.objects[&id].base_replacement_definitions
        );

        state.layers_dirty.mark_full();
        crate::game::layers::evaluate_layers(&mut state);
        let after_first = resolution_count(&state, id);
        state.layers_dirty.mark_full();
        crate::game::layers::evaluate_layers(&mut state);
        let after_second = resolution_count(&state, id);
        assert_eq!(
            after_first, after_second,
            "the resolution-shield count must not grow per layer pass \
             (pass 1: {after_first}, pass 2: {after_second})"
        );
        assert_eq!(after_second, 1, "exactly one carried shield must survive");
    }

    /// CR 712.6d + CR 208.4b: the other face has its own base. This unit test injects
    /// a perpetual setter and bonus on Village Messenger. Three Tree Battalion can
    /// set the base of a Village Messenger duplicate.
    #[test]
    fn a_perpetual_base_setter_does_not_define_the_other_face() {
        use crate::types::ability::PerpetualModification;

        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Village Messenger".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(1));
        obj.set_toughness(Some(1));
        obj.sync_missing_base_characteristics();
        let mut back = snapshot_object_base_face(obj);
        back.name = "Moonrise Intruder".to_string();
        back.power = Some(2);
        back.toughness = Some(2);
        obj.back_face = Some(back);
        for modification in [
            PerpetualModification::SetBasePowerToughness {
                power: 1,
                toughness: 1,
            },
            PerpetualModification::ModifyPowerToughness {
                power: QuantityExpr::Fixed { value: 1 },
                toughness: QuantityExpr::Fixed { value: 1 },
                keywords: vec![],
            },
        ] {
            obj.apply_perpetual_modification(&modification, &[]);
        }
        let base = |state: &GameState| {
            let obj = &state.objects[&id];
            (
                obj.effective_base_power(Reader::Outside),
                obj.effective_base_toughness(Reader::Outside),
            )
        };
        assert_eq!(base(&state), (Some(1), Some(1)), "the face it was set on");

        swap_object_faces(state.objects.get_mut(&id).unwrap());
        state.layers_dirty.mark_full();
        crate::game::layers::evaluate_layers(&mut state);
        assert_eq!(state.objects[&id].name, "Moonrise Intruder");
        assert_eq!(base(&state), (Some(2), Some(2)));
    }

    fn legacy_bonus(power: i32, toughness: i32) -> PerpetualModification {
        PerpetualModification::ModifyPowerToughness {
            power: QuantityExpr::Fixed { value: power },
            toughness: QuantityExpr::Fixed { value: toughness },
            keywords: vec![],
        }
    }

    /// CR 208.4b: a v0.150.0 save establishes the base without the bonus when every way
    /// to reach the saved base agrees on it. The first five rows are printed cards edited
    /// by Dina, Flesh Sower, Rothga, Bonded Engulfer, High Fae Prankster and Blood Age
    /// Muster.
    #[test]
    fn legacy_unboosted_bases_lists_every_reading() {
        let bonus = legacy_bonus;
        let set =
            |power, toughness| PerpetualModification::SetBasePowerToughness { power, toughness };
        for (label, saved, printed, edits, expected) in [
            ("bonus", (4, 4), (2, 2), vec![bonus(2, 2)], vec![(2, 2)]),
            ("reloaded", (2, 2), (2, 2), vec![bonus(2, 2)], vec![(2, 2)]),
            (
                "setter, bonus",
                (5, 2),
                (1, 4),
                vec![set(4, 1), bonus(1, 1)],
                vec![(4, 1)],
            ),
            (
                "bonus, setter",
                (4, 1),
                (1, 4),
                vec![bonus(1, 1), set(4, 1)],
                vec![(4, 1)],
            ),
            (
                "intact or reloaded",
                (3, 3),
                (3, 3),
                vec![set(2, 2), bonus(1, 1)],
                vec![(2, 2), (3, 3)],
            ),
            (
                // No printed game reaches this: a conjured duplicate has no back face until a
                // reload, which also drops the setter. Nearest: a Brutal Cathar duplicate
                // from Three Tree Battalion.
                "edits of two faces",
                (3, 2),
                (2, 2),
                vec![set(1, 1), bonus(1, 0), bonus(1, 0), bonus(1, 1)],
                vec![(1, 1), (2, 2)],
            ),
            ("unknown", (9, 9), (2, 2), vec![bonus(1, 1)], vec![]),
        ] {
            let mut bases: Vec<_> = legacy_unboosted_bases(saved, printed, &edits)
                .expect("few readings")
                .into_iter()
                .collect();
            bases.sort();
            assert_eq!(bases, expected, "{label}");
        }

        // Repeated doubling: the restore gives up instead of listing them all.
        let doubling: Vec<_> = (0..30).map(|n| bonus(1 << n, 1 << n)).collect();
        assert_eq!(legacy_unboosted_bases((2, 2), (2, 2), &doubling), None);
    }

    /// CR 111.1 + CR 208.4b: a reload does not rewrite a token, so its bonus comes off the
    /// saved base. A token from Double Major can be a copy of a boosted Grizzly Bears
    /// spell that a reload had already rewritten to 2/2: it stays as saved.
    #[test]
    fn a_legacy_token_loses_only_a_bonus_it_shows() {
        let db = crate::test_support::shared_card_db();
        let face = db
            .get_face_by_name("Grizzly Bears")
            .expect("in the fixture");
        for (saved, recorded, expected) in [
            ((4, 4), false, Some((2, 2))),
            ((2, 2), false, None),
            // Not an old save.
            ((4, 4), true, None),
        ] {
            let mut state = GameState::new_two_player(42);
            let id = crate::game::deck_loading::create_object_from_card_face(
                &mut state,
                face,
                PlayerId(0),
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.is_token = true;
            obj.set_copiable_base_power(Some(saved.0));
            obj.set_copiable_base_toughness(Some(saved.1));
            obj.perpetual_mods = vec![legacy_bonus(2, 2)];
            if recorded {
                obj.ensure_perpetual_pt_record();
            }

            restore_legacy_perpetual_bases(&mut state, db);
            let obj = &state.objects[&id];
            assert_eq!(obj.shown_perpetual_base(), expected, "{saved:?}");
            assert_eq!(obj.copiable_base_power(Reader::Outside), Some(saved.0));
            assert!(obj.perpetual_pt_bases.is_some(), "the next save is new");
        }
    }

    /// CR 707.2 + CR 613.1 + CR 611.3a: `swap_object_faces` stores the face it
    /// turns away as that face's copiable values — its base fields — in every
    /// zone, not only on the battlefield.
    ///
    /// Case (i): the nearest printed board is Valentin, Dean of the Vein in hand
    /// under Painter's Servant ("All cards that aren't on the battlefield, spells,
    /// and permanents are the chosen color in addition to their other colors."),
    /// cast as Lisette, Dean of the Root. The live colors carry the painted red;
    /// the base colors are the printed black. The real board is the
    /// `grub_storied_matriarch_769` integration row; this pins the building block.
    ///
    /// Case (ii): no printed card reaches a face swap with an uninitialized base:
    /// every card object is installed by `apply_card_face_to_object`, which sets
    /// `base_characteristics_initialized`. The nearest printed shape is the
    /// Incubator token from Blighted Burgeoning ("When this Aura enters, incubate
    /// 2. (Create an Incubator token with two +1/+1 counters on it and "{2}:
    /// Transform this token." It transforms into a 0/0 Phyrexian artifact
    /// creature.)"). `incubate::resolve` leaves its flag unset until its first
    /// layer pass. The case is still needed because a stash must hold the
    /// face's copiable values even when no layer pass has seeded the base,
    /// which is how many unit fixtures build swap subjects (`create_object`
    /// plus live-only writes). For those, the sync mirrors
    /// `reset_recipient_to_base`'s materialization (CR 613.1).
    ///
    /// Revert-failing: let `swap_object_faces` store the live snapshot again and
    /// (i) keeps red in the stored face; drop its
    /// `sync_missing_base_characteristics` call and (ii) stores no P/T and no
    /// card types.
    #[test]
    fn swap_object_faces_stores_copiable_values_in_every_zone() {
        // (i) A painted card in hand: live colors differ from the printed base.
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Front Face".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.set_power(Some(1));
            obj.set_toughness(Some(1));
            obj.set_copiable_base_power(Some(1));
            obj.set_copiable_base_toughness(Some(1));
            obj.base_color = vec![ManaColor::Black];
            obj.base_characteristics_initialized = true;
            let mut back = snapshot_object_base_face(obj);
            back.name = "Back Face".to_string();
            back.power = Some(4);
            back.toughness = Some(4);
            back.color = vec![ManaColor::Black, ManaColor::Green];
            back.layout_kind = Some(LayoutKind::Modal);
            obj.back_face = Some(back);
            // The CR 611.3a effect's live write, as a layer pass leaves it.
            obj.color = vec![ManaColor::Black, ManaColor::Red];
        }

        swap_object_faces(state.objects.get_mut(&id).unwrap());
        let obj = &state.objects[&id];
        assert_eq!(obj.name, "Back Face", "reach-guard: the swap happened");
        let stored = obj.back_face.as_ref().expect("the front face is stored");
        assert_eq!(stored.name, "Front Face");
        assert_eq!(
            stored.color,
            vec![ManaColor::Black],
            "CR 707.2: the stored face holds its printed colors, not the painted red"
        );
        assert_eq!(
            stored.layout_kind,
            Some(LayoutKind::Modal),
            "the stored slot's layout is preserved"
        );

        swap_object_faces(state.objects.get_mut(&id).unwrap());
        let obj = &state.objects[&id];
        assert_eq!(
            obj.name, "Front Face",
            "reach-guard: the swap back happened"
        );
        assert_eq!(obj.color, vec![ManaColor::Black]);
        assert_eq!(obj.base_color, vec![ManaColor::Black]);

        // (ii) A fixture whose base no layer pass has seeded: live-only writes.
        let fixture = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Unseeded Front".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&fixture).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            let mut back = snapshot_object_face(obj);
            back.name = "Unseeded Back".to_string();
            obj.back_face = Some(back);
            assert!(
                !obj.base_characteristics_initialized
                    && obj.copiable_base_power(Reader::Outside).is_none(),
                "reach-guard: the fixture's base is unseeded"
            );
        }

        swap_object_faces(state.objects.get_mut(&fixture).unwrap());
        let obj = &state.objects[&fixture];
        assert_eq!(obj.name, "Unseeded Back", "reach-guard: the swap happened");
        let stored = obj.back_face.as_ref().expect("the front face is stored");
        assert_eq!(stored.name, "Unseeded Front");
        assert_eq!((stored.power, stored.toughness), (Some(2), Some(2)));
        assert_eq!(stored.card_types.core_types, vec![CoreType::Creature]);
    }

    use crate::database::CardDatabase;
    use crate::game::deck_loading::create_object_from_card_face;
    use crate::game::deck_loading::DeckEntry;
    use crate::game::game_object::GameObject;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, AdditionalCost, CastingRestriction,
        ConjureCard, ContinuousModification, ControllerRef, DelayedTriggerCondition,
        DieResultBranch, Effect, ModalChoice, PlayerFilter, PlayerScope, QuantityExpr,
        ReplacementDefinition, SolveCondition, SpellCastingOption, StaticDefinition, TargetFilter,
        TriggerDefinition, UnlessPayModifier, VoterScope,
    };
    use crate::types::card::CardFace;
    use crate::types::card_type::{CardType, CoreType};
    use crate::types::game_state::GameState;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::keywords::Keyword;
    use crate::types::mana::{ManaColor, ManaCost, ManaCostShard};
    use crate::types::player::PlayerId;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::statics::StaticMode;
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::Zone;
    use crate::types::Phase;
    use std::sync::Arc;

    fn trigger_copiable_values() -> CopiableValues {
        let mut source = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Trigger Source".to_string(),
            Zone::Battlefield,
        );
        source.base_trigger_definitions = Arc::new(vec![
            TriggerDefinition::new(TriggerMode::Phase),
            TriggerDefinition::new(TriggerMode::Attacks),
        ]);
        intrinsic_copiable_values(&source)
    }

    /// A bare "Moved SelfRef -> Exile" redirect with NO expiry stamp — the
    /// Personal Decoy printed-static shape (CMB1 playtest card). This is the
    /// fixture that kills shape-widening: the runtime detectors must key on the
    /// `UntilHostLeavesPlay` expiry stamp, NOT on the redirect shape, so a
    /// printed-static exile redirect is never misclassified as a runtime rider.
    fn bare_moved_selfref_exile_rider() -> ReplacementDefinition {
        ReplacementDefinition::new(ReplacementEvent::Moved)
            .valid_card(TargetFilter::SelfRef)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: Some(Zone::Battlefield),
                    destination: Zone::Exile,
                    target: TargetFilter::SelfRef,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
            ))
    }

    /// R10 (issue #5976): a redirect that lacks the `UntilHostLeavesPlay` stamp
    /// must be classified as NEITHER a host-lifetime rider NOR non-copiable — the
    /// detectors key on the expiry stamp, not the Moved->Exile shape, so a
    /// printed-static exile redirect (Personal Decoy) is never widened into a
    /// runtime rider.
    #[test]
    fn r10_bare_exile_redirect_without_expiry_is_not_runtime_rider() {
        let def = bare_moved_selfref_exile_rider();
        assert!(
            !is_runtime_host_lifetime_replacement(&def),
            "a redirect with no UntilHostLeavesPlay stamp is NOT a host-lifetime rider"
        );
        assert!(
            !is_runtime_non_copiable_replacement(&def),
            "a printed-static exile redirect must stay copiable (shape must not widen)"
        );
    }

    /// R6 (issue #5976): the same redirect, now stamped `UntilHostLeavesPlay`, IS
    /// a runtime rider (CR 702.84a) and must be excluded from the host's copiable
    /// values so a copy does not inherit the exile redirect (CR 707.2). This is
    /// the production seam the runtime token-copy path
    /// (`compute_current_copiable_values` -> `copiable_replacement_definitions`)
    /// consumes.
    #[test]
    fn host_lifetime_rider_is_non_copiable_and_excluded_from_copiable_values() {
        let rider = bare_moved_selfref_exile_rider()
            .expiry(crate::types::ability::RestrictionExpiry::UntilHostLeavesPlay);
        assert!(is_runtime_host_lifetime_replacement(&rider));
        assert!(is_runtime_non_copiable_replacement(&rider));

        let mut obj = GameObject::new(
            ObjectId(7),
            CardId(7),
            PlayerId(0),
            "Unearthed".to_string(),
            Zone::Battlefield,
        );
        obj.base_replacement_definitions = Arc::new(vec![rider]);

        let copiable = intrinsic_copiable_values(&obj);
        assert!(
            copiable
                .replacement_definitions
                .iter()
                .all(|r| !is_runtime_host_lifetime_replacement(r)),
            "CR 707.2: a copy must not inherit the host-lifetime exile rider"
        );
        assert!(
            copiable.replacement_definitions.is_empty(),
            "the only rider was the non-copiable host-lifetime one, so copiable defs are empty"
        );
    }

    fn copy_recipient(id: u64) -> GameObject {
        GameObject::new(
            ObjectId(id),
            CardId(id),
            PlayerId(0),
            "Copy Recipient".to_string(),
            Zone::Battlefield,
        )
    }

    #[test]
    fn unchanged_copy_across_recomputation_keeps_copy_slots() {
        let values = trigger_copiable_values();
        let copy_effect = crate::types::ability::CopyEffectInstanceRef {
            continuous_effect_id: 17,
            modification_index: 2,
        };
        let mut recipient = copy_recipient(2);

        apply_copiable_values(&mut recipient, &values, copy_effect);
        let first = recipient
            .trigger_definitions
            .iter_all()
            .map(|entry| entry.occurrence.clone())
            .collect::<Vec<_>>();
        apply_copiable_values(&mut recipient, &values, copy_effect);
        let second = recipient
            .trigger_definitions
            .iter_all()
            .map(|entry| entry.occurrence.clone())
            .collect::<Vec<_>>();

        assert_eq!(first, second);
        assert!(matches!(
            first.as_slice(),
            [
                crate::types::ability::TriggerDefinitionOccurrenceRef::CopiedValue {
                    copy_effect: first_effect,
                    copied_slot: 0,
                    ..
                },
                crate::types::ability::TriggerDefinitionOccurrenceRef::CopiedValue {
                    copy_effect: second_effect,
                    copied_slot: 1,
                    ..
                },
            ] if *first_effect == copy_effect && *second_effect == copy_effect
        ));
    }

    #[test]
    fn face_snapshot_preserves_layer_copy_trigger_origins() {
        let mut values = trigger_copiable_values();
        let component_origin = crate::types::ability::TriggerPrintedOrigin {
            printed_ref: PrintedCardRef {
                oracle_id: "component-oracle".to_string(),
                face_name: "Component Face".to_string(),
            },
            printed_occurrence: 3,
        };
        values.trigger_printed_origins = Arc::new(vec![Some(component_origin.clone()), None]);
        let copy_effect = crate::types::ability::CopyEffectInstanceRef {
            continuous_effect_id: 17,
            modification_index: 2,
        };
        let mut recipient = copy_recipient(2);

        apply_copiable_values(&mut recipient, &values, copy_effect);
        let snapshot = snapshot_object_face(&recipient);

        assert_eq!(
            snapshot.trigger_printed_origins,
            vec![Some(component_origin.clone()), None],
            "the face snapshot keeps both a merged-component origin and an intentional synthesized slot"
        );

        apply_back_face_to_object(&mut recipient, snapshot);
        assert_eq!(
            recipient.base_trigger_printed_origins,
            vec![Some(component_origin), None],
            "the restored face keeps copied trigger identity instead of deriving it from display art"
        );
    }

    #[test]
    fn replacement_copy_and_copy_of_copy_receive_new_recipient_copy_refs() {
        let values = trigger_copiable_values();
        let first_copy = crate::types::ability::CopyEffectInstanceRef {
            continuous_effect_id: 17,
            modification_index: 2,
        };
        let replacement_copy = crate::types::ability::CopyEffectInstanceRef {
            continuous_effect_id: 18,
            modification_index: 2,
        };
        let mut recipient = copy_recipient(2);

        apply_copiable_values(&mut recipient, &values, first_copy);
        let first_occurrence = recipient.trigger_definitions[0].occurrence.clone();
        apply_copiable_values(&mut recipient, &values, replacement_copy);
        let replacement_occurrence = recipient.trigger_definitions[0].occurrence.clone();

        assert_ne!(first_occurrence, replacement_occurrence);

        let copy_of_copy_effect = crate::types::ability::CopyEffectInstanceRef {
            continuous_effect_id: 19,
            modification_index: 2,
        };
        let mut copy_of_copy = copy_recipient(3);
        apply_copiable_values(&mut copy_of_copy, &values, copy_of_copy_effect);
        assert_ne!(
            copy_of_copy.trigger_definitions[0].occurrence, replacement_occurrence,
            "copy-of-copy must be keyed by its own winning copy-effect occurrence"
        );
        assert_ne!(
            recipient.trigger_definition_ref(&recipient.trigger_definitions[0]),
            copy_of_copy.trigger_definition_ref(&copy_of_copy.trigger_definitions[0]),
            "copy-of-copy must not import the source object's exact trigger ref"
        );
    }

    #[test]
    fn duplicate_base_install_uses_printed_slots_not_copy_effect_refs() {
        let values = trigger_copiable_values();
        let mut first_duplicate = copy_recipient(2);
        let mut second_duplicate = copy_recipient(3);

        install_copiable_values_as_base(&mut first_duplicate, &values);
        install_copiable_values_as_base(&mut second_duplicate, &values);

        for duplicate in [&first_duplicate, &second_duplicate] {
            assert!(duplicate.trigger_definitions.iter_all().all(|entry| {
                matches!(
                    entry.occurrence,
                    crate::types::ability::TriggerDefinitionOccurrenceRef::Printed { .. }
                )
            }));
        }
        assert_ne!(
            first_duplicate.trigger_definition_ref(&first_duplicate.trigger_definitions[0]),
            second_duplicate.trigger_definition_ref(&second_duplicate.trigger_definitions[0]),
            "fresh duplicated objects retain distinct source incarnation authority"
        );
    }

    #[test]
    fn full_face_replacement_allocates_a_distinct_printed_trigger_base_set() {
        let mut object = copy_recipient(4);
        let mut first_face = test_face(
            "First Face",
            "first-face-oracle-id",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        first_face.triggers = vec![TriggerDefinition::new(TriggerMode::Phase)];
        let mut replacement_face = test_face(
            "Replacement Face",
            "replacement-face-oracle-id",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        replacement_face.triggers = vec![TriggerDefinition::new(TriggerMode::Attacks)];

        apply_card_face_to_object(&mut object, &first_face);
        let first = object.trigger_definition_ref(&object.trigger_definitions[0]);
        apply_card_face_to_object(&mut object, &replacement_face);
        let replacement = object.trigger_definition_ref(&object.trigger_definitions[0]);

        assert_ne!(
            first, replacement,
            "a full face replacement must allocate a new printed trigger base-set generation"
        );
        assert!(matches!(
            replacement.occurrence,
            crate::types::ability::TriggerDefinitionOccurrenceRef::Printed { .. }
        ));
    }

    fn test_face(
        name: &str,
        oracle_id: &str,
        core_types: Vec<CoreType>,
        mana_cost: ManaCost,
    ) -> CardFace {
        CardFace {
            name: name.to_string(),
            mana_cost,
            card_type: CardType {
                supertypes: vec![],
                core_types,
                subtypes: vec![],
            },
            power: None,
            toughness: None,
            loyalty: None,
            defense: None,
            oracle_text: None,
            non_ability_text: None,
            flavor_name: None,
            keywords: Vec::<Keyword>::new(),
            abilities: Vec::<AbilityDefinition>::new(),
            triggers: Vec::<TriggerDefinition>::new(),
            static_abilities: Vec::<StaticDefinition>::new(),
            replacements: Vec::<ReplacementDefinition>::new(),
            cleave_variant: None,
            color_override: None,
            color_identity: vec![],
            scryfall_oracle_id: Some(oracle_id.to_string()),
            modal: None::<ModalChoice>,
            additional_cost: None::<AdditionalCost>,
            casting_restrictions: Vec::<CastingRestriction>::new(),
            casting_options: Vec::<SpellCastingOption>::new(),
            solve_condition: None::<SolveCondition>,
            strive_cost: None,
            parse_warnings: vec![],
            brawl_commander: false,
            is_commander: false,
            is_oathbreaker: false,
            deck_copy_limit: None,
            deck_size_override: None,
            pregame_color_choice: None,
            metadata: Default::default(),
            rarities: Default::default(),
            attraction_lights: vec![],
        }
    }

    /// CR 710.1c: a flip card's color and mana cost don't change if the
    /// permanent is flipped — including across a state reload.
    ///
    /// A flipped permanent's `printed_ref` names the ALTERNATIVE half, which (on
    /// every real flip card) has no printed mana cost. Without the
    /// `restore_normal_cost_and_color_if_flipped` call in
    /// `reapply_printed_faces_from_card_db`, the reapply blanks the cost and the
    /// permanent silently becomes a {0} object on load. Reverting that call
    /// fails the mana-cost assertion below.
    #[test]
    fn rehydrate_keeps_a_flipped_permanents_mana_cost_and_color() {
        let normal_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        };
        let mut normal_half = test_face(
            "Rehydrate Flip Normal",
            "rehydrate-flip-oracle-id",
            vec![CoreType::Creature],
            normal_cost.clone(),
        );
        normal_half.color_override = Some(vec![ManaColor::White]);
        // CR 710.1b: the alternative half has no printed mana cost and no
        // printed color indicator — exactly as MTGJSON reports face b.
        let mut alternative_half = test_face(
            "Rehydrate Flip Alternative",
            "rehydrate-flip-oracle-id",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        alternative_half.color_override = Some(vec![]);
        let db = db_from_faces(&[normal_half.clone(), alternative_half.clone()]);

        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(31),
            PlayerId(0),
            "Rehydrate Flip Alternative".to_string(),
            Zone::Battlefield,
        );
        let object = state.objects.get_mut(&id).unwrap();
        // Post-flip state, exactly as `flip::flip_permanent` leaves it: the
        // alternative half is displayed, the normal half is stashed, and the
        // mana cost / color are still the normal half's (CR 710.1c).
        object.flipped = true;
        object.printed_ref = printed_ref_from_face(&alternative_half);
        object.base_printed_ref = object.printed_ref.clone();
        object.mana_cost = normal_cost.clone();
        object.base_mana_cost = normal_cost.clone();
        object.color = vec![ManaColor::White];
        object.base_color = vec![ManaColor::White];
        object.back_face = Some(BackFaceData {
            is_swap_snapshot: false,
            trigger_printed_origins: Vec::new(),
            name: normal_half.name.clone(),
            power: None,
            toughness: None,
            loyalty: None,
            printed_loyalty: None,
            defense: None,
            card_types: normal_half.card_type.clone(),
            mana_cost: normal_cost.clone(),
            keywords: vec![],
            abilities: vec![],
            trigger_definitions: Default::default(),
            replacement_definitions: Default::default(),
            static_definitions: Default::default(),
            color: vec![ManaColor::White],
            printed_ref: printed_ref_from_face(&normal_half),
            modal: None,
            additional_cost: None,
            strive_cost: None,
            casting_restrictions: vec![],
            casting_options: vec![],
            layout_kind: None,
            parse_warnings: vec![],
        });

        rehydrate_game_from_card_db(&mut state, &db);

        let object = &state.objects[&id];
        assert!(
            object.flipped,
            "reach guard: the permanent is still flipped"
        );
        assert_eq!(
            object.name, "Rehydrate Flip Alternative",
            "reach guard: the reapply really did run over the alternative half"
        );
        assert_eq!(
            object.mana_cost, normal_cost,
            "CR 710.1c: reloading must not blank a flipped permanent's mana cost"
        );
        assert_eq!(object.base_mana_cost, normal_cost);
        assert_eq!(
            object.color,
            vec![ManaColor::White],
            "CR 710.1c: reloading must not blank a flipped permanent's color"
        );
        assert_eq!(object.base_color, vec![ManaColor::White]);
    }

    /// CR 604.3: explicit all-zone color data is authoritative even when a face
    /// also has Devoid. Production devoid cards normally enter through this path
    /// with `color_override: Some([])`.
    #[test]
    fn color_override_wins_for_devoid_face() {
        let mut face = test_face(
            "Touch of the Void",
            "touch-of-the-void-oracle-id",
            vec![CoreType::Instant],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            },
        );
        // Without Devoid, the {1}{R} cost would make it red.
        assert_eq!(
            derive_colors_from_mana_cost(&face.mana_cost),
            vec![ManaColor::Red]
        );
        face.color_override = Some(vec![ManaColor::Red]);
        face.keywords.push(Keyword::Devoid);

        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(0),
            PlayerId(0),
            face.name.clone(),
            Zone::Hand,
        );
        apply_card_face_to_object(&mut obj, &face);

        assert_eq!(obj.color, vec![ManaColor::Red]);
        assert_eq!(obj.base_color, vec![ManaColor::Red]);
    }

    /// CR 702.114a + CR 604.3: if all-zone color data is missing, Devoid is a
    /// backstop that builds the face colorless outside the battlefield too.
    #[test]
    fn devoid_face_without_color_override_falls_back_to_colorless() {
        let mut face = test_face(
            "Muraganda Eldrazi",
            "muraganda-eldrazi-oracle-id",
            vec![CoreType::Creature],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 3,
            },
        );
        face.keywords.push(Keyword::Devoid);

        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(0),
            PlayerId(0),
            face.name.clone(),
            Zone::Hand,
        );
        apply_card_face_to_object(&mut obj, &face);

        assert!(
            obj.color.is_empty(),
            "devoid object must be colorless; got {:?}",
            obj.color
        );
        assert!(
            obj.base_color.is_empty(),
            "devoid base color must be colorless; got {:?}",
            obj.base_color
        );
    }

    /// CR 111.1 + CR 707.2 + CR 704.5j: A non-legendary token that's a copy of
    /// a legendary card (Miirym, Sentinel Wyrm — "create a token that's a copy
    /// of it, except it isn't legendary") carries the legendary card's
    /// `printed_ref` purely as a display/art hint. On game load,
    /// `rehydrate_game_from_card_db` must NOT re-apply the legendary printed
    /// face's copiable characteristics to the token — doing so wrongly re-adds
    /// the Legendary supertype, and two such same-name tokens then collapse
    /// under the legend rule on load. The token's synthesized characteristics
    /// are persisted in full, so rehydration must leave them untouched.
    #[test]
    fn rehydrate_preserves_non_legendary_token_copy_of_legendary() {
        // A legendary card face in the database. The tokens are non-legendary
        // copies of this card and carry its printed_ref for art lookup.
        let mut legendary = test_face(
            "Ancient Gold Dragon",
            "ancient-gold-dragon-oracle-id",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        legendary.card_type.supertypes = vec![crate::types::card_type::Supertype::Legendary];
        let export = serde_json::json!({
            "ancient gold dragon": serde_json::to_value(&legendary).unwrap(),
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");

        let printed_ref = printed_ref_from_face(&legendary).unwrap();

        let mut state = GameState::new_two_player(42);

        // Two non-legendary tokens, each a copy of the legendary card (CR 707.2
        // with an "isn't legendary" exception): NOT legendary, but carrying the
        // legendary card's printed_ref as the art hint.
        let mut token_ids = Vec::new();
        for card_id in [CardId(10), CardId(11)] {
            let id = create_object(
                &mut state,
                card_id,
                PlayerId(0),
                "Ancient Gold Dragon".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.is_token = true;
            // Non-legendary: the "isn't legendary" exception stamped at creation.
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Dragon".to_string()],
            };
            obj.base_card_types = obj.card_types.clone();
            obj.base_characteristics_initialized = true;
            // Art hint only — points at the legendary printed card.
            obj.printed_ref = Some(printed_ref.clone());
            obj.base_printed_ref = Some(printed_ref.clone());
            token_ids.push(id);
        }

        // Simulate loading a saved game.
        rehydrate_game_from_card_db(&mut state, &db);

        // CR 205.4: Rehydration must not re-add the Legendary supertype to a
        // non-legendary token copy.
        for id in &token_ids {
            let obj = state.objects.get(id).unwrap();
            assert!(
                !obj.card_types
                    .supertypes
                    .contains(&crate::types::card_type::Supertype::Legendary),
                "rehydration must not make a non-legendary token copy legendary"
            );
            assert!(!obj
                .base_card_types
                .supertypes
                .contains(&crate::types::card_type::Supertype::Legendary));
            // The display/art pointer is still restored.
            assert_eq!(obj.printed_ref.as_ref(), Some(&printed_ref));
        }

        // CR 704.5j: The legend-rule SBA must NOT fire for two non-legendary
        // same-name tokens.
        let mut events = Vec::new();
        crate::game::sba::check_state_based_actions(&mut state, &mut events);
        assert!(
            !matches!(
                state.waiting_for,
                crate::types::game_state::WaitingFor::ChooseLegend { .. }
            ),
            "non-legendary token copies must not trigger the legend rule on load"
        );
    }

    /// CR 707.2 + CR 202.3: The Momir Basic emblem draws its random creature
    /// from the WHOLE card corpus at resolution time, through
    /// `GameState::card_db`. That handle is `#[serde(skip)]`, so a restored or
    /// peer-synced state comes back with `card_db: None` and the emblem can
    /// create nothing until `install_card_db` runs again. This guards the
    /// install itself, and that the handle is a cheap shared pointer rather
    /// than a copy of the database (`GameState::clone()` runs per candidate
    /// during AI search).
    #[test]
    fn install_card_db_shares_one_database_across_state_clones() {
        let creature = test_face(
            "Test Pool Beast",
            "test-pool-beast-oracle-id",
            vec![CoreType::Creature],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 3,
            },
        );
        let export = serde_json::json!({
            "test pool beast": serde_json::to_value(&creature).unwrap(),
        })
        .to_string();
        let db = std::sync::Arc::new(
            CardDatabase::from_json_str(&export).expect("export db should parse"),
        );

        let mut state = GameState::new_two_player(42);
        state.format_config = crate::types::format::FormatConfig::momir();
        assert!(
            state.card_db.is_none(),
            "a fresh state carries no database handle until one is installed"
        );

        install_card_db(&mut state, std::sync::Arc::clone(&db));
        assert!(
            state
                .card_db
                .as_ref()
                .and_then(|handle| handle.get_face_by_name("Test Pool Beast"))
                .is_some(),
            "the installed handle must resolve faces from the database it was given"
        );

        // The clone must share the same allocation, not deep-copy the corpus.
        let cloned = state.clone();
        let handle = cloned.card_db.as_ref().expect("clone keeps the handle");
        assert!(
            std::sync::Arc::ptr_eq(handle.arc(), &db),
            "GameState::clone() must share the database, never copy it"
        );

        // A serde round-trip drops the handle (`#[serde(skip)]`), which is why
        // every restore path has to reinstall it.
        state.card_db = None;
        assert!(state.card_db.is_none());
        install_card_db(&mut state, db);
        assert!(
            state.card_db.is_some(),
            "reinstall restores the draw source"
        );
    }

    fn self_etb_plus_one_replacement(count: i32) -> ReplacementDefinition {
        crate::types::ability::ReplacementDefinition::new(ReplacementEvent::Moved)
            .destination_zone(Zone::Battlefield)
            .valid_card(TargetFilter::SelfRef)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: count },
                    target: TargetFilter::SelfRef,
                },
            ))
    }

    /// CR 614.1c: "~ enters with N +1/+1 counters on it" (Hangarback Walker /
    /// Walking Ballista class, like Atraxa's Skitterfang's oil counters) is
    /// modeled as a Moved→Battlefield self-replacement. The extractor must
    /// surface `(counter, N)` so a token copy — which bypasses the ZoneChange
    /// replacement pass — can seed those counters on entry.
    #[test]
    fn self_etb_counter_replacement_extracts_fixed_self_counters() {
        assert_eq!(
            self_etb_counter_replacements(&[self_etb_plus_one_replacement(3)]),
            vec![(CounterType::Plus1Plus1, 3)],
        );
    }

    /// A conditional "enters with" replacement is NOT a plain fixed-count self
    /// seed — it must be left to the normal replacement pass, not statically
    /// extracted (where the condition would be silently ignored). A replacement
    /// whose destination is not the battlefield must also be ignored.
    #[test]
    fn self_etb_counter_replacement_skips_conditional_and_non_self() {
        let conditional = ReplacementDefinition {
            condition: Some(
                crate::types::ability::ReplacementCondition::UnlessPlayerLifeAtMost { amount: 5 },
            ),
            ..self_etb_plus_one_replacement(1)
        };
        let wrong_zone = ReplacementDefinition {
            destination_zone: Some(Zone::Graveyard),
            ..self_etb_plus_one_replacement(1)
        };
        assert!(self_etb_counter_replacements(&[conditional, wrong_zone]).is_empty());
    }

    /// CR 111.1 + CR 707.2: The same token-copy rehydration rule applies to a
    /// serialized back face. Rehydration may refresh the display pointer, but it
    /// must not re-apply the printed back face's Legendary supertype to the
    /// token's persisted back-face characteristics.
    #[test]
    fn rehydrate_preserves_token_copy_back_face_characteristics() {
        let oracle_id = "token-copy-dfc-oracle-id";
        let mut front = test_face(
            "Legendary Front",
            oracle_id,
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        front.card_type.supertypes = vec![crate::types::card_type::Supertype::Legendary];
        let mut back = test_face(
            "Legendary Back",
            oracle_id,
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        back.card_type.supertypes = vec![crate::types::card_type::Supertype::Legendary];
        let export = serde_json::json!({
            "legendary front": serde_json::to_value(&front).unwrap(),
            "legendary back": serde_json::to_value(&back).unwrap(),
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");

        let front_ref = printed_ref_from_face(&front).unwrap();
        let back_ref = printed_ref_from_face(&back).unwrap();

        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Legendary Front".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.is_token = true;
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Dragon".to_string()],
        };
        obj.base_card_types = obj.card_types.clone();
        obj.base_characteristics_initialized = true;
        obj.printed_ref = Some(front_ref.clone());
        obj.base_printed_ref = Some(front_ref);

        let mut token_back = snapshot_object_face(obj);
        token_back.name = "Legendary Back".to_string();
        token_back.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Dragon".to_string()],
        };
        token_back.printed_ref = Some(back_ref.clone());
        obj.back_face = Some(token_back);

        rehydrate_game_from_card_db(&mut state, &db);

        let back_face = state.objects[&id]
            .back_face
            .as_ref()
            .expect("token back face should remain present");
        assert!(
            !back_face
                .card_types
                .supertypes
                .contains(&crate::types::card_type::Supertype::Legendary),
            "rehydration must not make a token back face legendary"
        );
        assert_eq!(back_face.printed_ref.as_ref(), Some(&back_ref));
    }

    #[test]
    fn ravenous_intrinsic_counters_use_paid_x() {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Ravener".to_string(),
            Zone::Stack,
        );
        obj.keywords.push(Keyword::Ravenous);
        obj.cost_x_paid = Some(4);

        assert_eq!(
            intrinsic_etb_counters(&obj, None),
            vec![(CounterType::Plus1Plus1, 4)]
        );
    }

    #[test]
    fn x_loyalty_uses_the_resolving_spell_x_and_survives_copying() {
        let resolving = intrinsic_entry_counters_for_face(
            Some(PrintedLoyalty::X),
            Some(0),
            Some(3),
            None,
            &CardType::default(),
        );
        assert_eq!(resolving, vec![(CounterType::Loyalty, 3)]);

        let mut source = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "X Walker".to_string(),
            Zone::Battlefield,
        );
        source.base_printed_loyalty = Some(PrintedLoyalty::X);
        source.printed_loyalty = Some(PrintedLoyalty::X);
        source.base_loyalty = Some(0);
        source.set_loyalty(Some(0));

        let values = intrinsic_copiable_values(&source);
        assert_eq!(values.printed_loyalty, Some(PrintedLoyalty::X));

        let mut copy = GameObject::new(
            ObjectId(2),
            CardId(2),
            PlayerId(0),
            "Copy".to_string(),
            Zone::Battlefield,
        );
        install_copiable_values_as_base(&mut copy, &values);
        assert_eq!(copy.printed_loyalty, Some(PrintedLoyalty::X));
        assert_eq!(copy.base_printed_loyalty, Some(PrintedLoyalty::X));
        assert_eq!(
            intrinsic_etb_counters(&copy, None),
            Vec::new(),
            "CR 107.3g: a copied X-loyalty permanent that is not resolving a spell has X=0"
        );
    }

    /// A battlefield creature whose stored other face is `face`.
    fn creature_with_stored_face(face: Option<BackFaceData>) -> GameObject {
        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Front Face".to_string(),
            Zone::Battlefield,
        );
        obj.base_card_types.core_types.push(CoreType::Creature);
        obj.back_face = face;
        obj
    }

    /// An instant face stored with `layout_kind`.
    fn stored_instant_face(layout_kind: Option<LayoutKind>) -> BackFaceData {
        BackFaceData {
            name: "Inset Spell".to_string(),
            card_types: CardType {
                core_types: vec![CoreType::Instant],
                ..CardType::default()
            },
            mana_cost: ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Blue],
            },
            color: vec![ManaColor::Blue],
            layout_kind,
            ..BackFaceData::default()
        }
    }

    /// CR 723.2b + CR 707.8 + CR 708.2: the capture carries only a prepare
    /// spell, and only for a face-up object; the base install writes it back.
    #[test]
    fn copiable_prepare_face_ignores_non_prepare_back_faces() {
        let prepare = stored_instant_face(Some(LayoutKind::Prepare));
        let captured = intrinsic_copiable_values(&creature_with_stored_face(Some(prepare.clone())))
            .prepare_face
            .expect("CR 723.2b: a prepare spell is a copiable value");
        assert_eq!(*captured, prepare);

        // CR 707.8: the other face of a double-faced permanent is not a copiable
        // value of the face that is up; the remaining layouts are not prepare
        // spells; a stored face without a layout is not one either.
        for layout_kind in [
            Some(LayoutKind::Transform),
            Some(LayoutKind::Modal),
            Some(LayoutKind::Meld),
            Some(LayoutKind::Adventure),
            Some(LayoutKind::Omen),
            Some(LayoutKind::Flip),
            Some(LayoutKind::Split),
            Some(LayoutKind::Single),
            None,
        ] {
            let obj = creature_with_stored_face(Some(stored_instant_face(layout_kind)));
            assert_eq!(
                intrinsic_copiable_values(&obj).prepare_face,
                None,
                "{layout_kind:?} must not be captured as a prepare spell"
            );
        }
        assert_eq!(
            intrinsic_copiable_values(&creature_with_stored_face(None)).prepare_face,
            None
        );

        // CR 708.2: a face-down object has no prepare spell.
        let mut face_down = creature_with_stored_face(Some(prepare.clone()));
        face_down.face_down = true;
        assert_eq!(intrinsic_copiable_values(&face_down).prepare_face, None);

        // The base install gives a fresh object the captured prepare spell ...
        let values = intrinsic_copiable_values(&creature_with_stored_face(Some(prepare.clone())));
        let mut copy = GameObject::new(
            ObjectId(2),
            CardId(0),
            PlayerId(0),
            "Copy".to_string(),
            Zone::Battlefield,
        );
        install_copiable_values_as_base(&mut copy, &values);
        assert_eq!(copy.back_face.as_ref(), Some(&prepare));
        // ... and a copy of a creature without one stays without one.
        let mut plain_copy = GameObject::new(
            ObjectId(3),
            CardId(0),
            PlayerId(0),
            "Plain Copy".to_string(),
            Zone::Battlefield,
        );
        install_copiable_values_as_base(
            &mut plain_copy,
            &intrinsic_copiable_values(&creature_with_stored_face(None)),
        );
        assert_eq!(plain_copy.back_face, None);
    }

    /// A double-faced copy token: its other face in `back_face` (a Transform
    /// layout) and `alternative` beside it in the double-faced copy slot.
    fn double_faced_token_with(alternative: Option<BackFaceData>) -> GameObject {
        let mut obj = creature_with_stored_face(Some(BackFaceData {
            name: "Encouraging Aviator".to_string(),
            layout_kind: Some(LayoutKind::Transform),
            ..BackFaceData::default()
        }));
        obj.is_token = true;
        obj.double_faced_token_alternative = alternative;
        obj
    }

    /// CR 723.2b + CR 707.8a: a double-faced copy token whose copied values carry
    /// a prepare spell keeps it in the double-faced copy slot, beside its other
    /// face. Both prepare readers find it there, and a Layer-1 copy effect still
    /// replaces it (CR 613.1a). Nearest printed board: Mirrorweave making Kessig
    /// Prowler a copy of Encouraging Aviator, then Cackling Counterpart copying
    /// the Prowler. The `None`-slot control is the board before this change: the
    /// other face is no prepare spell.
    #[test]
    fn prepare_readers_find_a_double_faced_tokens_prepare_spell_beside_its_other_face() {
        let jump = stored_instant_face(Some(LayoutKind::Prepare));
        let token = double_faced_token_with(Some(jump.clone()));
        assert_eq!(copiable_prepare_face(&token).as_deref(), Some(&jump));
        assert_eq!(effective_prepare_face(&token), Some(&jump));
        assert_eq!(
            intrinsic_copiable_values(&token).prepare_face.as_deref(),
            Some(&jump),
            "CR 723.2b: the prepare spell stays a copiable value of the token"
        );

        // CR 613.1a: under a Layer-1 copy effect the copy's values decide.
        let mut copied = double_faced_token_with(Some(jump.clone()));
        copied.layer1_copy_effect = Some(crate::types::ability::CopyEffectInstanceRef {
            continuous_effect_id: 1,
            modification_index: 0,
        });
        assert_eq!(effective_prepare_face(&copied), None);

        // Control: with no slot the other face is the only stored face, and it is
        // not a prepare spell.
        let plain = double_faced_token_with(None);
        assert_eq!(copiable_prepare_face(&plain), None);
        assert_eq!(effective_prepare_face(&plain), None);
    }

    /// CR 709.5b + CR 707.8a: a double-faced copy token whose copied values are a
    /// Room's keeps the Room's other half in the double-faced copy slot, so its
    /// own halves are the base (left) half and that slot's half, not its other
    /// face. The `None`-slot control reads the other face, as before this change.
    #[test]
    fn own_room_halves_reads_a_double_faced_tokens_room_half_beside_its_other_face() {
        let mut token = double_faced_token_with(Some(BackFaceData {
            name: "Right".to_string(),
            ..BackFaceData::default()
        }));
        token.base_name = "Left".to_string();
        token.base_card_types = CardType {
            core_types: vec![CoreType::Enchantment],
            subtypes: vec!["Room".to_string()],
            ..CardType::default()
        };
        let halves = crate::game::room::own_room_halves(&token);
        assert_eq!(halves.left.name, "Left");
        assert_eq!(
            halves.right.map(|half| half.name),
            Some("Right".to_string())
        );

        // CR 707.8a + CR 712.6e: a token copying a modal double-faced permanent
        // with its back face up enters back face up, and the slot keeps the
        // halves in printed order.
        token.modal_back_face = true;
        let halves = crate::game::room::own_room_halves(&token);
        assert_eq!(halves.left.name, "Left");
        assert_eq!(
            halves.right.map(|half| half.name),
            Some("Right".to_string()),
            "CR 709.5b: a back-face-up token's halves stay in printed order"
        );

        // Control: a Room with no slot whose right half was cast reads its live
        // half as the right one.
        token.double_faced_token_alternative = None;
        let halves = crate::game::room::own_room_halves(&token);
        assert_eq!(halves.left.name, "Encouraging Aviator");
        assert_eq!(halves.right.map(|half| half.name), Some("Left".to_string()));

        token.modal_back_face = false;
        assert_eq!(
            crate::game::room::own_room_halves(&token)
                .right
                .map(|half| half.name),
            Some("Encouraging Aviator".to_string()),
            "control: without the slot the stored face is read as the other half"
        );
    }

    /// CR 723.2b + CR 707.2 + CR 613.1a: a Layer-1 copy carries the prepare
    /// spell — gained from a preparation source, lost when the copy source has
    /// none, preserved across a copy of a copy, and inert once the copy effect
    /// no longer applies.
    #[test]
    fn layer1_copy_carries_the_prepare_spell() {
        let prepare = stored_instant_face(Some(LayoutKind::Prepare));
        let copy_effect = crate::types::ability::CopyEffectInstanceRef {
            continuous_effect_id: 3,
            modification_index: 0,
        };
        // What the layer system does around `apply_copiable_values`.
        let apply = |recipient: &mut GameObject, values: &CopiableValues| {
            apply_copiable_values(recipient, values, copy_effect);
            recipient.layer1_copy_effect = Some(copy_effect);
        };

        let preparation = creature_with_stored_face(Some(prepare.clone()));
        let preparation_values = intrinsic_copiable_values(&preparation);

        // Gain: a Clone with no stored prepare face copies a preparation creature.
        let mut clone = creature_with_stored_face(None);
        assert_eq!(effective_prepare_face(&clone), None);
        apply(&mut clone, &preparation_values);
        assert_eq!(effective_prepare_face(&clone), Some(&prepare));
        assert_eq!(
            clone.back_face, None,
            "layer-derived, not written to the stored face"
        );

        // The intrinsic snapshot stays independent of Layer 1: the clone's own
        // printed form has no prepare spell. (Copy of a copy folds through
        // `compute_current_copiable_values`; see the Codie Clone integration
        // test.)
        assert_eq!(intrinsic_copiable_values(&clone).prepare_face, None);

        // Lose: a preparation creature that copies a plain creature has none.
        let mut copies_plain = creature_with_stored_face(Some(prepare.clone()));
        apply(
            &mut copies_plain,
            &intrinsic_copiable_values(&creature_with_stored_face(None)),
        );
        assert_eq!(effective_prepare_face(&copies_plain), None);

        // Expiry: with no copy effect applying, the stored face governs again.
        clone.layer1_copy_effect = None;
        clone.copied_prepare_face = None;
        assert_eq!(effective_prepare_face(&clone), None);
        assert_eq!(effective_prepare_face(&preparation), Some(&prepare));
    }

    /// CR 723.2b: a format-pool draw (Momir Basic) builds its copiable values
    /// from a lone `CardFace`; the printed card's sibling prepare spell rides
    /// along, and only a prepare spell does.
    #[test]
    fn format_pool_face_carries_its_printed_prepare_spell() {
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        };
        let front = test_face(
            "Emeritus of Truce",
            "prepare-oracle-id",
            vec![CoreType::Creature],
            cost.clone(),
        );
        let back = test_face(
            "Swords to Plowshares",
            "prepare-oracle-id",
            vec![CoreType::Sorcery],
            cost.clone(),
        );
        let plain = test_face(
            "Grizzly Bears",
            "plain-oracle-id",
            vec![CoreType::Creature],
            cost,
        );

        let mut front_json = serde_json::to_value(&front).unwrap();
        front_json["layout"] = serde_json::json!("prepare");
        let mut back_json = serde_json::to_value(&back).unwrap();
        back_json["layout"] = serde_json::json!("prepare");
        let export = serde_json::json!({
            "emeritus of truce": front_json,
            "swords to plowshares": back_json,
            "grizzly bears": serde_json::to_value(&plain).unwrap(),
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");

        let front = db.get_face_by_name("Emeritus of Truce").unwrap();
        let prepare =
            printed_prepare_face(&db, front).expect("preparation card has a prepare spell");
        assert_eq!(prepare.name, "Swords to Plowshares");
        assert!(is_prepare_spell_face(&prepare));
        let values = copiable_values_from_face(front, Some(prepare.clone()));
        assert_eq!(values.prepare_face, Some(prepare));

        let plain = db.get_face_by_name("Grizzly Bears").unwrap();
        assert_eq!(printed_prepare_face(&db, plain), None);
        assert_eq!(copiable_values_from_face(plain, None).prepare_face, None);
    }

    /// The field is additive serialized state: absent from a snapshot without a
    /// prepare spell (byte-compatible with earlier saves), defaulted to `None`
    /// when missing, and round-tripped when present.
    #[test]
    fn copiable_prepare_face_serde_is_additive() {
        let plain = intrinsic_copiable_values(&creature_with_stored_face(None));
        let json = serde_json::to_value(&plain).expect("serialize copiable values");
        assert!(
            json.get("prepare_face").is_none(),
            "no prepare_face key without a prepare spell"
        );
        assert!(
            json.get("room_halves").is_none(),
            "reach guard: the sibling skip-when-None field is absent too"
        );
        let back: CopiableValues =
            serde_json::from_value(json).expect("a payload without the key deserializes");
        assert_eq!(back.prepare_face, None);
        assert_eq!(back, plain);

        let prepared = intrinsic_copiable_values(&creature_with_stored_face(Some(
            stored_instant_face(Some(LayoutKind::Prepare)),
        )));
        let json = serde_json::to_value(&prepared).expect("serialize copiable values");
        assert!(json.get("prepare_face").is_some());
        let back: CopiableValues =
            serde_json::from_value(json).expect("the prepare spell round-trips");
        assert_eq!(back, prepared);
    }

    /// CR 712.9: MDFC land face selection requires `LayoutKind::Modal` on the back
    /// face. When loading from the export path (card-data.json), the `layout` field
    /// in the export entry must be propagated through the layout_index so that
    /// `rehydrate_game_from_card_db` stamps the correct LayoutKind.
    #[test]
    fn rehydrate_populates_modal_dfc_layout_kind_from_export() {
        let cragcrown = test_face(
            "Cragcrown Pathway",
            "shared-mdfc-oracle-id",
            vec![CoreType::Land],
            ManaCost::default(),
        );
        let timbercrown = test_face(
            "Timbercrown Pathway",
            "shared-mdfc-oracle-id",
            vec![CoreType::Land],
            ManaCost::default(),
        );
        // Simulate an export with the `layout` field set (as oracle_gen now does).
        // Wrap each CardFace with the export-only `layout` field via JSON merge.
        let mut cragcrown_json = serde_json::to_value(&cragcrown).unwrap();
        cragcrown_json["layout"] = serde_json::json!("modal_dfc");
        let mut timbercrown_json = serde_json::to_value(&timbercrown).unwrap();
        timbercrown_json["layout"] = serde_json::json!("modal_dfc");
        let export = serde_json::json!({
            "cragcrown pathway": cragcrown_json,
            "timbercrown pathway": timbercrown_json,
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");

        let mut state = GameState::default();
        let object_id = create_object_from_card_face(
            &mut state,
            db.get_face_by_name("Cragcrown Pathway").unwrap(),
            PlayerId(0),
        );

        rehydrate_game_from_card_db(&mut state, &db);

        let obj = state.objects.get(&object_id).unwrap();
        let back_face = obj
            .back_face
            .as_ref()
            .expect("rehydrate should attach the MDFC back face");
        assert_eq!(back_face.name, "Timbercrown Pathway");
        assert_eq!(
            back_face.layout_kind,
            Some(LayoutKind::Modal),
            "CR 712.9: MDFC back face must have LayoutKind::Modal for face choice prompt"
        );
    }

    #[test]
    fn rehydrate_populates_adventure_back_face_from_export_db() {
        let giant = test_face(
            "Bonecrusher Giant",
            "shared-adventure-oracle-id",
            vec![CoreType::Creature],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 2,
            },
        );
        let stomp = test_face(
            "Stomp",
            "shared-adventure-oracle-id",
            vec![CoreType::Instant],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            },
        );
        let mut giant_json = serde_json::to_value(&giant).unwrap();
        giant_json["layout"] = serde_json::json!("adventure");
        let mut stomp_json = serde_json::to_value(&stomp).unwrap();
        stomp_json["layout"] = serde_json::json!("adventure");
        let export = serde_json::json!({
            "bonecrusher giant": giant_json,
            "stomp": stomp_json,
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");

        let mut state = GameState::default();
        let object_id = create_object_from_card_face(
            &mut state,
            db.get_face_by_name("Bonecrusher Giant").unwrap(),
            PlayerId(0),
        );
        let obj = state.objects.get(&object_id).unwrap();
        assert!(
            obj.back_face.is_none(),
            "precondition: deck loading starts with only the front face"
        );

        rehydrate_game_from_card_db(&mut state, &db);

        let obj = state.objects.get(&object_id).unwrap();
        let back_face = obj
            .back_face
            .as_ref()
            .expect("rehydrate should attach the adventure face");
        assert_eq!(back_face.name, "Stomp");
        assert_eq!(back_face.color, vec![ManaColor::Red]);
        assert_eq!(
            back_face.layout_kind,
            Some(LayoutKind::Adventure),
            "Adventure back face should carry LayoutKind::Adventure from export"
        );
    }

    /// CR 712.11a: Transform DFCs (Fable of the Mirror-Breaker) must hydrate
    /// `back_face` from the export so chapter-III `enter_transformed` returns
    /// work at resolution time.
    #[test]
    fn populate_back_face_attaches_transform_dfc_back_from_export() {
        let fable = test_face(
            "Fable of the Mirror-Breaker",
            "fable-oracle-id",
            vec![CoreType::Enchantment],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 2,
            },
        );
        let reflection = test_face(
            "Reflection of Kiki-Jiki",
            "fable-oracle-id",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        let mut fable_json = serde_json::to_value(&fable).unwrap();
        fable_json["layout"] = serde_json::json!("transform");
        let mut reflection_json = serde_json::to_value(&reflection).unwrap();
        reflection_json["layout"] = serde_json::json!("transform");
        let export = serde_json::json!({
            "fable of the mirror-breaker": fable_json,
            "reflection of kiki-jiki": reflection_json,
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");

        let mut state = GameState::default();
        let object_id = create_object_from_card_face(
            &mut state,
            db.get_face_by_name("Fable of the Mirror-Breaker").unwrap(),
            PlayerId(0),
        );
        let obj = state.objects.get_mut(&object_id).unwrap();
        populate_back_face_if_dfc(
            obj,
            &db,
            db.get_face_by_name("Fable of the Mirror-Breaker").unwrap(),
        );

        let back_face = obj
            .back_face
            .as_ref()
            .expect("transform DFC must hydrate back_face from export");
        assert_eq!(back_face.name, "Reflection of Kiki-Jiki");
        assert_eq!(
            back_face.layout_kind,
            Some(LayoutKind::Transform),
            "transform back face must carry LayoutKind::Transform"
        );
    }

    #[test]
    fn rehydrate_uses_hidden_prepare_face_when_back_face_name_collides() {
        let front = test_face(
            "Emeritus of Truce",
            "prepare-oracle-id",
            vec![CoreType::Creature],
            ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 1,
            },
        );
        let prepare_back = test_face(
            "Swords to Plowshares",
            "prepare-oracle-id",
            vec![CoreType::Sorcery],
            ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 0,
            },
        );
        let standalone = test_face(
            "Swords to Plowshares",
            "standalone-oracle-id",
            vec![CoreType::Instant],
            ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 0,
            },
        );

        let mut front_json = serde_json::to_value(&front).unwrap();
        front_json["layout"] = serde_json::json!("prepare");
        let mut prepare_back_json = serde_json::to_value(&prepare_back).unwrap();
        prepare_back_json["layout"] = serde_json::json!("prepare");
        let standalone_json = serde_json::to_value(&standalone).unwrap();
        let export = serde_json::json!({
            "emeritus of truce": front_json,
            "swords to plowshares": standalone_json,
            "swords to plowshares [prepare-oracle-id]": prepare_back_json,
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");
        assert_eq!(
            db.get_face_by_name("Swords to Plowshares")
                .unwrap()
                .scryfall_oracle_id
                .as_deref(),
            Some("standalone-oracle-id"),
            "canonical name lookup must keep the standalone card"
        );

        let mut state = GameState::default();
        let object_id = create_object_from_card_face(
            &mut state,
            db.get_face_by_name("Emeritus of Truce").unwrap(),
            PlayerId(0),
        );

        rehydrate_game_from_card_db(&mut state, &db);

        let back_face = state.objects[&object_id]
            .back_face
            .as_ref()
            .expect("rehydrate should attach the hidden prepare spell face");
        assert_eq!(back_face.name, "Swords to Plowshares");
        assert_eq!(back_face.layout_kind, Some(LayoutKind::Prepare));
    }

    #[test]
    fn rehydrate_preserves_face_down_battlefield_public_characteristics() {
        let mut face = test_face(
            "Hidden Sorcery",
            "face-down-rehydrate-oracle-id",
            vec![CoreType::Sorcery],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 1,
            },
        );
        face.keywords.push(Keyword::Sneak(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        }));
        let export = serde_json::json!({
            "hidden sorcery": serde_json::to_value(&face).unwrap(),
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");

        let mut state = GameState::default();
        let object_id = create_object_from_card_face(
            &mut state,
            db.get_face_by_name("Hidden Sorcery").unwrap(),
            PlayerId(0),
        );
        state.battlefield.push_back(object_id);
        {
            let obj = state.objects.get_mut(&object_id).unwrap();
            obj.zone = Zone::Battlefield;
            obj.face_down = true;
            obj.back_face = Some(snapshot_object_face(obj));
        }

        rehydrate_game_from_card_db(&mut state, &db);

        let obj = state.objects.get(&object_id).unwrap();
        assert!(obj.face_down);
        assert_eq!(obj.name, "");
        assert_eq!(obj.card_types.core_types, vec![CoreType::Creature]);
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
        assert!(obj.keywords.is_empty());
        assert!(obj.abilities.is_empty());

        let hidden_face = obj
            .back_face
            .as_ref()
            .expect("face-down permanent should keep hidden original face");
        assert_eq!(hidden_face.name, "Hidden Sorcery");
        assert_eq!(hidden_face.card_types.core_types, vec![CoreType::Sorcery]);
        assert_eq!(hidden_face.keywords.len(), 1);

        state.active_player = PlayerId(1);
        assert!(
            crate::game::combat::get_valid_blocker_ids(&state).contains(&object_id),
            "rehydrated face-down battlefield permanents must be legal blocker candidates"
        );
    }

    #[test]
    fn cast_prohibition_restore_prototype_refresh_excludes_token_face_down_and_missing_faces() {
        let mut face = test_face(
            "Form isolation",
            "form-isolation",
            vec![CoreType::Creature],
            ManaCost::Cost {
                generic: 7,
                shards: vec![],
            },
        );
        face.power = Some(PtValue::Fixed(4));
        face.toughness = Some(PtValue::Fixed(3));
        let db =
            CardDatabase::from_json_str(&serde_json::json!({ "form isolation": face }).to_string())
                .unwrap();
        let form = PrototypeFormState {
            mana_cost: ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            },
            power: 2,
            toughness: 1,
            colors: vec![ManaColor::Blue],
        };
        let mut state = GameState::new_two_player(42);
        let mut ids = Vec::new();
        for _ in 0..6 {
            ids.push(create_object_from_card_face(
                &mut state,
                db.get_face_by_name("Form isolation").unwrap(),
                PlayerId(0),
            ));
        }
        let [ordinary, token, face_down, missing_ref, missing_face, expired] = ids.as_slice()
        else {
            unreachable!()
        };
        for id in &ids {
            let object = state.objects.get_mut(id).unwrap();
            object.prototype_form = Some(form.clone());
            object.name = "stale display".to_string();
            object.set_power(Some(77));
        }
        // CR 719.3b: the ordinary positive is a permanent inside the form's
        // lifetime; `expired` stays in the library, outside it (CR 719.4).
        state.objects.get_mut(ordinary).unwrap().zone = Zone::Battlefield;
        {
            let object = state.objects.get_mut(token).unwrap();
            object.is_token = true;
            object.zone = Zone::Battlefield;
            object.base_printed_ref = None;
            object.set_power(Some(6));
            object.set_toughness(Some(8));
        }
        {
            let object = state.objects.get_mut(face_down).unwrap();
            object.zone = Zone::Battlefield;
            object.face_down = true;
            object.back_face = Some(snapshot_object_face(object));
        }
        state.objects.get_mut(missing_ref).unwrap().printed_ref = None;
        state
            .objects
            .get_mut(missing_face)
            .unwrap()
            .printed_ref
            .as_mut()
            .unwrap()
            .oracle_id = "missing-face".to_string();
        // Bounded branch isolation before the existing finalizer: saved markers
        // on tokens/face-down objects deliberately distinguish exclusion from
        // this new ordinary-refresh batch. Public valid-form lifecycles are
        // covered independently through Raw/Trusted and Immediate/Defer.
        rehydrate_game_from_card_db_with_finalization(
            &mut state,
            &db,
            CardDbRehydrationFinalization::Defer,
        );
        assert_eq!(state.objects[ordinary].name, "Form isolation");
        assert_eq!(
            (
                state.objects[ordinary].power(Reader::Outside),
                state.objects[ordinary].toughness(Reader::Outside)
            ),
            (Some(2), Some(1))
        );
        assert_eq!(state.objects[ordinary].mana_cost, form.mana_cost);
        assert_eq!(state.objects[ordinary].color, form.colors);
        assert_eq!(
            state.objects[ordinary].copiable_base_power(Reader::Outside),
            Some(4)
        );
        assert_eq!(state.objects[ordinary].prototype_form, Some(form.clone()));
        // CR 719.4: outside the stack and battlefield the refreshed card keeps
        // only its normal characteristics, and the expired form is dropped.
        assert_eq!(
            state.objects[expired].name, "Form isolation",
            "expired-form card really refreshed"
        );
        assert_eq!(
            (
                state.objects[expired].power(Reader::Outside),
                state.objects[expired].toughness(Reader::Outside)
            ),
            (Some(4), Some(3))
        );
        assert_eq!(
            state.objects[expired].mana_cost,
            ManaCost::Cost {
                generic: 7,
                shards: vec![],
            }
        );
        assert!(state.objects[expired].color.is_empty());
        assert_eq!(state.objects[expired].prototype_form, None);
        assert_eq!(
            (
                state.objects[token].power(Reader::Outside),
                state.objects[token].toughness(Reader::Outside)
            ),
            (Some(6), Some(8))
        );
        assert_eq!(state.objects[token].name, "stale display");
        assert_eq!(
            state.objects[token].base_printed_ref,
            state.objects[token].printed_ref
        );
        assert!(
            state.objects[token].base_printed_ref.is_some(),
            "token display refresh really executed"
        );
        assert_eq!(
            (
                state.objects[face_down].power(Reader::Outside),
                state.objects[face_down].toughness(Reader::Outside)
            ),
            (Some(2), Some(2))
        );
        assert_eq!(
            state.objects[face_down].back_face.as_ref().unwrap().name,
            "Form isolation",
            "hidden printed face really refreshed"
        );
        for id in [missing_ref, missing_face] {
            assert_eq!(state.objects[id].name, "stale display");
            assert_eq!(state.objects[id].power(Reader::Outside), Some(77));
        }
    }

    #[test]
    fn cast_prohibition_restore_two_sources_and_actual_resolution_carrier_transfer() {
        let face = test_face(
            "Paired source",
            "paired-source",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        let db =
            CardDatabase::from_json_str(&serde_json::json!({ "paired source": face }).to_string())
                .unwrap();
        let canonical = StaticDefinition::new(StaticMode::CantBeCountered);
        let is_cast_prohibition = |definition: &StaticDefinition| {
            let mut normalized = definition.clone();
            normalized.origin = crate::types::ability::DefinitionOrigin::Characteristic;
            normalized == canonical
        };
        let mut state = GameState::new_two_player(42);
        let mut ids = Vec::new();
        // Bounded identity fixture: no printed paused-Proxy ability is claimed.
        // Each independent current object has its own matching Spell entry.
        for _ in 0..2 {
            let id = create_object_from_card_face(
                &mut state,
                db.get_face_by_name("Paired source").unwrap(),
                PlayerId(0),
            );
            super::super::zones::remove_from_zone(&mut state, id, Zone::Library, PlayerId(0));
            let object = state.objects.get_mut(&id).unwrap();
            object.zone = Zone::Stack;
            object.name = "stale display".to_string();
            object.static_definitions.push(canonical.clone());
            state.stack.push_back(crate::types::game_state::StackEntry {
                id,
                source_id: id,
                controller: PlayerId(0),
                kind: StackEntryKind::Spell {
                    card_id: object.card_id,
                    ability: None,
                    casting_variant: crate::types::game_state::CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
            ids.push(id);
        }
        let parked = state.stack.pop_back().unwrap();
        super::super::stack::begin_resolving_stack_entry(&mut state, parked, None)
            .expect("one actual resolution carrier transfer");
        for _ in 0..2 {
            rehydrate_game_from_card_db_with_finalization(
                &mut state,
                &db,
                CardDbRehydrationFinalization::Defer,
            );
            for id in &ids {
                assert_eq!(state.objects[id].name, "Paired source");
                assert_eq!(
                    state.objects[id]
                        .static_definitions
                        .iter_all()
                        .filter(|definition| is_cast_prohibition(definition))
                        .count(),
                    1
                );
                assert!(!state.objects[id]
                    .base_static_definitions
                    .contains(&canonical));
            }
        }
        // A valid other source must not authorize a cross-wired carrier.
        state.resolving_stack_entry.as_mut().unwrap().source_id = ids[0];
        rehydrate_game_from_card_db_with_finalization(
            &mut state,
            &db,
            CardDbRehydrationFinalization::Defer,
        );
        assert_eq!(
            state.objects[&ids[0]]
                .static_definitions
                .iter_all()
                .filter(|definition| is_cast_prohibition(definition))
                .count(),
            1
        );
        assert!(!state.objects[&ids[1]]
            .static_definitions
            .iter_all()
            .any(is_cast_prohibition));
        assert_eq!(state.objects[&ids[1]].name, "Paired source");
    }

    /// CR 112.1 + CR 601.2a + CR 611.2c: an announced spell still sitting in
    /// its origin graveyard keeps Cavern's cast-bound prohibition across a
    /// card-database rehydration, while the same rehydration drops it once no
    /// pending cast owns the object.
    #[test]
    fn cast_prohibition_restore_pending_origin_zone_spell_keeps_cast_bound_prohibition() {
        let face = test_face(
            "Pending source",
            "pending-source",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        let db =
            CardDatabase::from_json_str(&serde_json::json!({ "pending source": face }).to_string())
                .unwrap();
        let mut state = GameState::new_two_player(42);
        let id = create_object_from_card_face(
            &mut state,
            db.get_face_by_name("Pending source").unwrap(),
            PlayerId(0),
        );
        let announcement = state.mint_spell_announcement();
        super::super::zones::remove_from_zone(&mut state, id, Zone::Library, PlayerId(0));
        let card_id = state.objects[&id].card_id;
        {
            let object = state.objects.get_mut(&id).unwrap();
            object.zone = Zone::Graveyard;
            object.name = "stale display".to_string();
            object.spell_announcement = Some(announcement);
            object
                .static_definitions
                .push(StaticDefinition::new(StaticMode::CantBeCountered).resolution_installed());
        }
        state.players[0].graveyard.push_back(id);
        state.stack.push_back(crate::types::game_state::StackEntry {
            id,
            source_id: id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id,
                ability: None,
                casting_variant: crate::types::game_state::CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let pending = crate::types::game_state::PendingCast::new(
            id,
            card_id,
            ResolvedAbility::new(Effect::NoOp, vec![], id, PlayerId(0)),
            ManaCost::NoCost,
        );
        state.waiting_for = crate::types::game_state::WaitingFor::PayCost {
            player: PlayerId(0),
            kind: crate::types::game_state::PayCostKind::Discard,
            choices: Vec::new(),
            count: 0,
            min_count: 0,
            resume: crate::types::game_state::CostResume::Spell {
                spell: Box::new(pending),
            },
        };

        let assert_cast_prohibition_count = |state: &GameState, expected: usize| {
            let object = &state.objects[&id];
            let prohibitions: Vec<_> = object
                .static_definitions
                .iter_all()
                .filter(|definition| definition.mode == StaticMode::CantBeCountered)
                .collect();
            assert_eq!(prohibitions.len(), expected);
            assert!(prohibitions
                .iter()
                .all(|definition| definition.is_resolution_installed()));
            assert!(!object
                .base_static_definitions
                .iter()
                .any(|definition| definition.mode == StaticMode::CantBeCountered));
        };

        for _ in 0..2 {
            rehydrate_game_from_card_db_with_finalization(
                &mut state,
                &db,
                CardDbRehydrationFinalization::Defer,
            );
            assert_eq!(state.objects[&id].name, "Pending source");
            assert_eq!(state.objects[&id].zone, Zone::Graveyard);
            assert_cast_prohibition_count(&state, 1);
        }

        // Production clears the announcement and stack entry when the cast
        // ends; the released object no longer owns a pending cast.
        state.waiting_for = crate::types::game_state::WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.stack.clear();
        state.objects.get_mut(&id).unwrap().spell_announcement = None;
        rehydrate_game_from_card_db_with_finalization(
            &mut state,
            &db,
            CardDbRehydrationFinalization::Defer,
        );
        assert_cast_prohibition_count(&state, 0);
    }

    fn test_class_face(name: &str, oracle_id: &str) -> CardFace {
        let mut face = test_face(
            name,
            oracle_id,
            vec![CoreType::Enchantment],
            ManaCost::default(),
        );
        face.card_type.subtypes.push("Class".to_string());
        face
    }

    /// CR 717.2b: "A Class retains its level even if it stops being a Class."
    /// Once a Class has advanced past level 1, that level must persist for as
    /// long as the permanent stays on the battlefield. `rehydrate_game_from_card_db`
    /// must not stomp the runtime level back to 1 when refreshing card-face
    /// characteristics on state load / multiplayer state-sync.
    #[test]
    fn rehydrate_preserves_advanced_class_level() {
        let face = test_class_face("Test Class", "test-class-oracle-id");
        let mut face_json = serde_json::to_value(&face).unwrap();
        face_json["layout"] = serde_json::json!("class");
        let export = serde_json::json!({
            "test class": face_json,
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");

        let mut state = GameState::default();
        let object_id = create_object_from_card_face(
            &mut state,
            db.get_face_by_name("Test Class").unwrap(),
            PlayerId(0),
        );

        // Precondition: first-time face application seeded class_level=1.
        assert_eq!(
            state.objects.get(&object_id).unwrap().class_level,
            Some(1),
            "first-time face application should seed CR 717.3 level 1"
        );

        // Simulate the Class advancing to level 3 (e.g. via SetClassLevel).
        state.objects.get_mut(&object_id).unwrap().class_level = Some(3);

        // Rehydration must not reset the runtime level.
        rehydrate_game_from_card_db(&mut state, &db);

        assert_eq!(
            state.objects.get(&object_id).unwrap().class_level,
            Some(3),
            "CR 717.2b: rehydration must preserve the advanced level"
        );
    }

    /// CR 306.5c: Rehydration must preserve live loyalty counters on battlefield
    /// planeswalkers (Daretti, Scrap Savant regression).
    #[test]
    fn rehydrate_preserves_planeswalker_loyalty_counters() {
        let mut face = test_face(
            "Daretti, Scrap Savant",
            "daretti-scrap-savant-oracle-id",
            vec![CoreType::Planeswalker],
            ManaCost::default(),
        );
        face.loyalty = Some("3".to_string());
        let export = serde_json::json!({
            "daretti, scrap savant": serde_json::to_value(&face).unwrap(),
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");

        let mut state = GameState::new_two_player(42);
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Daretti, Scrap Savant".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&pw_id).unwrap();
            obj.card_types.core_types.push(CoreType::Planeswalker);
            obj.base_loyalty = Some(3);
            obj.set_loyalty(Some(1));
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Loyalty, 1);
            obj.base_characteristics_initialized = true;
            obj.printed_ref = printed_ref_from_face(&face);
            obj.base_printed_ref = obj.printed_ref.clone();
        }

        rehydrate_game_from_card_db(&mut state, &db);

        assert_eq!(
            state.objects.get(&pw_id).unwrap().loyalty(Reader::Outside),
            Some(1),
            "rehydration must not reset loyalty to printed base when counters differ"
        );
        assert_eq!(
            state
                .objects
                .get(&pw_id)
                .unwrap()
                .counters(Reader::Outside)
                .get(&CounterType::Loyalty),
            Some(&1)
        );
    }

    /// CR 310.4c: Rehydration must preserve live defense counters on battlefield
    /// battles, matching the planeswalker loyalty path.
    #[test]
    fn rehydrate_preserves_battle_defense_counters() {
        let mut face = test_face(
            "Invasion of Testoria",
            "invasion-of-testoria-oracle-id",
            vec![CoreType::Battle],
            ManaCost::default(),
        );
        face.defense = Some("5".to_string());
        let export = serde_json::json!({
            "invasion of testoria": serde_json::to_value(&face).unwrap(),
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");

        let mut state = GameState::new_two_player(42);
        let battle_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Invasion of Testoria".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&battle_id).unwrap();
            obj.card_types.core_types.push(CoreType::Battle);
            obj.base_defense = Some(5);
            obj.set_defense(Some(2));
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Defense, 2);
            obj.base_characteristics_initialized = true;
            obj.printed_ref = printed_ref_from_face(&face);
            obj.base_printed_ref = obj.printed_ref.clone();
        }

        rehydrate_game_from_card_db(&mut state, &db);

        assert_eq!(
            state
                .objects
                .get(&battle_id)
                .unwrap()
                .defense(Reader::Outside),
            Some(2),
            "rehydration must not reset defense to printed base when counters differ"
        );
        assert_eq!(
            state
                .objects
                .get(&battle_id)
                .unwrap()
                .counters(Reader::Outside)
                .get(&CounterType::Defense),
            Some(&2)
        );
    }

    /// CR 717.3: A fresh Class entering the battlefield seeds at level 1. The
    /// `was_initialized` gate must not block first-time application.
    #[test]
    fn first_time_face_application_seeds_class_level_one() {
        let face = test_class_face("Fresh Class", "fresh-class-oracle-id");

        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Fresh Class".to_string(),
            Zone::Battlefield,
        );
        // Precondition: a fresh GameObject has not been initialized.
        assert!(!obj.base_characteristics_initialized);
        assert_eq!(obj.class_level, None);

        apply_card_face_to_object(&mut obj, &face);

        assert_eq!(
            obj.class_level,
            Some(1),
            "CR 717.3: first-time face application of a Class must seed level 1"
        );
        assert!(
            obj.base_characteristics_initialized,
            "first-time application must mark the object initialized"
        );
    }

    // -----------------------------------------------------------------------
    // Conjure registry scoping tests
    // -----------------------------------------------------------------------

    /// Build a `CardDatabase` from in-memory faces via the export JSON path so
    /// `get_face_by_name` / `get_face_by_printed_ref` resolve exactly as in
    /// production. Each face must carry a distinct oracle id.
    fn db_from_faces(faces: &[CardFace]) -> CardDatabase {
        let mut map = serde_json::Map::new();
        for face in faces {
            map.insert(
                face.name.to_lowercase(),
                serde_json::to_value(face).unwrap(),
            );
        }
        let json = serde_json::Value::Object(map).to_string();
        CardDatabase::from_json_str(&json).expect("export db should parse")
    }

    /// CR 707.2 + CR 709.5: an unread copied trigger is replaced by the printed one and stays in
    /// its half of a Room. One that this version can't read either is left alone.
    ///
    /// Ritual Chamber ("When you unlock this door, create a 6/6 black Demon creature token with
    /// flying.") is the right half of Unholy Annex // Ritual Chamber. The unread input is
    /// synthetic: this version reads the trigger, so its effect is taken out by hand to stand for
    /// a save whose version could not read it. The door is the one that the Room gives its right
    /// half.
    #[test]
    fn rereading_a_copied_trigger_keeps_its_room_door() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::game::scenario_db::GameScenarioDbExt;

        let cards = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        let room = scenario.add_real_card(P0, "Unholy Annex", Zone::Battlefield, cards);
        rehydrate_game_from_card_db(&mut scenario.state, cards);
        let values = crate::game::layers::compute_current_copiable_values(&scenario.state, room)
            .expect("a permanent");
        let mut face = cards
            .get_face_by_name("Ritual Chamber")
            .expect("integration card fixture")
            .clone();
        let (trigger, origin) = values
            .trigger_definitions
            .iter()
            .zip(values.trigger_printed_origins.iter())
            .find(|(trigger, _)| trigger.description == face.triggers[0].description)
            .expect("the Room has both halves' triggers");
        assert_eq!(
            trigger.room_door,
            Some(crate::game::game_object::RoomDoor::Right)
        );
        assert_eq!(
            face.triggers[0].room_door, None,
            "no printed trigger says it"
        );
        let origin = [origin.clone()];

        let unread = |trigger: &TriggerDefinition| {
            let mut unread = trigger.clone();
            *unread.execute.as_mut().expect("it creates a token").effect =
                Effect::unimplemented("create", "a 6/6 black Demon creature token with flying");
            unread
        };
        let copied = [unread(trigger)];

        let db = db_from_faces(std::slice::from_ref(&face));
        let reread = reread_copied_triggers(&copied, &origin, &db).expect("it is read now");
        assert_eq!(*reread, std::slice::from_ref(trigger));
        assert!(reread_copied_triggers(&reread, &origin, &db).is_none());

        face.triggers = vec![unread(&face.triggers[0])];
        assert!(reread_copied_triggers(&copied, &origin, &db_from_faces(&[face])).is_none());
    }

    #[test]
    fn meld_pair_registry_equals_the_every_face_walk_on_the_committed_fixture() {
        let db = crate::test_support::shared_card_db();
        let expected = meld_pairs_from_faces(db, db.face_iter().map(|(_, face)| face));
        assert!(!expected.is_empty());
        assert_eq!(build_meld_pair_registry(db), expected);
    }

    #[test]
    fn hydrating_a_lazily_loaded_fixture_types_only_the_games_cards_and_meld_cards() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::test_support::load_fixture;

        let db = load_fixture();
        let mut scenario = GameScenario::new();
        scenario.add_real_card(P0, "Well of Lost Dreams", Zone::Battlefield, &db);
        scenario.add_real_card(P0, "Plains", Zone::Library, &db);
        let game_faces = db.face_index.typed_face_count();

        rehydrate_game_from_card_db(&mut scenario.state, &db);

        let meld_faces: std::collections::HashSet<&String> = db
            .layout_index
            .iter()
            .filter(|(_, kind)| **kind == LayoutKind::Meld)
            .flat_map(|(oracle_id, _)| &db.oracle_id_index[oracle_id])
            .collect();
        assert!(!scenario.state.meld_pair_registry.is_empty());
        assert_eq!(scenario.state.all_card_names.len(), db.card_names().len());
        assert!(
            std::sync::Arc::ptr_eq(&scenario.state.all_card_names, &db.card_names()),
            "the game shares the database's card-name allocation"
        );
        assert_eq!(
            db.face_index.typed_face_count(),
            game_faces + meld_faces.len()
        );
    }

    /// CR 701.42b + CR 713.1: the production JSON loader's layout metadata,
    /// not arbitrary effect text, is the authority for canonical meld pairs.
    #[test]
    fn real_card_database_builds_only_canonical_meld_pair_registry_entries() {
        let source_name = "Registry Meld Source";
        let partner_name = "Registry Meld Partner";
        let result_name = "Registry Meld Result";
        let forged_result_name = "Ordinary Forged Result";
        let cross_pair_result_name = "Other Pair Meld Result";
        let mut source = test_face(
            source_name,
            "registry-meld-source-oracle",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        for result in [result_name, forged_result_name, cross_pair_result_name] {
            source.abilities.push(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Meld {
                    source: source_name.to_string(),
                    partner: partner_name.to_string(),
                    result: result.to_string(),
                    source_filter: TargetFilter::SelfRef,
                    partner_filter: TargetFilter::Any,
                    entry: crate::types::ability::PermanentEntryMode::Normal,
                },
            ));
        }
        let partner = test_face(
            partner_name,
            "registry-meld-partner-oracle",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        let result_for_source = test_face(
            result_name,
            "registry-meld-source-oracle",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        let result_for_partner = test_face(
            result_name,
            "registry-meld-partner-oracle",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        let other_front = test_face(
            "Other Pair Meld Front",
            "other-pair-meld-oracle",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        let cross_pair_result = test_face(
            cross_pair_result_name,
            "other-pair-meld-oracle",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        let forged = test_face(
            forged_result_name,
            "ordinary-forged-result-oracle",
            vec![CoreType::Creature],
            ManaCost::default(),
        );

        let mut export = serde_json::Map::new();
        for (key, face, layout) in [
            (source.name.to_lowercase(), &source, "meld"),
            (
                result_for_source.name.to_lowercase(),
                &result_for_source,
                "meld",
            ),
            (partner.name.to_lowercase(), &partner, "meld"),
            (
                "hidden partner meld result".to_string(),
                &result_for_partner,
                "meld",
            ),
            (other_front.name.to_lowercase(), &other_front, "meld"),
            (
                cross_pair_result.name.to_lowercase(),
                &cross_pair_result,
                "meld",
            ),
            (forged.name.to_lowercase(), &forged, "normal"),
        ] {
            let mut json = serde_json::to_value(face).unwrap();
            json["layout"] = serde_json::json!(layout);
            export.insert(key, json);
        }
        let db = CardDatabase::from_json_str(&serde_json::Value::Object(export).to_string())
            .expect("production CardDatabase export should parse");

        let registry = build_meld_pair_registry(&db);
        let key = meld_pair_key(source_name, partner_name);
        assert_eq!(registry.len(), 1, "non-meld result faces are rejected");
        assert_eq!(
            registry.get(&key),
            Some(&MeldPairRecord {
                source: source_name.to_string(),
                partner: partner_name.to_string(),
                result: result_name.to_string(),
            })
        );

        let mut state = GameState::new_two_player(42);
        rehydrate_game_from_card_db(&mut state, &db);
        assert_eq!(state.meld_pair_registry.as_ref(), &registry);
    }

    /// CR 701.42b + CR 713.1: MTGJSON publishes a meld pair as three single-face
    /// groups (two fronts, one shared combined back). Loaded through the real
    /// parser, that shape must still yield the canonical pair — this is the
    /// production data shape, not a hand-built `meld` layout fixture.
    #[test]
    fn mtgjson_meld_shape_builds_canonical_meld_pair_registry_entry() {
        let face =
            |name: &str, face_name: &str, side: &str, oracle: &str, fields: serde_json::Value| {
                let mut json = serde_json::json!({
                    "name": name,
                    "faceName": face_name,
                    "side": side,
                    "layout": "meld",
                    "colors": ["W"],
                    "colorIdentity": ["W"],
                    "types": ["Creature"],
                    "subtypes": ["Angel", "Horror"],
                    "supertypes": ["Legendary"],
                    "type": "Legendary Creature — Angel Horror",
                    "identifiers": { "scryfallOracleId": oracle }
                });
                json.as_object_mut()
                    .unwrap()
                    .extend(fields.as_object().unwrap().clone());
                json
            };
        let atomic = serde_json::json!({ "data": {
            "Gisela, the Broken Blade // Brisela, Voice of Nightmares": [face(
                "Gisela, the Broken Blade // Brisela, Voice of Nightmares",
                "Gisela, the Broken Blade",
                "a",
                "gisela-oracle",
                serde_json::json!({
                    "manaCost": "{2}{W}{W}",
                    "manaValue": 4.0,
                    "power": "4",
                    "toughness": "3",
                    "text": "Flying, first strike, lifelink\nAt the beginning of your end step, if you both own and control Gisela and a creature named Bruna, the Fading Light, exile them, then meld them into Brisela, Voice of Nightmares."
                }),
            )],
            "Bruna, the Fading Light // Brisela, Voice of Nightmares": [face(
                "Bruna, the Fading Light // Brisela, Voice of Nightmares",
                "Bruna, the Fading Light",
                "a",
                "bruna-oracle",
                serde_json::json!({
                    "manaCost": "{5}{W}{W}",
                    "manaValue": 7.0,
                    "power": "5",
                    "toughness": "7",
                    "text": "When you cast this spell, you may return target Angel or Human creature card from your graveyard to the battlefield.\nFlying, vigilance\n(Melds with Gisela, the Broken Blade.)"
                }),
            )],
            "Brisela, Voice of Nightmares": [face(
                "Brisela, Voice of Nightmares",
                "Brisela, Voice of Nightmares",
                "b",
                "brisela-oracle",
                serde_json::json!({
                    "manaValue": 0.0,
                    "power": "9",
                    "toughness": "10",
                    "subtypes": ["Eldrazi", "Angel"],
                    "type": "Legendary Creature — Eldrazi Angel",
                    "text": "Flying, first strike, vigilance, lifelink\nYour opponents can't cast spells with mana value 3 or less."
                }),
            )],
        }});
        let mut file = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut file, atomic.to_string().as_bytes()).unwrap();
        let db = CardDatabase::from_mtgjson(file.path()).expect("MTGJSON meld shape loads");

        let key = meld_pair_key("Gisela, the Broken Blade", "Bruna, the Fading Light");
        assert_eq!(
            build_meld_pair_registry(&db).get(&key),
            Some(&MeldPairRecord {
                source: "Gisela, the Broken Blade".to_string(),
                partner: "Bruna, the Fading Light".to_string(),
                result: "Brisela, Voice of Nightmares".to_string(),
            })
        );
    }

    fn conjure_ability(target_name: &str, destination: Zone) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Conjure {
                cards: vec![ConjureCard {
                    source: ConjureSource::Named {
                        name: target_name.to_string(),
                    },
                    count: QuantityExpr::Fixed { value: 1 },
                }],
                destination,
                tapped: false,
                library_position: None,
                library_players: None,
            },
        )
    }

    fn deck_entry(card: CardFace) -> DeckEntry {
        DeckEntry { card, count: 1 }
    }

    #[test]
    fn registry_scopes_to_reachable_conjure_targets_not_full_db() {
        // The seed deck card conjures exactly one target. The database also
        // holds many unrelated faces that must NOT enter the registry.
        let mut conjurer = test_face(
            "Conjurer Source",
            "oracle-conjurer",
            vec![CoreType::Sorcery],
            ManaCost::default(),
        );
        conjurer
            .abilities
            .push(conjure_ability("Conjured Spirit", Zone::Battlefield));

        let target = test_face(
            "Conjured Spirit",
            "oracle-spirit",
            vec![CoreType::Creature],
            ManaCost::default(),
        );

        // Unrelated noise that should be excluded by scoping.
        let noise_a = test_face(
            "Noise A",
            "oracle-noise-a",
            vec![CoreType::Land],
            ManaCost::default(),
        );
        let noise_b = test_face(
            "Noise B",
            "oracle-noise-b",
            vec![CoreType::Instant],
            ManaCost::default(),
        );

        let db = db_from_faces(&[conjurer.clone(), target.clone(), noise_a, noise_b]);

        let mut state = GameState {
            format_config: FormatConfig::historic(),
            ..Default::default()
        };
        create_object_from_card_face(&mut state, &conjurer, PlayerId(0));

        rehydrate_game_from_card_db(&mut state, &db);

        assert_eq!(
            state.card_face_registry.len(),
            1,
            "registry must hold only the reachable conjure target, not the full db"
        );
        assert!(
            state.card_face_registry.contains_key("conjured spirit"),
            "the conjure target must be present, keyed lowercase"
        );
    }

    #[test]
    fn registry_empty_when_no_conjure_cards() {
        let vanilla = test_face(
            "Vanilla Bear",
            "oracle-vanilla",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        let db = db_from_faces(std::slice::from_ref(&vanilla));

        let mut state = GameState {
            format_config: FormatConfig::historic(),
            ..Default::default()
        };
        create_object_from_card_face(&mut state, &vanilla, PlayerId(0));

        rehydrate_game_from_card_db(&mut state, &db);

        assert!(
            state.card_face_registry.is_empty(),
            "non-conjure decks must produce an empty registry (no allocation spike)"
        );
    }

    #[test]
    fn registry_keys_mixed_case_conjure_target_lowercase() {
        // B3: a conjure target whose printed name has capitals must be keyed by
        // its lowercased form so the handler's `name.to_lowercase()` lookup hits.
        let mut conjurer = test_face(
            "Mixed Case Conjurer",
            "oracle-mixed-conjurer",
            vec![CoreType::Sorcery],
            ManaCost::default(),
        );
        conjurer
            .abilities
            .push(conjure_ability("Aetherflux Reservoir", Zone::Battlefield));

        let target = test_face(
            "Aetherflux Reservoir",
            "oracle-aetherflux",
            vec![CoreType::Artifact],
            ManaCost::default(),
        );

        let db = db_from_faces(&[conjurer.clone(), target.clone()]);

        let mut state = GameState {
            format_config: FormatConfig::historic(),
            ..Default::default()
        };
        create_object_from_card_face(&mut state, &conjurer, PlayerId(0));

        rehydrate_game_from_card_db(&mut state, &db);

        // Mirror the conjure handler's lookup (game/effects/conjure.rs).
        let resolved = state
            .card_face_registry
            .get(&"Aetherflux Reservoir".to_lowercase());
        assert!(
            resolved.is_some(),
            "mixed-case conjure target must resolve via lowercased key"
        );
        assert_eq!(resolved.unwrap().name, "Aetherflux Reservoir");
    }

    #[test]
    fn registry_follows_transitive_conjure_chain() {
        // A conjures B, B conjures C → registry must contain B and C.
        let mut card_a = test_face(
            "Card A",
            "oracle-a",
            vec![CoreType::Sorcery],
            ManaCost::default(),
        );
        card_a.abilities.push(conjure_ability("Card B", Zone::Hand));

        let mut card_b = test_face(
            "Card B",
            "oracle-b",
            vec![CoreType::Sorcery],
            ManaCost::default(),
        );
        card_b.abilities.push(conjure_ability("Card C", Zone::Hand));

        let card_c = test_face(
            "Card C",
            "oracle-c",
            vec![CoreType::Creature],
            ManaCost::default(),
        );

        let db = db_from_faces(&[card_a.clone(), card_b.clone(), card_c.clone()]);

        let mut state = GameState {
            format_config: FormatConfig::historic(),
            ..Default::default()
        };
        // Seed Card A via the deck pool to also exercise the deck-pool seed path.
        state
            .deck_pools
            .push(crate::types::game_state::PlayerDeckPool {
                player: PlayerId(0),
                current_main: std::sync::Arc::new(vec![deck_entry(card_a.clone())]),
                ..Default::default()
            });

        rehydrate_game_from_card_db(&mut state, &db);

        assert_eq!(state.card_face_registry.len(), 2);
        assert!(state.card_face_registry.contains_key("card b"));
        assert!(
            state.card_face_registry.contains_key("card c"),
            "transitive conjure (B conjures C) must be followed to fixpoint"
        );
    }

    // -----------------------------------------------------------------------
    // Format gating of the digital-only seed legs
    // -----------------------------------------------------------------------

    /// Build the registry through production rehydration from one battlefield
    /// seed face, with `format` as the only axis that moves between calls.
    fn registry_under(
        format: GameFormat,
        seed: &CardFace,
        db: &CardDatabase,
    ) -> Arc<HashMap<String, CardFace>> {
        let mut state = GameState::default();
        state.format_config.format = format;
        create_object_from_card_face(&mut state, seed, PlayerId(0));
        rehydrate_game_from_card_db(&mut state, db);
        state.card_face_registry.clone()
    }

    const MELD_RESULT: &str = "Meld Result";

    /// A front face whose meld names `MELD_RESULT` — the outside-the-game third
    /// card whose characteristics the melded permanent presents (CR 713.1b).
    fn meld_seed_face() -> CardFace {
        let mut face = test_face(
            "Meld Front",
            "oracle-meld-front",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        face.abilities.push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Meld {
                source: "Meld Front".to_string(),
                partner: "Meld Partner".to_string(),
                result: MELD_RESULT.to_string(),
                source_filter: TargetFilter::SelfRef,
                partner_filter: TargetFilter::Any,
                entry: crate::types::ability::PermanentEntryMode::Normal,
            },
        ));
        face
    }

    fn plain_face(name: &str, oracle_id: &str) -> CardFace {
        test_face(
            name,
            oracle_id,
            vec![CoreType::Creature],
            ManaCost::default(),
        )
    }

    #[test]
    fn registry_skips_conjure_targets_when_the_format_forbids_digital_only_cards() {
        let mut conjurer = plain_face("Gated Conjurer", "oracle-gated-conjurer");
        conjurer
            .abilities
            .push(conjure_ability("Conjured Spirit", Zone::Battlefield));
        let db = db_from_faces(&[
            conjurer.clone(),
            plain_face("Conjured Spirit", "oracle-spirit"),
        ]);

        // Reach guard: the open format proves this fixture reaches the seed walk,
        // so the closed format's emptiness below cannot pass vacuously.
        assert!(
            registry_under(GameFormat::Historic, &conjurer, &db).contains_key("conjured spirit"),
            "an Arena-legal pool seeds the conjure target"
        );
        assert!(
            registry_under(GameFormat::Standard, &conjurer, &db).is_empty(),
            "a pool with no digital-only card seeds no conjure target"
        );
    }

    #[test]
    fn registry_still_seeds_meld_results_when_the_format_forbids_digital_only_cards() {
        let front = meld_seed_face();
        let db = db_from_faces(&[front.clone(), plain_face(MELD_RESULT, "oracle-meld-result")]);

        for format in [GameFormat::Standard, GameFormat::Historic] {
            assert!(
                registry_under(format, &front, &db).contains_key("meld result"),
                "CR 701.42: meld is a paper keyword action, so the meld result seeds under {format:?}"
            );
        }
    }

    #[test]
    fn registry_gates_spellbook_seeds_on_the_format() {
        let mut source = plain_face("Spellbook Source", "oracle-spellbook-source");
        source.metadata.spellbook = vec!["Spellbook Card".to_string()];
        let db = db_from_faces(&[
            source.clone(),
            plain_face("Spellbook Card", "oracle-spellbook-card"),
        ]);

        assert!(
            registry_under(GameFormat::Historic, &source, &db).contains_key("spellbook card"),
            "an Arena-legal pool seeds every spellbook face"
        );
        assert!(
            registry_under(GameFormat::Standard, &source, &db).is_empty(),
            "a spellbook face is digital-only and follows the same gate"
        );
    }

    /// H1: the gate selects effects, not faces — one face carrying both legs
    /// keeps its meld result and loses its conjure target.
    #[test]
    fn registry_gate_splits_per_effect_not_per_face() {
        let mut front = meld_seed_face();
        front
            .abilities
            .push(conjure_ability("Conjured Spirit", Zone::Battlefield));
        let db = db_from_faces(&[
            front.clone(),
            plain_face(MELD_RESULT, "oracle-meld-result"),
            plain_face("Conjured Spirit", "oracle-spirit"),
        ]);

        let registry = registry_under(GameFormat::Standard, &front, &db);
        assert!(
            registry.contains_key("meld result"),
            "reach guard: the walker reached this face's ability list"
        );
        assert!(
            !registry.contains_key("conjured spirit"),
            "the digital leg on the same face is gated out"
        );
    }

    /// H2: the gate holds one hop inside the transitive closure, not only at the
    /// seed step — the member a seed-only gate would wrongly admit.
    #[test]
    fn registry_gate_applies_at_every_closure_step() {
        let front = meld_seed_face();
        let mut result = plain_face(MELD_RESULT, "oracle-meld-result");
        result
            .abilities
            .push(conjure_ability("Conjured Spirit", Zone::Battlefield));
        let db = db_from_faces(&[
            front.clone(),
            result,
            plain_face("Conjured Spirit", "oracle-spirit"),
        ]);

        let registry = registry_under(GameFormat::Standard, &front, &db);
        assert!(
            registry.contains_key("meld result"),
            "reach guard: the closure resolved and walked the meld result face"
        );
        assert!(
            !registry.contains_key("conjured spirit"),
            "a digital name reached inside the closure is gated like a seed"
        );
    }

    /// H3: a format enforcing no built-in card pool restricts nothing.
    #[test]
    fn registry_seeds_conjure_targets_when_the_format_enforces_no_pool() {
        let mut conjurer = plain_face("Gated Conjurer", "oracle-gated-conjurer");
        conjurer
            .abilities
            .push(conjure_ability("Conjured Spirit", Zone::Battlefield));
        let db = db_from_faces(&[
            conjurer.clone(),
            plain_face("Conjured Spirit", "oracle-spirit"),
        ]);

        for format in [
            GameFormat::FreeForAll,
            GameFormat::Custom(crate::types::custom_format::CustomFormatId(0)),
        ] {
            assert!(
                registry_under(format, &conjurer, &db).contains_key("conjured spirit"),
                "{format:?} enforces no card pool, so the gate stays open"
            );
        }
    }

    /// FIELD-COVERAGE: place an `Effect::Conjure` in EVERY nested ability/effect
    /// carrier and assert the walker collects all names. A future struct gaining
    /// a new `Box<AbilityDefinition>` field is NOT caught by the compiler (it is
    /// struct-field access, not a match arm) — this test is that safety net.
    #[test]
    fn walker_covers_every_nested_carrier() {
        let mut names = OutsideGameSeeds::default();

        // sub_ability / else_ability / mode_abilities on AbilityDefinition.
        let mut def = AbilityDefinition::new(AbilityKind::Spell, Effect::Investigate);
        def.sub_ability = Some(Box::new(conjure_ability("sub", Zone::Hand)));
        def.else_ability = Some(Box::new(conjure_ability("else", Zone::Hand)));
        def.mode_abilities.push(conjure_ability("mode", Zone::Hand));
        // cost: EffectCost carrying a Conjure effect.
        def.cost = Some(AbilityCost::EffectCost {
            effect: Box::new(Effect::Conjure {
                cards: vec![ConjureCard {
                    source: ConjureSource::Named {
                        name: "cost".to_string(),
                    },
                    count: QuantityExpr::Fixed { value: 1 },
                }],
                destination: Zone::Hand,
                tapped: false,
                library_position: None,
                library_players: None,
            }),
        });
        def.unless_pay = Some(UnlessPayModifier {
            kind: Default::default(),
            cost: AbilityCost::EffectCost {
                effect: Box::new(Effect::Conjure {
                    cards: vec![ConjureCard {
                        source: ConjureSource::Named {
                            name: "unless_pay_ability".to_string(),
                        },
                        count: QuantityExpr::Fixed { value: 1 },
                    }],
                    destination: Zone::Hand,
                    tapped: false,
                    library_position: None,
                    library_players: None,
                }),
            },
            payer: TargetFilter::Controller,
        });
        walk_ability_def(&def, &mut names);

        // Effect-level carriers.
        let vote = Effect::Vote {
            choices: vec!["x".into()],
            per_choice_effect: vec![Box::new(conjure_ability("vote", Zone::Hand))],
            starting_with: ControllerRef::You,
            voter_scope: VoterScope::AllPlayers,
            tally_mode: crate::types::ability::VoteTally::PerVote,
            subject: crate::types::ability::VoteSubject::Named,
            visibility: crate::types::ability::VoteVisibility::Open,
        };
        walk_effect(&vote, &mut names);

        let piles = Effect::SeparateIntoPiles {
            partition_subject: VoterScope::EachOpponent,
            separator: None,
            pile_chooser: None,
            pile_faces: None,
            object_filter: TargetFilter::Any,
            chooser: PlayerScope::Controller,
            chosen_pile_effect: Box::new(conjure_ability("piles", Zone::Hand)),
            pile_source: crate::types::ability::PileSource::Battlefield,
            unchosen_pile_effect: None,
        };
        walk_effect(&piles, &mut names);

        let reveal = Effect::RevealFromHand {
            filter: TargetFilter::Any,
            on_decline: Some(Box::new(conjure_ability("on_decline", Zone::Hand))),
        };
        walk_effect(&reveal, &mut names);

        let delayed = Effect::CreateDelayedTrigger {
            condition: DelayedTriggerCondition::AtNextPhase {
                phase: Phase::Upkeep,
            },
            effect: Box::new(conjure_ability("delayed", Zone::Hand)),
            uses_tracked_set: false,
        };
        walk_effect(&delayed, &mut names);

        // `FlipCoins` carries both branches in every run mode; walk each mode's pair.
        for (run, win, lose) in [
            (
                crate::types::ability::CoinFlipRun::single(),
                "flip_win",
                "flip_lose",
            ),
            (
                crate::types::ability::CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 2 },
                    call: Default::default(),
                },
                "flips_win",
                "flips_lose",
            ),
            (
                crate::types::ability::CoinFlipRun::UntilLoss,
                "until_loss_win",
                "until_loss_lose",
            ),
        ] {
            let flips = Effect::FlipCoins {
                flips: run,
                win_effect: Some(Box::new(conjure_ability(win, Zone::Hand))),
                lose_effect: Some(Box::new(conjure_ability(lose, Zone::Hand))),
                flipper: crate::types::ability::TargetFilter::Controller,
            };
            walk_effect(&flips, &mut names);
        }

        let contest = Effect::ExileTopCardContest {
            winner_effect: Box::new(conjure_ability("contest_winner", Zone::Hand)),
        };
        walk_effect(&contest, &mut names);

        let roll = Effect::RollDie {
            count: QuantityExpr::Fixed { value: 1 },
            sides: 6,
            results: vec![DieResultBranch {
                min: 1,
                max: 6,
                effect: Box::new(conjure_ability("roll", Zone::Hand)),
            }],
            modifier: None,
        };
        walk_effect(&roll, &mut names);

        let choose_one = Effect::ChooseOneOf {
            chooser: PlayerFilter::Controller,
            branches: vec![conjure_ability("choose_one", Zone::Hand)],
            kind: ChooseOneOfKind::Ordinary,
        };
        walk_effect(&choose_one, &mut names);

        // GenericEffect applies static abilities at resolution; descend into the
        // granted definitions.
        let mut generic_static = StaticDefinition::new(StaticMode::Continuous);
        generic_static
            .modifications
            .push(ContinuousModification::GrantAbility {
                definition: Box::new(conjure_ability("generic_effect", Zone::Hand)),
            });
        let generic = Effect::GenericEffect {
            static_abilities: vec![generic_static],
            duration: None,
            target: None,
            end_cost: None,
        };
        walk_effect(&generic, &mut names);

        // AddTargetReplacement carries a nested ReplacementDefinition that may conjure.
        let mut atr_replacement = ReplacementDefinition::new(ReplacementEvent::ChangeZone);
        atr_replacement.execute = Some(Box::new(conjure_ability(
            "add_target_replacement",
            Zone::Hand,
        )));
        let add_target_repl = Effect::AddTargetReplacement {
            replacement: Box::new(atr_replacement),
            target: TargetFilter::Any.into(),
        };
        walk_effect(&add_target_repl, &mut names);

        // Token can grant static abilities that conjure.
        let mut token_static = StaticDefinition::new(StaticMode::Continuous);
        token_static
            .modifications
            .push(ContinuousModification::GrantAbility {
                definition: Box::new(conjure_ability("token_static", Zone::Hand)),
            });
        let token = Effect::Token {
            attack_requirement: None,
            enters_blocking: None,
            name: "T".to_string(),
            power: PtValue::Fixed(1),
            toughness: PtValue::Fixed(1),
            types: vec!["Creature".to_string()],
            colors: vec![],
            keywords: vec![],
            tapped: false,
            count: QuantityExpr::Fixed { value: 1 },
            owner: TargetFilter::Controller,
            attach_to: None,
            enters_attacking: false,
            attack_destination: crate::types::ability::TokenAttackDestination::ControllerChooses,
            supertypes: vec![],
            static_abilities: vec![token_static],
            enter_with_counters: vec![],
            additional_members: Vec::new(),
        };
        walk_effect(&token, &mut names);

        // Emblem hosts static + triggered abilities that conjure.
        let mut emblem_static = StaticDefinition::new(StaticMode::Continuous);
        emblem_static
            .modifications
            .push(ContinuousModification::GrantAbility {
                definition: Box::new(conjure_ability("emblem_static", Zone::Hand)),
            });
        let mut emblem_trigger = TriggerDefinition::new(TriggerMode::ChangesZone);
        emblem_trigger.execute = Some(Box::new(conjure_ability("emblem_trigger", Zone::Hand)));
        let emblem = Effect::CreateEmblem {
            kind: Default::default(),
            statics: vec![emblem_static],
            triggers: vec![emblem_trigger],
        };
        walk_effect(&emblem, &mut names);

        // Counter.source_rider (LosesAbilities) may grant an ability that conjures.
        let mut counter_static = StaticDefinition::new(StaticMode::Continuous);
        counter_static
            .modifications
            .push(ContinuousModification::GrantAbility {
                definition: Box::new(conjure_ability("counter_source_static", Zone::Hand)),
            });
        let counter = Effect::Counter {
            target: TargetFilter::Any,
            source_rider: Some(CounterSourceRider::LosesAbilities {
                static_def: Box::new(counter_static),
                source_filter: None,
                duration: Box::new(crate::types::ability::Duration::UntilHostLeavesPlay),
            }),
            countered_spell_zone: None,
        };
        walk_effect(&counter, &mut names);

        // Trigger / replacement / static carriers via CardFace.
        let mut face = test_face(
            "Carrier Face",
            "oracle-carrier",
            vec![CoreType::Creature],
            ManaCost::default(),
        );
        let mut trigger = TriggerDefinition::new(TriggerMode::ChangesZone);
        trigger.execute = Some(Box::new(conjure_ability("trigger", Zone::Hand)));
        trigger.unless_pay = Some(UnlessPayModifier {
            kind: Default::default(),
            cost: AbilityCost::EffectCost {
                effect: Box::new(Effect::Conjure {
                    cards: vec![ConjureCard {
                        source: ConjureSource::Named {
                            name: "unless_pay_trigger".to_string(),
                        },
                        count: QuantityExpr::Fixed { value: 1 },
                    }],
                    destination: Zone::Hand,
                    tapped: false,
                    library_position: None,
                    library_players: None,
                }),
            },
            payer: TargetFilter::Controller,
        });
        face.triggers.push(trigger);

        let mut replacement = ReplacementDefinition::new(ReplacementEvent::ChangeZone);
        replacement.execute = Some(Box::new(conjure_ability("replacement", Zone::Hand)));
        face.replacements.push(replacement);

        // Static carrying a granted ability whose effect conjures.
        let mut static_def = StaticDefinition::new(StaticMode::Continuous);
        static_def
            .modifications
            .push(ContinuousModification::GrantAbility {
                definition: Box::new(conjure_ability("granted_ability", Zone::Hand)),
            });
        face.static_abilities.push(static_def);

        // ReplacementMode carriers: MayCost { cost, decline } and Optional { decline }.
        let mut repl_maycost = ReplacementDefinition::new(ReplacementEvent::ChangeZone);
        repl_maycost.mode = ReplacementMode::MayCost {
            cost: AbilityCost::EffectCost {
                effect: Box::new(Effect::Conjure {
                    cards: vec![ConjureCard {
                        source: ConjureSource::Named {
                            name: "repl_maycost_cost".to_string(),
                        },
                        count: QuantityExpr::Fixed { value: 1 },
                    }],
                    destination: Zone::Hand,
                    tapped: false,
                    library_position: None,
                    library_players: None,
                }),
            },
            decline: Some(Box::new(conjure_ability(
                "repl_maycost_decline",
                Zone::Hand,
            ))),
        };
        face.replacements.push(repl_maycost);

        let mut repl_optional = ReplacementDefinition::new(ReplacementEvent::ChangeZone);
        repl_optional.mode = ReplacementMode::Optional {
            decline: Some(Box::new(conjure_ability(
                "repl_optional_decline",
                Zone::Hand,
            ))),
        };
        face.replacements.push(repl_optional);

        // CR 614.11: CreateDrawReplacement nests its substitute definition;
        // the walker must descend into it (Words cycle).
        let draw_repl = Effect::CreateDrawReplacement {
            replacement_effect: Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Conjure {
                    cards: vec![ConjureCard {
                        source: ConjureSource::Named {
                            name: "draw_replacement".to_string(),
                        },
                        count: QuantityExpr::Fixed { value: 1 },
                    }],
                    destination: Zone::Hand,
                    tapped: false,
                    library_position: None,
                    library_players: None,
                },
            )),
        };
        walk_effect(&draw_repl, &mut names);

        collect_conjure_names_from_face(&face, &mut names);

        let expected = [
            "sub",
            "else",
            "mode",
            "cost",
            "vote",
            "piles",
            "on_decline",
            "delayed",
            "flip_win",
            "flip_lose",
            "flips_win",
            "flips_lose",
            "until_loss_win",
            "until_loss_lose",
            "contest_winner",
            "roll",
            "choose_one",
            "trigger",
            "replacement",
            "granted_ability",
            "generic_effect",
            "repl_maycost_cost",
            "repl_maycost_decline",
            "repl_optional_decline",
            "add_target_replacement",
            "token_static",
            "emblem_static",
            "emblem_trigger",
            "counter_source_static",
            "unless_pay_ability",
            "unless_pay_trigger",
            "draw_replacement",
        ];
        for name in expected {
            assert!(
                names.digital.iter().any(|n| n == name),
                "walker missed conjure name '{name}' in a nested carrier"
            );
        }
    }

    /// Issue #581: rehydration must repair a partially stale derived index before
    /// `finalize_public_state` flushes layers (which would mask a missing repair).
    #[test]
    fn rehydrate_repairs_stale_trigger_index_before_layer_flush() {
        use crate::game::trigger_index::{candidates_for_event, reindex_object_triggers};
        use crate::types::events::GameEvent;
        use crate::types::triggers::TriggerEventKey;

        let mut face = test_face(
            "Test Upkeep Enchantment",
            "test-upkeep-enchantment-oracle-id",
            vec![CoreType::Enchantment],
            ManaCost::default(),
        );
        face.triggers
            .push(TriggerDefinition::new(TriggerMode::PayCumulativeUpkeep));

        let export = serde_json::json!({
            "test upkeep enchantment": serde_json::to_value(&face).unwrap(),
        })
        .to_string();
        let db = CardDatabase::from_json_str(&export).expect("export db should parse");

        let mut state = GameState::new_two_player(42);
        let id = create_object_from_card_face(&mut state, &face, PlayerId(0));
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.zone = Zone::Battlefield;
        }
        state.battlefield.push_back(id);
        reindex_object_triggers(&mut state, id);

        let upkeep_key = TriggerEventKey::BeginningOfPhase(Phase::Upkeep);
        if let Some(bucket) = state.trigger_index.by_key.get_mut(&upkeep_key) {
            bucket.retain(|oid| *oid != id);
            if bucket.is_empty() {
                state.trigger_index.by_key.remove(&upkeep_key);
            }
        }
        state.trigger_index.unclassified.retain(|oid| *oid != id);
        state
            .trigger_index
            .by_key
            .entry(TriggerEventKey::BeginningOfPhase(Phase::Draw))
            .or_default()
            .push(id);

        let before = candidates_for_event(
            &state,
            &GameEvent::PhaseChanged {
                phase: Phase::Upkeep,
            },
        );
        assert!(
            !before.contains(&id),
            "precondition: stale index must omit the upkeep permanent"
        );

        let (_, changed_battlefield) = reapply_printed_faces_from_card_db(&mut state, &db);
        repair_battlefield_trigger_index_after_face_reapply(&mut state, changed_battlefield);

        let after = candidates_for_event(
            &state,
            &GameEvent::PhaseChanged {
                phase: Phase::Upkeep,
            },
        );
        assert!(
            after.contains(&id),
            "rehydrate must rebuild the derived index before layer flush (issue #581)"
        );
    }

    /// Issue #3253: card-data rehydration must not leave a bestowed permanent
    /// without the synthesized Aura subtype while `bestow_form` remains set.
    #[test]
    fn rehydrate_resyncs_bestow_aura_subtype() {
        use crate::game::game_object::{AttachTarget, BestowFormState};

        let mut face = test_face(
            "Springheart Nantuko",
            "springheart-oracle",
            vec![CoreType::Enchantment, CoreType::Creature],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Green, ManaCostShard::Green],
                generic: 1,
            },
        );
        face.card_type.subtypes = vec!["Insect".into(), "Monk".into()];
        let db = db_from_faces(&[face.clone()]);
        let printed_ref = printed_ref_from_face(&face).unwrap();

        let mut state = GameState::new_two_player(3253);
        let host_id = create_object(
            &mut state,
            CardId(3253),
            PlayerId(0),
            "Host".into(),
            Zone::Battlefield,
        );
        let aura_id = create_object(
            &mut state,
            CardId(3254),
            PlayerId(0),
            "Springheart Nantuko".into(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&aura_id).unwrap();
            obj.card_types = face.card_type.clone();
            obj.base_card_types = face.card_type.clone();
            obj.printed_ref = Some(printed_ref.clone());
            obj.base_printed_ref = Some(printed_ref);
            obj.base_characteristics_initialized = true;
        }

        crate::game::casting::apply_bestow_aura_form(state.objects.get_mut(&aura_id).unwrap());
        {
            let obj = state.objects.get_mut(&aura_id).unwrap();
            obj.attached_to = Some(AttachTarget::Object(host_id));
        }

        rehydrate_game_from_card_db(&mut state, &db);

        let obj = state.objects.get(&aura_id).unwrap();
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(
            obj.bestow_form,
            Some(BestowFormState {
                removed_creature_subtypes: vec!["Insect".into(), "Monk".into()],
            })
        );
        assert!(
            obj.card_types.subtypes.iter().any(|s| s == "Aura"),
            "live subtypes must include Aura after rehydrate, got {:?}",
            obj.card_types.subtypes
        );
        assert!(
            obj.base_card_types.subtypes.iter().any(|s| s == "Aura"),
            "base subtypes must include Aura after rehydrate, got {:?}",
            obj.base_card_types.subtypes
        );
        assert!(
            !obj.card_types.core_types.contains(&CoreType::Creature),
            "bestowed object must not keep Creature core type"
        );
        // CR 205.1a: a bestowed Aura is not a creature, so it has no creature types.
        assert_eq!(obj.card_types.subtypes, vec!["Aura".to_string()]);
        assert_eq!(obj.base_card_types.subtypes, vec!["Aura".to_string()]);
    }

    /// A graveyard object whose live face is the BACK half and whose stashed
    /// FRONT half carries Disturb (CR 702.146a) — the shape a card cast
    /// transformed for its Disturb cost leaves behind.
    fn swapped_disturb_object() -> GameObject {
        let disturb_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        };

        let mut front = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Disturb Front Face".to_string(),
            Zone::Graveyard,
        );
        front.keywords = vec![Keyword::Disturb(disturb_cost)];

        let mut obj = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Disturb Back Face".to_string(),
            Zone::Graveyard,
        );
        obj.transformed = true;
        obj.back_face = Some(snapshot_object_face(&front));
        obj
    }

    /// Strip the provenance marker from a serialized state the way a writer
    /// that predates the field left it out entirely. The count assertion is the
    /// abort guard: a silent no-op replace would measure nothing.
    fn as_legacy_shape(state: &GameState) -> String {
        const MARKER: &str = "\"is_swap_snapshot\":true";
        let json = serde_json::to_string(state).expect("state serializes");
        assert_eq!(
            json.matches(MARKER).count(),
            1,
            "probe must find exactly one marker to strip"
        );
        let legacy = json
            .replace(&format!(",{MARKER}"), "")
            .replace(&format!("{MARKER},"), "");
        assert!(
            !legacy.contains(MARKER),
            "the legacy shape must carry no marker at all"
        );
        legacy
    }

    /// #7568: a state written before `is_swap_snapshot` existed carries no such
    /// field, so `serde(default)` reads it as `false` and
    /// `keywords::effective_disturb_cost` loses the stashed front face it reads
    /// the keyword through (CR 702.146a). Deserialize exactly that shape and
    /// prove the cost survives the load.
    #[test]
    fn a_legacy_swapped_face_keeps_its_disturb_cost_across_a_load() {
        let mut state = GameState::new_two_player(42);
        state.objects.insert(ObjectId(1), swapped_disturb_object());

        assert!(
            crate::game::keywords::effective_disturb_cost(&state, ObjectId(1)).is_some(),
            "the current shape must reach Disturb through the swap snapshot"
        );

        let mut loaded: GameState =
            serde_json::from_str(&as_legacy_shape(&state)).expect("legacy shape deserializes");

        // The defect itself — and what makes the assertion after the repair
        // discriminate rather than merely pass.
        assert!(
            crate::game::keywords::effective_disturb_cost(&loaded, ObjectId(1)).is_none(),
            "an unrepaired legacy load loses the Disturb lookup"
        );

        // Through the public load entry point, not the repair directly, so the
        // wiring is covered too: an empty database leaves the printed-face pass
        // with nothing to re-apply, which is exactly what isolates the repair.
        rehydrate_game_from_card_db(&mut loaded, &CardDatabase::default());

        assert!(
            crate::game::keywords::effective_disturb_cost(&loaded, ObjectId(1)).is_some(),
            "the repaired legacy load must offer the Disturb cost again"
        );
    }

    /// The guard on the other side: a still-unswapped printed back face carries
    /// none of the face-state flags, so an absent `layout_kind` must never
    /// promote it to a snapshot — otherwise every printed DFC back face would
    /// start granting its front face's Disturb.
    #[test]
    fn a_still_unswapped_printed_back_face_is_never_promoted_to_a_snapshot() {
        let mut state = GameState::new_two_player(42);
        let mut obj = swapped_disturb_object();
        // Same stored face, but the object does NOT report showing its
        // alternative half — this is a printed back face, not a stash.
        obj.transformed = false;
        obj.back_face.as_mut().unwrap().is_swap_snapshot = false;
        state.objects.insert(ObjectId(1), obj);

        restore_legacy_swap_snapshot_provenance(&mut state);

        assert!(
            !state.objects[&ObjectId(1)]
                .back_face
                .as_ref()
                .unwrap()
                .is_swap_snapshot,
            "a printed back face must not be promoted to a swap snapshot"
        );
        assert!(
            crate::game::keywords::effective_disturb_cost(&state, ObjectId(1)).is_none(),
            "a printed back face must not grant Disturb"
        );
    }

    #[test]
    fn initialize_printed_card_from_face_populates_split_back_face_with_and_without_card_db() {
        let oracle_id = "fire-ice-test-oracle";
        let fire = test_face(
            "Fire",
            oracle_id,
            vec![CoreType::Instant],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            },
        );
        let ice = test_face(
            "Ice",
            oracle_id,
            vec![CoreType::Instant],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 1,
            },
        );

        // MTGJSON split-card layout: verify `back_face_for_card_face_with_printed_ref`
        // handles `CardLayout::Split` for BOTH front ("Fire") and back ("Ice") halves.
        let mtgjson = serde_json::json!({
            "data": {
                "Fire // Ice": [
                    {
                        "name": "Fire // Ice",
                        "faceName": "Fire",
                        "side": "a",
                        "layout": "split",
                        "colors": ["R"],
                        "colorIdentity": ["R", "U"],
                        "manaCost": "{1}{R}",
                        "manaValue": 2.0,
                        "type": "Instant",
                        "types": ["Instant"],
                        "subtypes": [],
                        "supertypes": [],
                        "text": "Fire deals 2 damage divided as you choose among one or two targets.",
                        "identifiers": { "scryfallOracleId": oracle_id }
                    },
                    {
                        "name": "Fire // Ice",
                        "faceName": "Ice",
                        "side": "b",
                        "layout": "split",
                        "colors": ["U"],
                        "colorIdentity": ["R", "U"],
                        "manaCost": "{1}{U}",
                        "manaValue": 2.0,
                        "type": "Instant",
                        "types": ["Instant"],
                        "subtypes": [],
                        "supertypes": [],
                        "text": "Tap target permanent.\nDraw a card.",
                        "identifiers": { "scryfallOracleId": oracle_id }
                    }
                ]
            }
        });
        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut tmp, mtgjson.to_string().as_bytes()).unwrap();
        let db = Arc::new(CardDatabase::from_mtgjson(tmp.path()).expect("MTGJSON split loads"));

        let fire_back = back_face_for_card_face(&db, &fire).expect("Fire -> Ice back face");
        assert_eq!(fire_back.name, "Ice");
        assert_eq!(fire_back.layout_kind, Some(LayoutKind::Split));

        let ice_back = back_face_for_card_face(&db, &ice).expect("Ice -> Fire back face");
        assert_eq!(ice_back.name, "Fire");
        assert_eq!(ice_back.layout_kind, Some(LayoutKind::Split));

        // Path 1: `state.card_db` installed (no `outside_game_back_faces` pre-seeded).
        let mut with_db = GameState::new_two_player(42);
        install_card_db(&mut with_db, Arc::clone(&db));
        let obj1 = create_object(
            &mut with_db,
            CardId(1),
            PlayerId(0),
            "Fire".to_string(),
            Zone::Hand,
        );
        initialize_printed_card_from_face(&mut with_db, obj1, &fire);
        let back1 = with_db.objects[&obj1]
            .back_face
            .as_ref()
            .expect("card_db path must populate split back_face");
        assert_eq!(back1.name, "Ice");
        assert_eq!(back1.layout_kind, Some(LayoutKind::Split));

        // Path 2: `state.card_db` is None, hydrated via `rehydrate_card_db_metadata`
        // (populates `outside_game_back_faces` from `deck_pools` sideboard).
        let mut without_db = GameState::new_two_player(42);
        without_db.deck_pools = vec![crate::types::game_state::PlayerDeckPool {
            player: PlayerId(0),
            current_sideboard: Arc::new(vec![crate::game::deck_loading::DeckEntry {
                card: fire.clone(),
                count: 1,
            }]),
            ..Default::default()
        }];
        rehydrate_card_db_metadata(&mut without_db, &db);
        assert!(without_db.card_db.is_none());
        let obj2 = create_object(
            &mut without_db,
            CardId(2),
            PlayerId(0),
            "Fire".to_string(),
            Zone::Hand,
        );
        initialize_printed_card_from_face(&mut without_db, obj2, &fire);
        let back2 = without_db.objects[&obj2]
            .back_face
            .as_ref()
            .expect("outside_game_back_faces fallback must populate split back_face");
        assert_eq!(back2.name, "Ice");
        assert_eq!(back2.layout_kind, Some(LayoutKind::Split));
    }

    #[test]
    fn initialize_printed_card_from_face_orders_split_and_fuse_faces_by_database_order() {
        let fire_ice_oid = "fire-ice-order-oracle";
        let breaking_entering_oid = "breaking-entering-order-oracle";
        let dark_ritual_oid = "dark-ritual-order-oracle";

        let mtgjson = serde_json::json!({
            "data": {
                "Fire // Ice": [
                    {
                        "name": "Fire // Ice",
                        "faceName": "Fire",
                        "side": "a",
                        "layout": "split",
                        "colors": ["R"],
                        "colorIdentity": ["R", "U"],
                        "manaCost": "{1}{R}",
                        "manaValue": 2.0,
                        "type": "Instant",
                        "types": ["Instant"],
                        "subtypes": [],
                        "supertypes": [],
                        "text": "Fire deals 2 damage divided as you choose among one or two targets.",
                        "identifiers": { "scryfallOracleId": fire_ice_oid }
                    },
                    {
                        "name": "Fire // Ice",
                        "faceName": "Ice",
                        "side": "b",
                        "layout": "split",
                        "colors": ["U"],
                        "colorIdentity": ["R", "U"],
                        "manaCost": "{1}{U}",
                        "manaValue": 2.0,
                        "type": "Instant",
                        "types": ["Instant"],
                        "subtypes": [],
                        "supertypes": [],
                        "text": "Tap target permanent.\nDraw a card.",
                        "identifiers": { "scryfallOracleId": fire_ice_oid }
                    }
                ],
                "Breaking // Entering": [
                    {
                        "name": "Breaking // Entering",
                        "faceName": "Breaking",
                        "side": "a",
                        "layout": "split",
                        "colors": ["U", "B"],
                        "colorIdentity": ["U", "B", "R"],
                        "manaCost": "{U}{B}",
                        "manaValue": 2.0,
                        "type": "Sorcery",
                        "types": ["Sorcery"],
                        "subtypes": [],
                        "supertypes": [],
                        "text": "Target player mills eight cards.\nFuse (You may cast one or both halves of this card from your hand.)",
                        "identifiers": { "scryfallOracleId": breaking_entering_oid }
                    },
                    {
                        "name": "Breaking // Entering",
                        "faceName": "Entering",
                        "side": "b",
                        "layout": "split",
                        "colors": ["B", "R"],
                        "colorIdentity": ["U", "B", "R"],
                        "manaCost": "{4}{B}{R}",
                        "manaValue": 6.0,
                        "type": "Sorcery",
                        "types": ["Sorcery"],
                        "subtypes": [],
                        "supertypes": [],
                        "text": "Put a creature card from a graveyard onto the battlefield under your control. It gains haste until end of turn.\nFuse (You may cast one or both halves of this card from your hand.)",
                        "identifiers": { "scryfallOracleId": breaking_entering_oid }
                    }
                ],
                "Dark Ritual": [
                    {
                        "name": "Dark Ritual",
                        "layout": "normal",
                        "colors": ["B"],
                        "colorIdentity": ["B"],
                        "manaCost": "{B}",
                        "manaValue": 1.0,
                        "type": "Instant",
                        "types": ["Instant"],
                        "subtypes": [],
                        "supertypes": [],
                        "text": "Add {B}{B}{B}.",
                        "identifiers": { "scryfallOracleId": dark_ritual_oid }
                    }
                ]
            }
        });
        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut tmp, mtgjson.to_string().as_bytes()).unwrap();
        let db = Arc::new(CardDatabase::from_mtgjson(tmp.path()).expect("MTGJSON loads"));

        let ice = db.get_face_by_name("Ice").expect("Ice face").clone();
        let entering = db
            .get_face_by_name("Entering")
            .expect("Entering face")
            .clone();
        let dark_ritual = db
            .get_face_by_name("Dark Ritual")
            .expect("Dark Ritual face")
            .clone();
        let synthetic = CardFace {
            name: "Unregistered Synthetic".to_string(),
            card_type: CardType {
                core_types: vec![CoreType::Sorcery],
                ..Default::default()
            },
            ..Default::default()
        };

        // Path 1: `state.card_db` installed.
        let mut with_db = GameState::new_two_player(42);
        install_card_db(&mut with_db, Arc::clone(&db));
        for (idx, (input_face, expected_live, expected_back)) in [
            (&ice, "Fire", Some("Ice")),
            (&entering, "Breaking", Some("Entering")),
            (&dark_ritual, "Dark Ritual", None),
            (&synthetic, "Unregistered Synthetic", None),
        ]
        .into_iter()
        .enumerate()
        {
            let obj_id = create_object(
                &mut with_db,
                CardId((idx + 1) as u64),
                PlayerId(0),
                input_face.name.clone(),
                Zone::Hand,
            );
            initialize_printed_card_from_face(&mut with_db, obj_id, input_face);
            let obj = &with_db.objects[&obj_id];
            assert_eq!(
                obj.name, expected_live,
                "with_db live face for {}",
                input_face.name
            );
            assert_eq!(
                obj.back_face
                    .as_ref()
                    .map(|b| (b.name.as_str(), b.layout_kind)),
                expected_back.map(|name| (name, Some(LayoutKind::Split))),
                "with_db back_face for {}",
                input_face.name
            );
        }

        // Path 2: `state.card_db` is None; hydrated via `rehydrate_card_db_metadata`
        // with right-half sideboard registrations ("Ice", "Entering") + Dark Ritual.
        let mut without_db = GameState::new_two_player(42);
        without_db.deck_pools = vec![crate::types::game_state::PlayerDeckPool {
            player: PlayerId(0),
            current_sideboard: Arc::new(vec![
                crate::game::deck_loading::DeckEntry {
                    card: ice.clone(),
                    count: 1,
                },
                crate::game::deck_loading::DeckEntry {
                    card: entering.clone(),
                    count: 1,
                },
                crate::game::deck_loading::DeckEntry {
                    card: dark_ritual.clone(),
                    count: 1,
                },
            ]),
            ..Default::default()
        }];
        rehydrate_card_db_metadata(&mut without_db, &db);
        assert!(without_db.card_db.is_none());

        for (idx, (input_face, expected_live, expected_back)) in [
            (&ice, "Fire", Some("Ice")),
            (&entering, "Breaking", Some("Entering")),
            (&dark_ritual, "Dark Ritual", None),
            (&synthetic, "Unregistered Synthetic", None),
        ]
        .into_iter()
        .enumerate()
        {
            let obj_id = create_object(
                &mut without_db,
                CardId((idx + 10) as u64),
                PlayerId(0),
                input_face.name.clone(),
                Zone::Hand,
            );
            initialize_printed_card_from_face(&mut without_db, obj_id, input_face);
            let obj = &without_db.objects[&obj_id];
            assert_eq!(
                obj.name, expected_live,
                "without_db live face for {}",
                input_face.name
            );
            assert_eq!(
                obj.back_face
                    .as_ref()
                    .map(|b| (b.name.as_str(), b.layout_kind)),
                expected_back.map(|name| (name, Some(LayoutKind::Split))),
                "without_db back_face for {}",
                input_face.name
            );
        }
    }
}
