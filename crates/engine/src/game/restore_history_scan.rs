//! CR 120.1 + CR 120.2b + CR 500.1 + CR 603.4 + CR 514.2 + CR 113.6m: restore-time
//! last-turn damage-history reader detection.
//!
//! A v0.145.0 save cannot contain a `QuantityRef::DamageDealtThisTurn { window:
//! LastTurn }` node: the released type had no `window` field, so every persisted
//! `DamageDealtThisTurn` decodes as `ThisTurn`. The only restore step that can
//! install a new current-card-DB face (and therefore a new LastTurn reader) is
//! card-DB rehydration. Detection after rehydration scans the surfaces that
//! rehydration can refresh — every `GameObject` in the state (all zones, all
//! AST-bearing object fields), the current-DB `card_face_registry`, and the
//! current-DB `booster_shelf`. The recovery checkpoint is a second executable
//! board and is validated separately by its caller.
//!
//! The same scan answers a second restore question: which permanents refer to the
//! tokens created with them (CR 607.2c, `permanent_may_read_created_tokens`).

use crate::analysis::resource::HistoryReads;
use crate::database::CardDatabase;
use crate::game::ability_scan::{
    ability_definition_history, additional_cost_history, back_face_history, card_face_history,
    casting_permission_history, casting_restriction_history, cleave_variant_history,
    copiable_values_history, exiled_spell_rider_history, keyword_history, modal_choice_history,
    perpetual_modification_history, protection_target_history, replacement_definition_history,
    solve_condition_history, spell_casting_option_history, static_definition_history,
    trigger_definition_history, trigger_entry_history,
};
use crate::game::game_object::{
    CleaveFormState, GameObject, ProtectionProvenance, ProtectionStartGrant,
    ProtectionStartSnapshot,
};
use crate::types::ability::{
    ActivationManaSpend, ChosenAttribute, CostPaidObjectSnapshot, FaceDownCause,
    LatchedCopiableSnapshot,
};
use crate::types::game_state::{
    BoosterProduct, BoosterShelf, GameState, LKISnapshot, ManaSpentSourceSnapshot,
};

/// CR 120.1 + CR 120.2b + CR 500.1 + CR 603.4 + CR 514.2 + CR 113.6m: whether
/// any typed AST this restored state can execute reads
/// `GameState::damage_dealt_last_turn`. Scans one state's executable face
/// surfaces: every `GameObject` (all zones, all AST-bearing object fields),
/// the current card-DB `card_face_registry`, and the current-DB
/// `booster_shelf`. The recovery checkpoint is validated separately by the
/// caller.
pub(crate) fn state_has_last_turn_damage_history_reader(state: &GameState) -> bool {
    state
        .objects
        .values()
        .any(game_object_reads_last_turn_damage)
        || state
            .card_face_registry
            .values()
            .any(|face| card_face_history(face).reads_last_turn_damage_history())
        || booster_shelf_reads_last_turn_damage(&state.booster_shelf)
}

/// CR 607.2c: whether an ability of the permanent `obj` that refers to the tokens
/// created with it links them through `FilterProp::CreatedBySource`, now or once a
/// later load installs its printed face from `db`. Asked after rehydration, about
/// an older save's permanent.
pub(crate) fn permanent_may_read_created_tokens(
    obj: &GameObject,
    db: Option<&CardDatabase>,
) -> bool {
    let is_pile = !obj.merged_components.is_empty();
    // CR 708.2a: a permanent that entered face down has had no abilities, so it
    // created nothing. A pile's cause can be that of another component.
    if obj.face_down && !is_pile && obj.face_down_cause.is_some_and(entered_face_down) {
        return false;
    }
    if own_definitions_read_created_tokens(obj) {
        return true;
    }
    // Rehydration never replaces the definitions of a token or an edited card, nor
    // of a mutate pile topped by another component (CR 731.2a), whose merge effect
    // holds the saved ones.
    let keeps_saved_definitions = obj.is_token
        || !obj.perpetual_mods.is_empty()
        || obj
            .merged_components
            .first()
            .is_some_and(|top| *top != obj.id);
    if keeps_saved_definitions {
        return false;
    }
    // A copy effect or being face down delays the refresh past this load. A
    // permanent turned face down keeps its card's reference in `back_face`
    // (CR 708.8).
    let back_face = obj.back_face.as_ref();
    back_face.is_some_and(|face| back_face_history(face).reads_created_with_source())
        || [
            obj.base_printed_ref.as_ref(),
            back_face.and_then(|face| face.printed_ref.as_ref()),
        ]
        .into_iter()
        .flatten()
        .filter_map(|printed| db?.get_face_by_printed_ref(printed))
        .any(|face| card_face_history(face).reads_created_with_source())
}

fn entered_face_down(cause: FaceDownCause) -> bool {
    match cause {
        FaceDownCause::Manifest
        | FaceDownCause::Morph
        | FaceDownCause::Cloak
        | FaceDownCause::Disguise => true,
        FaceDownCause::TurnedFaceDown => false,
    }
}

fn own_definitions_read_created_tokens(obj: &GameObject) -> bool {
    obj.abilities
        .iter()
        .chain(obj.base_abilities.iter())
        .map(ability_definition_history)
        .chain(
            obj.trigger_definitions
                .iter_all()
                .map(trigger_entry_history),
        )
        .chain(
            obj.base_trigger_definitions
                .iter()
                .map(trigger_definition_history),
        )
        .chain(
            obj.replacement_definitions
                .iter_all()
                .chain(obj.base_replacement_definitions.iter())
                .map(|definition| replacement_definition_history(definition, None)),
        )
        .chain(
            obj.static_definitions
                .iter_all()
                .chain(obj.base_static_definitions.iter())
                .map(static_definition_history),
        )
        .any(HistoryReads::reads_created_with_source)
}

/// CR 400.11b: the current-DB booster shelf is a stock of live `CardFace`s that
/// `Effect::OpenBoosterPack` can materialize; scan both shelf kinds.
fn booster_shelf_reads_last_turn_damage(shelf: &BoosterShelf) -> bool {
    match shelf {
        BoosterShelf::Products(products) => {
            products.iter().any(booster_product_reads_last_turn_damage)
        }
        BoosterShelf::Cube(cards) => cards
            .iter()
            .any(|face| card_face_history(face).reads_last_turn_damage_history()),
    }
}

fn booster_product_reads_last_turn_damage(product: &BoosterProduct) -> bool {
    let BoosterProduct {
        // Display/set identity only.
        set_code: _,
        commons,
        uncommons,
        rares,
        mythics,
    } = product;
    commons
        .iter()
        .chain(uncommons)
        .chain(rares)
        .chain(mythics)
        .any(|face| card_face_history(face).reads_last_turn_damage_history())
}

/// CR 120.1 + CR 603.4: whether any executable face AST on `obj` reads
/// `GameState::damage_dealt_last_turn`. The pattern names every current public
/// field. See the private-field list below for the fields omitted today.
fn game_object_reads_last_turn_damage(obj: &GameObject) -> bool {
    let GameObject {
        // ---- inert: ids, ownership/control/zone, display, state flags ----
        id: _,
        card_id: _,
        owner: _,
        base_controller: _,
        controller: _,
        zone: _,
        display_visible_to_viewer: _,
        tapped: _,
        face_down: _,
        face_down_cause: _,
        face_down_marks_public: _,
        class_level_public: _,
        case_solved_public: _,
        flipped: _,
        transformed: _,
        transformation_count: _,
        modal_back_face: _,
        cast_face_committed: _,
        dealt_deathtouch_damage: _,
        dealt_damage_kinds: _,
        attached_to: _,
        attachments: _,
        paired_with: _,
        pair_controller: _,
        intensity: _,
        // Perpetual keyword provenance has no executable AST.
        // Its private field is covered by `..` below.
        keyword_origins: _,
        // Printed characteristics, layer caches, colors, costs, display refs and
        // token catalog metadata are inert values.
        name: _,
        printed_loyalty: _,
        token_rules_text: _,
        card_types: _,
        attraction_lights: _,
        in_attraction_deck: _,
        in_contraption_deck: _,
        contraption_sprocket: _,
        stickers: _,
        mana_cost: _,
        static_grant_timestamps: _,
        color: _,
        printed_ref: _,
        printing: _,
        token_image_ref: _,
        token_art: _,
        source_related_token_ids: _,
        spellbook: _,
        parse_warnings: _,
        specialized_color: _,
        base_name: _,
        base_loyalty: _,
        base_printed_loyalty: _,
        base_defense: _,
        base_card_types: _,
        base_mana_cost: _,
        base_trigger_printed_origins: _,
        trigger_base_set_instance: _,
        next_trigger_base_set_instance: _,
        trigger_occurrence_state: _,
        base_color: _,
        base_printed_ref: _,
        base_printing: _,
        base_characteristics_initialized: _,
        timestamp: _,
        incarnation: _,
        entered_battlefield_turn: _,
        discarded_turn: _,
        summoning_sick: _,
        echo_due: _,
        cast_variant_paid: _,
        entered_via_ability_source: _,
        entry_group: _,
        cast_timing_permission: _,
        cost_x_paid: _,
        fused_split_spell: _,
        kickers_paid: _,
        gift_recipient: _,
        additional_cost_payment_count: _,
        additional_cost_payments: _,
        convoked_creatures: _,
        chosen_modes: _,
        bestow_form: _,
        prototype_form: _,
        mutate_form: _,
        merged_components: _,
        merge_kind: _,
        merge_layer_effect_id: _,
        pre_merge_is_token: _,
        component_face_down: _,
        split_from_merge_survivor: _,
        unimplemented_mechanics: _,
        has_summoning_sickness: _,
        devotion: _,
        has_mana_ability: _,
        mana_ability_index: _,
        available_mana_pips: _,
        blocked_abilities: _,
        loyalty_activations_this_turn: _,
        extra_loyalty_activations_this_turn: _,
        is_commander: _,
        signature_spell: _,
        commander_tax: _,
        is_renowned: _,
        is_emblem: _,
        is_conspiracy: _,
        agenda_name_count: _,
        emblem_source: _,
        linked_ability_source: _,
        is_token: _,
        is_copy: _,
        created_outside_game: _,
        display_source: _,
        strive_cost: _,
        foretold: _,
        exiled_by: _,
        secret_chosen_names: _,
        goaded_by: _,
        detained_by: _,
        is_suspected: _,
        monstrous: _,
        harnessed: _,
        prepared: _,
        prepared_copy_source: _,
        is_saddled: _,
        saddled_by: _,
        damage_assignment_basis: _,
        assigns_damage_as_though_unblocked: _,
        assigns_no_combat_damage: _,
        room_unlocks: _,
        copied_room_halves: _,
        layer1_name_origin: _,
        granted_abilities_from: _,
        layer1_copy_effect: _,
        linked_color: _,
        base_name_origin: _,
        class_level: _,
        cast_from_zone: _,
        copied_from_zone: _,
        cast_occurrence: _,
        spell_announcement: _,
        cast_permission_enter_tapped: _,
        cast_controller: _,
        cast_casualty_grant_sources: _,
        exile_from_stack_linked_source: _,
        played_from_zone: _,
        mana_spent_to_cast: _,
        colors_spent_to_cast: _,
        mana_spent_to_cast_amount: _,
        phyrexian_life_paid: _,
        phase_status: _,
        is_horde_deck_token: _,
        horde_library_rarity: _,
        perpetual_pt_bases: _,
        // ---- AST-bearing surfaces ----
        perpetual_mods,
        keywords,
        abilities,
        trigger_definitions,
        replacement_definitions,
        static_definitions,
        cleave_variant,
        back_face,
        double_faced_token_alternative,
        specialize_faces,
        base_keywords,
        base_abilities,
        base_trigger_definitions,
        base_replacement_definitions,
        base_static_definitions,
        cast_cost_paid_object,
        cleave_form,
        modal,
        additional_cost,
        casting_restrictions,
        casting_options,
        casting_permissions,
        chosen_attributes,
        case_state,
        copied_prepare_face,
        copied_solve_condition,
        cast_spell_keywords,
        exile_from_stack_rider,
        mana_spent_source_snapshots,
        protection_start_snapshots,
        legacy_protection_start_exempt_attachments,
        protection_provenance,
        protection_start_grants,
        mana_spent_to_activate,
        // The typed power/toughness and counter authority owns these ten private
        // numeric/counter fields with no AST payload: damage_marked, counters,
        // power, toughness, layer_base_power, layer_base_toughness, loyalty,
        // defense, base_power, base_toughness. They cannot be named here. The `..`
        // also accepts future fields, so review new fields for AST payloads.
        ..
    } = obj;

    if perpetual_mods
        .iter()
        .any(|m| perpetual_modification_history(m).reads_last_turn_damage_history())
    {
        return true;
    }
    for pool in [keywords, base_keywords, cast_spell_keywords] {
        if pool
            .iter()
            .any(|kw| keyword_history(kw).reads_last_turn_damage_history())
        {
            return true;
        }
    }
    if abilities
        .iter()
        .chain(base_abilities.iter())
        .any(|def| ability_definition_history(def).reads_last_turn_damage_history())
    {
        return true;
    }
    if trigger_definitions
        .iter_all()
        .any(|entry| trigger_entry_history(entry).reads_last_turn_damage_history())
        || base_trigger_definitions
            .iter()
            .any(|def| trigger_definition_history(def).reads_last_turn_damage_history())
    {
        return true;
    }
    if replacement_definitions
        .iter_all()
        .any(|def| replacement_definition_history(def, None).reads_last_turn_damage_history())
        || base_replacement_definitions
            .iter()
            .any(|def| replacement_definition_history(def, None).reads_last_turn_damage_history())
    {
        return true;
    }
    if static_definitions
        .iter_all()
        .any(|def| static_definition_history(def).reads_last_turn_damage_history())
        || base_static_definitions
            .iter()
            .any(|def| static_definition_history(def).reads_last_turn_damage_history())
    {
        return true;
    }
    if let Some(variant) = cleave_variant {
        if cleave_variant_history(variant).reads_last_turn_damage_history() {
            return true;
        }
    }
    if let Some(form) = cleave_form {
        if cleave_form_reads_last_turn_damage(form) {
            return true;
        }
    }
    if let Some(modal) = modal {
        if modal_choice_history(modal).reads_last_turn_damage_history() {
            return true;
        }
    }
    if let Some(cost) = additional_cost {
        if additional_cost_history(cost).reads_last_turn_damage_history() {
            return true;
        }
    }
    if casting_restrictions
        .iter()
        .any(|r| casting_restriction_history(r).reads_last_turn_damage_history())
        || casting_options
            .iter()
            .any(|o| spell_casting_option_history(o).reads_last_turn_damage_history())
        || casting_permissions
            .iter()
            .any(|p| casting_permission_history(p).reads_last_turn_damage_history())
    {
        return true;
    }
    for face in [back_face.as_ref(), double_faced_token_alternative.as_ref()]
        .into_iter()
        .flatten()
    {
        if back_face_history(face).reads_last_turn_damage_history() {
            return true;
        }
    }
    if let Some(face) = copied_prepare_face.as_deref() {
        if back_face_history(face).reads_last_turn_damage_history() {
            return true;
        }
    }
    if let Some(faces) = specialize_faces {
        if faces
            .values()
            .any(|face| back_face_history(face).reads_last_turn_damage_history())
        {
            return true;
        }
    }
    if [
        case_state
            .as_ref()
            .and_then(|case| case.solve_condition.as_deref()),
        copied_solve_condition.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(|condition| solve_condition_history(condition).reads_last_turn_damage_history())
    {
        return true;
    }
    if let Some(rider) = exile_from_stack_rider {
        if exiled_spell_rider_history(rider).reads_last_turn_damage_history() {
            return true;
        }
    }
    if chosen_attributes
        .iter()
        .any(chosen_attribute_reads_last_turn_damage)
    {
        return true;
    }
    if let Some(snapshot) = cast_cost_paid_object {
        let CostPaidObjectSnapshot {
            // Ids and the origin/zone tags are provenance only.
            object_id: _,
            lki,
            incarnation: _,
            resolution_read_zone: _,
            cost_origin: _,
        } = snapshot;
        if lki_snapshot_reads(lki) {
            return true;
        }
    }
    if mana_spent_source_snapshots
        .iter()
        .any(mana_spent_source_snapshot_reads)
    {
        return true;
    }
    if protection_start_snapshots
        .values()
        .any(protection_start_snapshot_reads)
        || legacy_protection_start_exempt_attachments
            .values()
            .any(protection_start_snapshot_reads)
    {
        return true;
    }
    if protection_start_grants.iter().any(|grant| {
        let ProtectionStartGrant {
            // Host/key identity provenance only.
            source: _,
            key: _,
            resolved_quality,
        } = grant;
        protection_target_history(resolved_quality).reads_last_turn_damage_history()
    }) {
        return true;
    }
    if protection_provenance.iter().any(|provenance| {
        let ProtectionProvenance {
            quality,
            // The attachment-removal rider is a leaf enum.
            rider: _,
        } = provenance;
        protection_target_history(quality).reads_last_turn_damage_history()
    }) {
        return true;
    }
    let ActivationManaSpend {
        // Spent mana-type tags are leaf values.
        types: _,
        mana_spent_source_snapshots,
    } = mana_spent_to_activate;
    mana_spent_source_snapshots
        .iter()
        .any(mana_spent_source_snapshot_reads)
}

fn mana_spent_source_snapshot_reads(snapshot: &ManaSpentSourceSnapshot) -> bool {
    let ManaSpentSourceSnapshot {
        // The snapshot's source identity is provenance; the LKI carries its
        // keywords and chosen attributes.
        source_id: _,
        lki,
    } = snapshot;
    lki_snapshot_reads(lki)
}

fn protection_start_snapshot_reads(snapshot: &ProtectionStartSnapshot) -> bool {
    let ProtectionStartSnapshot {
        resolved_quality,
        // Controlled-attachment ids are leaf identities.
        attachment_ids: _,
    } = snapshot;
    protection_target_history(resolved_quality).reads_last_turn_damage_history()
}

/// CR 702.148a-b + CR 612: the cleave form snapshot's ability sets.
fn cleave_form_reads_last_turn_damage(form: &CleaveFormState) -> bool {
    let CleaveFormState {
        abilities,
        triggers,
        statics,
        replacements,
        base_abilities,
        base_triggers,
        // Printed origins and base-set instance allocators are leaf provenance.
        base_trigger_printed_origins: _,
        trigger_base_set_instance: _,
        next_trigger_base_set_instance: _,
        base_statics,
        base_replacements,
    } = form;
    abilities
        .iter()
        .any(|def| ability_definition_history(def).reads_last_turn_damage_history())
        || triggers
            .iter_all()
            .any(|entry| trigger_entry_history(entry).reads_last_turn_damage_history())
        || statics
            .iter_all()
            .any(|def| static_definition_history(def).reads_last_turn_damage_history())
        || replacements
            .iter_all()
            .any(|def| replacement_definition_history(def, None).reads_last_turn_damage_history())
        || base_abilities
            .iter()
            .any(|def| ability_definition_history(def).reads_last_turn_damage_history())
        || base_triggers
            .iter()
            .any(|def| trigger_definition_history(def).reads_last_turn_damage_history())
        || base_statics
            .iter()
            .any(|def| static_definition_history(def).reads_last_turn_damage_history())
        || base_replacements
            .iter()
            .any(|def| replacement_definition_history(def, None).reads_last_turn_damage_history())
}

fn chosen_attribute_reads_last_turn_damage(attribute: &ChosenAttribute) -> bool {
    match attribute {
        ChosenAttribute::Keyword(keyword) => {
            keyword_history(keyword).reads_last_turn_damage_history()
        }
        ChosenAttribute::CopiableSnapshot(snapshot) => {
            let LatchedCopiableSnapshot {
                values,
                // Display identity is art routing only.
                display: _,
            } = &**snapshot;
            copiable_values_history(values).reads_last_turn_damage_history()
        }
        // Leaf choices (colors, types, numbers, ids, labels, counters,
        // directions, mana types) carry no AST.
        ChosenAttribute::Color(_)
        | ChosenAttribute::CreatureType(_)
        | ChosenAttribute::BasicLandType(_)
        | ChosenAttribute::CardType(_)
        | ChosenAttribute::OddOrEven(_)
        | ChosenAttribute::CardName(_)
        | ChosenAttribute::Number(_)
        | ChosenAttribute::RevealedNumber(_)
        | ChosenAttribute::Player(_)
        | ChosenAttribute::TwoColors(_)
        | ChosenAttribute::TributeOutcome(_)
        | ChosenAttribute::Label(_)
        | ChosenAttribute::Card(_)
        | ChosenAttribute::Counter(_)
        | ChosenAttribute::Direction(_)
        | ChosenAttribute::NotedManaSpent(_) => false,
    }
}

/// CR 608.2h: an LKI snapshot's keywords and chosen attributes are AST-bearing.
fn lki_snapshot_reads(lki: &LKISnapshot) -> bool {
    let LKISnapshot {
        // Leaf characteristics, display refs, ids, counters, status flags and
        // mana types are inert.
        name: _,
        token_image_ref: _,
        power: _,
        toughness: _,
        base_power: _,
        base_toughness: _,
        mana_value: _,
        controller: _,
        owner: _,
        card_types: _,
        subtypes: _,
        supertypes: _,
        colors: _,
        counters: _,
        tapped: _,
        is_suspected: _,
        was_prepared: _,
        ring_bearer_of: _,
        attachments: _,
        produceable_mana_types: _,
        intensity: _,
        keywords,
        chosen_attributes,
    } = lki;
    keywords
        .iter()
        .any(|keyword| keyword_history(keyword).reads_last_turn_damage_history())
        || chosen_attributes
            .iter()
            .any(chosen_attribute_reads_last_turn_damage)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::*;
    use crate::database::synthesis::synthesize_all;
    use crate::database::CardDatabase;
    use crate::game::ability_scan::trigger_entry_history;
    use crate::game::game_object::{CaseState, CleaveFormState, ProtectionStartKey};
    use crate::game::object_reads::{SnapshotCounters, SnapshotPt};
    use crate::game::printed_cards::{
        rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
    };
    use crate::game::zones::create_object;
    use crate::parser::oracle::parse_oracle_text;
    use crate::types::ability::{
        AbilityCost, AbilityKind, AggregateFunction, CastingPermission, CastingRestriction,
        Comparator, CopiableValues, CopiedNameOrigin, DamageChannel, DamageKindFilter,
        DelayedTriggerCondition, DelayedTriggerLifetime, Effect, ExiledSpellRider, FilterProp,
        ModalChoice, ParsedCondition, PerpetualModification, PtValue, QuantityExpr, QuantityRef,
        ReplacementCondition, ReplacementDefinition, SolveCondition, SpellCastingOption,
        SpellCastingOptionKind, StaticCondition, StaticDefinition, TargetFilter,
        TriggerBaseSetInstanceRef, TriggerCondition, TriggerDefinition, TriggerEntry, TurnWindow,
        TypedFilter,
    };
    use crate::types::card::{CardFace, CleaveVariant, PrintedCardRef};
    use crate::types::card_type::CardType;
    use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
    use crate::types::keywords::{Keyword, ProtectionColorSet, ProtectionTarget};
    use crate::types::layers::ProtectionGrantOccurrence;
    use crate::types::mana::{ManaColor, ManaCost};
    use crate::types::object_data::{BackFaceData, DisplayIdentity};
    use crate::types::player::PlayerId;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::statics::StaticMode;
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::Zone;
    use crate::types::Definitions;

    const COMMAND_THE_STAGE_ORACLE_ID: &str = "13bfc51f-d079-40ef-a4ba-47d06d3150a3";
    const COMMAND_THE_STAGE_ORACLE: &str = "Create a 2/2 colorless Wizard Soldier creature token named Cadet, then put a +1/+1 counter on each other Wizard token you control.\nAt the beginning of each upkeep, if an opponent was dealt noncombat damage last turn, return this card from your graveyard to your hand.";

    fn damage_expr(window: TurnWindow) -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::DamageDealtThisTurn {
                source: Box::new(TargetFilter::Any),
                target: Box::new(TargetFilter::Any),
                aggregate: AggregateFunction::Sum,
                group_by: None,
                damage_kind: DamageKindFilter::NoncombatOnly,
                channel: DamageChannel::Total,
                window,
            },
        }
    }

    fn ability_with(window: TurnWindow) -> crate::types::ability::AbilityDefinition {
        crate::types::ability::AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: damage_expr(window),
                player: TargetFilter::Controller,
            },
        )
    }

    fn trigger_with(window: TurnWindow) -> TriggerDefinition {
        let mut trigger = TriggerDefinition::new(TriggerMode::Phase);
        trigger.condition = Some(TriggerCondition::QuantityComparison {
            lhs: damage_expr(window),
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
        });
        trigger
    }

    fn static_definition_with(window: TurnWindow) -> StaticDefinition {
        let mut def = StaticDefinition::new(StaticMode::Continuous);
        def.condition = Some(StaticCondition::QuantityComparison {
            lhs: damage_expr(window),
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
        });
        def
    }

    fn replacement_with(window: TurnWindow) -> ReplacementDefinition {
        let mut def = ReplacementDefinition::new(ReplacementEvent::Draw);
        def.condition = Some(ReplacementCondition::OnlyIfQuantity {
            lhs: damage_expr(window),
            comparator: Comparator::GE,
            rhs: QuantityExpr::Fixed { value: 1 },
            active_player_req: None,
        });
        def
    }

    fn modal_with(window: TurnWindow) -> ModalChoice {
        ModalChoice {
            min_choices: 1,
            max_choices: 1,
            mode_count: 2,
            mode_costs: vec![ManaCost::generic(2)],
            entwine_cost: Some(Box::new(AbilityCost::PayLife {
                amount: damage_expr(window),
            })),
            ..ModalChoice::default()
        }
    }

    fn back_face_with(window: TurnWindow) -> BackFaceData {
        BackFaceData {
            abilities: vec![ability_with(window)],
            ..BackFaceData::default()
        }
    }

    fn filter_with(window: TurnWindow) -> TargetFilter {
        TargetFilter::Typed(TypedFilter {
            type_filters: vec![],
            controller: None,
            properties: vec![FilterProp::Cmc {
                comparator: Comparator::GE,
                value: damage_expr(window),
            }],
        })
    }

    fn protection_targets(window: TurnWindow) -> [ProtectionTarget; 2] {
        [
            ProtectionTarget::Filter(filter_with(window)),
            ProtectionTarget::EachColor(ProtectionColorSet::ColorsOf(filter_with(window))),
        ]
    }

    fn lki_base() -> LKISnapshot {
        LKISnapshot {
            name: String::new(),
            token_image_ref: None,
            power: SnapshotPt::from(None),
            toughness: SnapshotPt::from(None),
            base_power: SnapshotPt::from(None),
            base_toughness: SnapshotPt::from(None),
            mana_value: 0,
            controller: PlayerId(0),
            owner: PlayerId(0),
            card_types: vec![],
            subtypes: vec![],
            supertypes: vec![],
            keywords: vec![],
            colors: vec![],
            chosen_attributes: vec![],
            counters: SnapshotCounters::default(),
            tapped: false,
            is_suspected: false,
            was_prepared: false,
            ring_bearer_of: None,
            attachments: vec![],
            produceable_mana_types: vec![],
            intensity: 0,
        }
    }

    fn lki_with_keyword(window: TurnWindow) -> LKISnapshot {
        LKISnapshot {
            keywords: vec![Keyword::Mobilize(damage_expr(window))],
            ..lki_base()
        }
    }

    fn lki_with_chosen_keyword(window: TurnWindow) -> LKISnapshot {
        LKISnapshot {
            chosen_attributes: vec![ChosenAttribute::Keyword(Keyword::Mobilize(damage_expr(
                window,
            )))],
            ..lki_base()
        }
    }

    fn copiable_values_with(window: TurnWindow) -> CopiableValues {
        CopiableValues {
            name: String::new(),
            mana_cost: ManaCost::NoCost,
            color: vec![],
            card_types: CardType {
                supertypes: vec![],
                core_types: vec![],
                subtypes: vec![],
            },
            power: None,
            toughness: None,
            perpetual_base_pt: None,
            loyalty: None,
            printed_loyalty: None,
            keywords: vec![],
            abilities: Arc::new(vec![ability_with(window)]),
            trigger_definitions: Arc::new(vec![]),
            trigger_printed_origins: Arc::new(vec![]),
            replacement_definitions: Arc::new(vec![]),
            static_definitions: Arc::new(vec![]),
            room_halves: None,
            prepare_face: None,
            solve_condition: None,
            name_origin: CopiedNameOrigin::Source,
        }
    }

    fn cleave_form_empty() -> CleaveFormState {
        CleaveFormState {
            abilities: Arc::new(vec![]),
            triggers: Definitions::default(),
            statics: Definitions::default(),
            replacements: Definitions::default(),
            base_abilities: Arc::new(vec![]),
            base_triggers: Arc::new(vec![]),
            base_trigger_printed_origins: vec![],
            trigger_base_set_instance: TriggerBaseSetInstanceRef::INITIAL,
            next_trigger_base_set_instance: 2,
            base_statics: Arc::new(vec![]),
            base_replacements: Arc::new(vec![]),
        }
    }

    fn base_object() -> GameObject {
        let mut state = GameState::new_two_player(1);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Subject".to_owned(),
            Zone::Graveyard,
        );
        state
            .objects
            .get(&id)
            .expect("freshly created object")
            .clone()
    }

    fn assert_object_field(name: &str, mutate: impl Fn(&mut GameObject, TurnWindow)) {
        for window in [TurnWindow::LastTurn, TurnWindow::ThisTurn] {
            let mut object = base_object();
            mutate(&mut object, window);
            let flagged = game_object_reads_last_turn_damage(&object);
            if window == TurnWindow::LastTurn {
                assert!(flagged, "{name}: a LastTurn reader must flag");
            } else {
                assert!(!flagged, "{name}: a paired ThisTurn reader must not flag");
            }
        }
    }

    fn synthetic_command_db() -> CardDatabase {
        let parsed = parse_oracle_text(
            COMMAND_THE_STAGE_ORACLE,
            "Command the Stage",
            &[],
            &["Sorcery".to_owned()],
            &[],
        );
        let mut face = CardFace {
            name: "Command the Stage".to_owned(),
            mana_cost: ManaCost::Cost {
                shards: vec![crate::types::mana::ManaCostShard::Red],
                generic: 2,
            },
            card_type: CardType {
                supertypes: vec![],
                core_types: vec![crate::types::card_type::CoreType::Sorcery],
                subtypes: vec![],
            },
            oracle_text: Some(COMMAND_THE_STAGE_ORACLE.to_owned()),
            abilities: parsed.abilities,
            triggers: parsed.triggers,
            static_abilities: parsed.statics,
            replacements: parsed.replacements,
            parse_warnings: parsed.parse_warnings,
            modal: parsed.modal,
            additional_cost: parsed.additional_cost,
            casting_restrictions: parsed.casting_restrictions,
            casting_options: parsed.casting_options,
            solve_condition: parsed.solve_condition,
            strive_cost: parsed.strive_cost,
            scryfall_oracle_id: Some(COMMAND_THE_STAGE_ORACLE_ID.to_owned()),
            ..CardFace::default()
        };
        synthesize_all(&mut face);
        let mut entries = serde_json::Map::new();
        let mut face_json = serde_json::to_value(face).expect("face serializes");
        face_json["face_index"] = serde_json::json!(0);
        entries.insert("command the stage".to_owned(), face_json);
        CardDatabase::from_json_str(&serde_json::Value::Object(entries).to_string())
            .expect("synthetic Command the Stage database imports")
    }

    #[test]
    fn rehydrated_command_the_stage_face_is_detected_only_after_card_db_rehydration() {
        let db = synthetic_command_db();
        let printed_ref = PrintedCardRef {
            oracle_id: COMMAND_THE_STAGE_ORACLE_ID.to_owned(),
            face_name: "Command the Stage".to_owned(),
        };
        let face = db
            .get_face_by_printed_ref(&printed_ref)
            .expect("REACH: the synthetic DB resolves the fixture printed ref");
        assert!(
            !face.triggers.is_empty(),
            "REACH: the DB face carries the synthesized graveyard trigger"
        );

        let mut state = GameState::new_two_player(21);
        let command = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Command the Stage".to_owned(),
            Zone::Graveyard,
        );
        {
            let object = state.objects.get_mut(&command).expect("command object");
            object.printed_ref = Some(printed_ref.clone());
            object.base_printed_ref = Some(printed_ref);
            assert!(
                object.trigger_definitions.iter_all().next().is_none(),
                "REACH: the saved object carries no trigger definitions"
            );
        }
        assert!(
            !state_has_last_turn_damage_history_reader(&state),
            "before rehydration the saved object has no LastTurn reader"
        );

        rehydrate_game_from_card_db_with_finalization(
            &mut state,
            &db,
            CardDbRehydrationFinalization::Defer,
        );
        let object = state.objects.get(&command).expect("command object");
        assert!(
            object.trigger_definitions.iter_all().next().is_some(),
            "REACH: current card-DB rehydration installed the graveyard trigger"
        );
        assert!(
            object
                .trigger_definitions
                .iter_all()
                .any(|entry| trigger_entry_history(entry).reads_last_turn_damage_history()),
            "the rehydrated trigger reads last-turn damage history"
        );
        assert!(
            state_has_last_turn_damage_history_reader(&state),
            "after rehydration the current DB face's LastTurn reader is detected"
        );
    }

    #[test]
    fn every_object_face_ast_field_flags_last_turn_and_ignores_this_turn() {
        assert_object_field("perpetual_mods", |object, window| {
            object.perpetual_mods = vec![PerpetualModification::ModifyPowerToughness {
                power: damage_expr(window),
                toughness: QuantityExpr::Fixed { value: 0 },
                keywords: vec![],
            }];
        });
        for field in ["keywords", "base_keywords", "cast_spell_keywords"] {
            assert_object_field(field, |object, window| {
                let keyword = Keyword::Mobilize(damage_expr(window));
                match field {
                    "keywords" => object.keywords = vec![keyword],
                    "base_keywords" => object.base_keywords = vec![keyword],
                    "cast_spell_keywords" => object.cast_spell_keywords = vec![keyword],
                    _ => unreachable!(),
                }
            });
        }
        for field in ["abilities", "base_abilities"] {
            assert_object_field(field, |object, window| {
                let abilities = Arc::new(vec![ability_with(window)]);
                match field {
                    "abilities" => object.abilities = abilities,
                    "base_abilities" => object.base_abilities = abilities,
                    _ => unreachable!(),
                }
            });
        }
        assert_object_field("trigger_definitions", |object, window| {
            object.trigger_definitions =
                Definitions::from(vec![TriggerEntry::unmaterialized_legacy(trigger_with(
                    window,
                ))]);
        });
        assert_object_field("base_trigger_definitions", |object, window| {
            object.base_trigger_definitions = Arc::new(vec![trigger_with(window)]);
        });
        for field in ["replacement_definitions", "base_replacement_definitions"] {
            assert_object_field(field, |object, window| {
                let replacement = replacement_with(window);
                match field {
                    "replacement_definitions" => {
                        object.replacement_definitions = Definitions::from(vec![replacement]);
                    }
                    "base_replacement_definitions" => {
                        object.base_replacement_definitions = Arc::new(vec![replacement]);
                    }
                    _ => unreachable!(),
                }
            });
        }
        for field in ["static_definitions", "base_static_definitions"] {
            assert_object_field(field, |object, window| {
                let static_def = static_definition_with(window);
                match field {
                    "static_definitions" => {
                        object.static_definitions = Definitions::from(vec![static_def]);
                    }
                    "base_static_definitions" => {
                        object.base_static_definitions = Arc::new(vec![static_def]);
                    }
                    _ => unreachable!(),
                }
            });
        }
        assert_object_field("cleave_variant", |object, window| {
            object.cleave_variant = Some(CleaveVariant {
                abilities: vec![ability_with(window)],
                triggers: vec![],
                static_abilities: vec![],
                replacements: vec![],
            });
        });
        for field in [
            "abilities",
            "triggers",
            "statics",
            "replacements",
            "base_abilities",
            "base_triggers",
            "base_statics",
            "base_replacements",
        ] {
            assert_object_field(&format!("cleave_form.{field}"), |object, window| {
                let mut form = cleave_form_empty();
                match field {
                    "abilities" => form.abilities = Arc::new(vec![ability_with(window)]),
                    "triggers" => {
                        form.triggers =
                            Definitions::from(vec![TriggerEntry::unmaterialized_legacy(
                                trigger_with(window),
                            )]);
                    }
                    "statics" => {
                        form.statics = Definitions::from(vec![static_definition_with(window)]);
                    }
                    "replacements" => {
                        form.replacements = Definitions::from(vec![replacement_with(window)]);
                    }
                    "base_abilities" => {
                        form.base_abilities = Arc::new(vec![ability_with(window)]);
                    }
                    "base_triggers" => {
                        form.base_triggers = Arc::new(vec![trigger_with(window)]);
                    }
                    "base_statics" => {
                        form.base_statics = Arc::new(vec![static_definition_with(window)]);
                    }
                    "base_replacements" => {
                        form.base_replacements = Arc::new(vec![replacement_with(window)]);
                    }
                    _ => unreachable!(),
                }
                object.cleave_form = Some(form);
            });
        }
        assert_object_field("modal", |object, window| {
            object.modal = Some(modal_with(window));
        });
        assert_object_field("additional_cost", |object, window| {
            object.additional_cost = Some(crate::types::ability::AdditionalCost::Required(
                AbilityCost::PayLife {
                    amount: damage_expr(window),
                },
            ));
        });
        assert_object_field("casting_restrictions", |object, window| {
            object.casting_restrictions = vec![CastingRestriction::RequiresCondition {
                condition: Some(ParsedCondition::QuantityComparison {
                    lhs: damage_expr(window),
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 1 },
                }),
            }];
        });
        assert_object_field("casting_options", |object, window| {
            object.casting_options = vec![SpellCastingOption {
                kind: SpellCastingOptionKind::AlternativeCost,
                cost: Some(AbilityCost::PayLife {
                    amount: damage_expr(window),
                }),
                condition: None,
            }];
        });
        assert_object_field("casting_permissions", |object, window| {
            object.casting_permissions = vec![CastingPermission::ExileWithAltAbilityCost {
                cost: AbilityCost::PayLife {
                    amount: damage_expr(window),
                },
                constraint: None,
                granted_to: None,
                duration: None,
                source_id: None,
                cast_cost_modifier: None,
            }];
        });
        for field in [
            "back_face",
            "double_faced_token_alternative",
            "copied_prepare_face",
            "specialize_faces",
        ] {
            assert_object_field(field, |object, window| {
                let face = back_face_with(window);
                match field {
                    "back_face" => object.back_face = Some(face),
                    "double_faced_token_alternative" => {
                        object.double_faced_token_alternative = Some(face);
                    }
                    "copied_prepare_face" => {
                        object.copied_prepare_face = Some(Arc::new(face));
                    }
                    "specialize_faces" => {
                        object.specialize_faces = Some(HashMap::from([(ManaColor::Blue, face)]));
                    }
                    _ => unreachable!(),
                }
            });
        }
        assert_object_field("case_state", |object, window| {
            object.case_state = Some(CaseState {
                is_solved: false,
                solve_condition: Some(Arc::new(SolveCondition::Condition {
                    condition: StaticCondition::QuantityComparison {
                        lhs: damage_expr(window),
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 1 },
                    },
                })),
            });
        });
        assert_object_field("copied_solve_condition", |object, window| {
            object.copied_solve_condition = Some(Arc::new(SolveCondition::Condition {
                condition: StaticCondition::QuantityComparison {
                    lhs: damage_expr(window),
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 1 },
                },
            }));
        });
        assert_object_field("exile_from_stack_rider", |object, window| {
            object.exile_from_stack_rider = Some(ExiledSpellRider::ReturnTo {
                destination: Zone::Hand,
                timing: DelayedTriggerCondition::WhenNextEvent {
                    trigger: Box::new(trigger_with(window)),
                    or_trigger: None,
                    lifetime: DelayedTriggerLifetime::Persistent,
                },
            });
        });
        assert_object_field("chosen_attributes.Keyword", |object, window| {
            object.chosen_attributes = vec![ChosenAttribute::Keyword(Keyword::Mobilize(
                damage_expr(window),
            ))];
        });
        assert_object_field("chosen_attributes.CopiableSnapshot", |object, window| {
            object.chosen_attributes = vec![ChosenAttribute::CopiableSnapshot(Box::new(
                LatchedCopiableSnapshot {
                    values: copiable_values_with(window),
                    display: DisplayIdentity::default(),
                },
            ))];
        });
        for (field, lki_builder) in [
            (
                "cast_cost_paid_object.lki.keywords",
                (|window| lki_with_keyword(window)) as fn(TurnWindow) -> LKISnapshot,
            ),
            ("cast_cost_paid_object.lki.chosen", lki_with_chosen_keyword),
            ("mana_spent_source_snapshots.lki.keywords", lki_with_keyword),
            (
                "mana_spent_source_snapshots.lki.chosen",
                lki_with_chosen_keyword,
            ),
        ] {
            assert_object_field(field, |object, window| {
                let lki = lki_builder(window);
                if field.starts_with("cast_cost_paid_object") {
                    object.cast_cost_paid_object = Some(CostPaidObjectSnapshot {
                        object_id: ObjectId(1),
                        lki,
                        incarnation: 0,
                        resolution_read_zone: None,
                        cost_origin: Default::default(),
                    });
                } else {
                    object.mana_spent_source_snapshots = vec![ManaSpentSourceSnapshot {
                        source_id: ObjectId(1),
                        lki,
                    }];
                }
            });
        }
        assert_object_field("mana_spent_to_activate.lki.keywords", |object, window| {
            object.mana_spent_to_activate = ActivationManaSpend {
                types: vec![],
                mana_spent_source_snapshots: vec![ManaSpentSourceSnapshot {
                    source_id: ObjectId(1),
                    lki: lki_with_keyword(window),
                }],
            };
        });
        assert_object_field("mana_spent_to_activate.lki.chosen", |object, window| {
            object.mana_spent_to_activate = ActivationManaSpend {
                types: vec![],
                mana_spent_source_snapshots: vec![ManaSpentSourceSnapshot {
                    source_id: ObjectId(1),
                    lki: lki_with_chosen_keyword(window),
                }],
            };
        });
        for field in [
            "protection_start_snapshots",
            "legacy_protection_start_exempt_attachments",
            "protection_start_grants",
            "protection_provenance",
        ] {
            assert_object_field(field, |object, window| {
                let targets = protection_targets(window);
                match field {
                    "protection_start_snapshots" => {
                        object.protection_start_snapshots = targets
                            .into_iter()
                            .enumerate()
                            .map(|(index, resolved_quality)| {
                                (
                                    ProtectionStartKey {
                                        occurrence: ProtectionGrantOccurrence::Static {
                                            definition_index: index,
                                        },
                                        mod_index: 0,
                                        host: ObjectIncarnationRef::of(ObjectId(1), 0),
                                    },
                                    ProtectionStartSnapshot {
                                        resolved_quality,
                                        attachment_ids: vec![],
                                    },
                                )
                            })
                            .collect();
                    }
                    "legacy_protection_start_exempt_attachments" => {
                        object.legacy_protection_start_exempt_attachments = targets
                            .into_iter()
                            .enumerate()
                            .map(|(index, resolved_quality)| {
                                (
                                    (index, 0, ObjectId(1)),
                                    ProtectionStartSnapshot {
                                        resolved_quality,
                                        attachment_ids: vec![],
                                    },
                                )
                            })
                            .collect();
                    }
                    "protection_start_grants" => {
                        object.protection_start_grants = targets
                            .into_iter()
                            .map(|resolved_quality| ProtectionStartGrant {
                                source: ObjectId(1),
                                key: ProtectionStartKey {
                                    occurrence: ProtectionGrantOccurrence::Static {
                                        definition_index: 0,
                                    },
                                    mod_index: 0,
                                    host: ObjectIncarnationRef::of(ObjectId(1), 0),
                                },
                                resolved_quality,
                            })
                            .collect();
                    }
                    "protection_provenance" => {
                        object.protection_provenance = targets
                            .into_iter()
                            .map(|quality| ProtectionProvenance {
                                quality,
                                rider: None,
                            })
                            .collect();
                    }
                    _ => unreachable!(),
                }
            });
        }
    }

    #[test]
    fn card_face_registry_and_booster_shelf_flag_last_turn_faces() {
        let mut state = GameState::new_two_player(31);
        let face = CardFace {
            name: "Command the Stage".to_owned(),
            triggers: vec![trigger_with(TurnWindow::LastTurn)],
            ..CardFace::default()
        };
        assert!(!face.triggers.is_empty(), "REACH: face carries a trigger");
        state.card_face_registry = Arc::new(HashMap::from([(
            "command the stage".to_owned(),
            face.clone(),
        )]));
        assert!(
            state_has_last_turn_damage_history_reader(&state),
            "card_face_registry LastTurn face must flag"
        );

        let mut this_turn = GameState::new_two_player(31);
        this_turn.card_face_registry = Arc::new(HashMap::from([(
            "command the stage".to_owned(),
            CardFace {
                name: "Command the Stage".to_owned(),
                triggers: vec![trigger_with(TurnWindow::ThisTurn)],
                ..CardFace::default()
            },
        )]));
        assert!(!state_has_last_turn_damage_history_reader(&this_turn));

        let mut products = GameState::new_two_player(31);
        products.booster_shelf = Arc::new(BoosterShelf::Products(vec![BoosterProduct {
            set_code: "TST".to_owned(),
            commons: vec![face.clone()],
            uncommons: vec![],
            rares: vec![],
            mythics: vec![],
        }]));
        assert!(
            state_has_last_turn_damage_history_reader(&products),
            "Products shelf LastTurn face must flag"
        );

        let mut cube = GameState::new_two_player(31);
        cube.booster_shelf = Arc::new(BoosterShelf::Cube(vec![face]));
        assert!(
            state_has_last_turn_damage_history_reader(&cube),
            "Cube shelf LastTurn face must flag"
        );

        let mut empty = GameState::new_two_player(31);
        empty.card_face_registry = Arc::new(HashMap::from([(
            "reader free".to_owned(),
            CardFace::default(),
        )]));
        empty.booster_shelf = Arc::new(BoosterShelf::Products(vec![BoosterProduct {
            set_code: "TST".to_owned(),
            commons: vec![CardFace::default()],
            uncommons: vec![],
            rares: vec![],
            mythics: vec![],
        }]));
        assert!(!state_has_last_turn_damage_history_reader(&empty));

        let mut power = GameState::new_two_player(31);
        power.card_face_registry = Arc::new(HashMap::from([(
            "pt face".to_owned(),
            CardFace {
                power: Some(PtValue::Quantity(damage_expr(TurnWindow::LastTurn))),
                ..CardFace::default()
            },
        )]));
        assert!(
            state_has_last_turn_damage_history_reader(&power),
            "CardFace.power PtValue::Quantity LastTurn must flag"
        );

        let mut toughness = GameState::new_two_player(31);
        toughness.card_face_registry = Arc::new(HashMap::from([(
            "pt face".to_owned(),
            CardFace {
                toughness: Some(PtValue::Quantity(damage_expr(TurnWindow::LastTurn))),
                ..CardFace::default()
            },
        )]));
        assert!(
            state_has_last_turn_damage_history_reader(&toughness),
            "CardFace.toughness PtValue::Quantity LastTurn must flag"
        );

        let mut pt_this_turn = GameState::new_two_player(31);
        pt_this_turn.card_face_registry = Arc::new(HashMap::from([(
            "pt face".to_owned(),
            CardFace {
                power: Some(PtValue::Quantity(damage_expr(TurnWindow::ThisTurn))),
                toughness: Some(PtValue::Quantity(damage_expr(TurnWindow::ThisTurn))),
                ..CardFace::default()
            },
        )]));
        assert!(!state_has_last_turn_damage_history_reader(&pt_this_turn));
    }

    #[test]
    fn checkpoint_objects_are_scanned_without_main_state_reader() {
        let mut main = GameState::new_two_player(41);
        let main_object = create_object(
            &mut main,
            CardId(1),
            PlayerId(0),
            "Main board object".to_owned(),
            Zone::Graveyard,
        );
        main.objects
            .get_mut(&main_object)
            .expect("main object")
            .keywords = vec![Keyword::Mobilize(damage_expr(TurnWindow::ThisTurn))];
        assert!(!state_has_last_turn_damage_history_reader(&main));
        assert_eq!(
            main.objects.len(),
            1,
            "REACH: main state has a plain object"
        );

        let mut checkpoint = GameState::new_two_player(41);
        let checkpoint_object = create_object(
            &mut checkpoint,
            CardId(1),
            PlayerId(0),
            "Checkpoint board object".to_owned(),
            Zone::Graveyard,
        );
        checkpoint
            .objects
            .get_mut(&checkpoint_object)
            .expect("checkpoint object")
            .abilities = Arc::new(vec![ability_with(TurnWindow::LastTurn)]);
        assert!(
            state_has_last_turn_damage_history_reader(&checkpoint),
            "checkpoint object with a LastTurn reader must be detected"
        );

        let mut this_turn = checkpoint.clone();
        this_turn
            .objects
            .get_mut(&checkpoint_object)
            .expect("checkpoint object")
            .abilities = Arc::new(vec![ability_with(TurnWindow::ThisTurn)]);
        assert!(!state_has_last_turn_damage_history_reader(&this_turn));
    }

    #[test]
    fn this_turn_and_reader_free_objects_do_not_flag() {
        let mut state = GameState::new_two_player(51);
        let object_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Reader-free object".to_owned(),
            Zone::Battlefield,
        );
        {
            let object = state.objects.get_mut(&object_id).expect("object");
            object.abilities = Arc::new(vec![ability_with(TurnWindow::ThisTurn)]);
            object.keywords = vec![Keyword::Mobilize(damage_expr(TurnWindow::ThisTurn))];
            object.trigger_definitions =
                Definitions::from(vec![TriggerEntry::unmaterialized_legacy(trigger_with(
                    TurnWindow::ThisTurn,
                ))]);
            object.static_definitions =
                Definitions::from(vec![static_definition_with(TurnWindow::ThisTurn)]);
            object.replacement_definitions =
                Definitions::from(vec![replacement_with(TurnWindow::ThisTurn)]);
            object.modal = Some(modal_with(TurnWindow::ThisTurn));
        }
        assert!(
            !state.objects[&object_id].abilities.is_empty(),
            "REACH: object carries populated AST"
        );
        assert!(!state_has_last_turn_damage_history_reader(&state));

        let mut swapped = state.clone();
        let object = swapped.objects.get_mut(&object_id).expect("object");
        object.abilities = Arc::new(vec![ability_with(TurnWindow::LastTurn)]);
        assert!(
            state_has_last_turn_damage_history_reader(&swapped),
            "swapping the same carrier to LastTurn must flag"
        );
    }

    /// Removes the "created with" property from the saved permanent `id`, as an older writer
    /// left it.
    fn age_permanent(state: &mut GameState, id: ObjectId) {
        let mut saved = serde_json::to_value(&state.objects[&id]).unwrap();
        crate::game::exile_links::legacy_token_link_tests::strip_created_with(&mut saved);
        *state.objects.get_mut(&id).unwrap() = serde_json::from_value(saved).unwrap();
        assert!(!own_definitions_read_created_tokens(&state.objects[&id]));
    }

    /// CR 607.2c: the scan finds the "created with" ability of every card in the class.
    #[test]
    fn created_with_scan_covers_the_class() {
        let db = crate::test_support::load_fixture();
        for (name, reads) in [
            ("Arcane Artisan", true),
            ("Dual Nature", true),
            ("Faerie Artisans", true),
            ("Form of the Stax Player", true),
            ("Saproling Burst", true),
            ("Tetravus", true),
            ("Tombstone Stairwell", true),
            ("Raise the Alarm", false),
        ] {
            let face = db.get_face_by_name(name).expect("a fixture card");
            assert_eq!(
                card_face_history(face).reads_created_with_source(),
                reads,
                "{name}"
            );
        }
    }

    /// CR 607.2c: whether an older save's Faerie Artisans has, or will get on a later load, the
    /// ability that reads the token link. Each one is aged, then refreshed by the real restore
    /// step.
    #[test]
    fn older_permanent_reads_created_tokens_once_its_face_is_refreshed() {
        use crate::game::effects::turn_face_down::turn_permanent_face_down;
        use crate::game::game_object::{PhaseOutCause, PhaseStatus};
        use crate::game::merge::{merge_object_onto, MergeSide};
        use crate::game::scenario::{GameScenario, P0};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::ability::{FaceDownProfile, PerpetualModification};

        #[derive(Debug, Clone, Copy)]
        enum Shape {
            Ordinary,
            PhasedOut,
            Edited,
            Token,
            FaceDown(FaceDownCause),
            Under(MergeSide),
            FaceDownUnderGemrazer,
        }
        let db = crate::test_support::load_fixture();
        for (shape, reads) in [
            (Shape::Ordinary, true),
            (Shape::PhasedOut, true),
            (Shape::Edited, false),
            (Shape::Token, false),
            (Shape::FaceDown(FaceDownCause::TurnedFaceDown), true),
            (Shape::FaceDown(FaceDownCause::Manifest), false),
            (Shape::FaceDown(FaceDownCause::Morph), false),
            (Shape::FaceDown(FaceDownCause::Cloak), false),
            (Shape::FaceDown(FaceDownCause::Disguise), false),
            // The side is Gemrazer's: on top of the Artisans, or under it.
            (Shape::Under(MergeSide::Top), false),
            (Shape::Under(MergeSide::Bottom), true),
            (Shape::FaceDownUnderGemrazer, false),
        ] {
            let mut scenario = GameScenario::new();
            let id = scenario.add_real_card(P0, "Faerie Artisans", Zone::Battlefield, &db);
            let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, &db);
            let mut state = scenario.build().state().clone();
            age_permanent(&mut state, id);
            let mut events = Vec::new();
            let turn_down = |state: &mut GameState, cause, events: &mut Vec<_>| {
                let profile = FaceDownProfile {
                    cause,
                    ..FaceDownProfile::vanilla_2_2()
                };
                assert!(turn_permanent_face_down(state, id, &profile, events));
            };
            match shape {
                Shape::Ordinary => {}
                Shape::PhasedOut => {
                    state.objects.get_mut(&id).unwrap().phase_status = PhaseStatus::PhasedOut {
                        cause: PhaseOutCause::Directly,
                    }
                }
                Shape::Edited => {
                    let edit = PerpetualModification::SetBasePowerToughness {
                        power: 3,
                        toughness: 3,
                    };
                    let object = state.objects.get_mut(&id).unwrap();
                    object.apply_perpetual_modification(&edit, &[]);
                    assert!(!object.perpetual_mods.is_empty(), "reach: edited");
                }
                Shape::Token => state.objects.get_mut(&id).unwrap().is_token = true,
                Shape::FaceDown(cause) => turn_down(&mut state, cause, &mut events),
                Shape::Under(side) => {
                    assert!(merge_object_onto(
                        &mut state,
                        gemrazer,
                        id,
                        side,
                        &mut events
                    ));
                }
                Shape::FaceDownUnderGemrazer => {
                    turn_down(&mut state, FaceDownCause::TurnedFaceDown, &mut events);
                    assert!(merge_object_onto(
                        &mut state,
                        gemrazer,
                        id,
                        MergeSide::Top,
                        &mut events
                    ));
                }
            }
            crate::game::layers::flush_layers(&mut state);
            crate::game::rehydrate_game_from_card_db_with_finalization(
                &mut state,
                &db,
                crate::game::CardDbRehydrationFinalization::Defer,
            );
            assert_eq!(
                permanent_may_read_created_tokens(&state.objects[&id], Some(&db)),
                reads,
                "{shape:?}"
            );
        }
    }
}
