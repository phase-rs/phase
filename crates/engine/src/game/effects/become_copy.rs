use crate::database::synthesis::{
    install_changeling_cda_for_keywords, install_copy_exception_equip_ability,
};
use crate::game::effects::token_copy::{
    copies_own_source, copy_source, CopySource, CopySourceReferent,
};
use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::game_object::DisplayIdentity;
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::layers::{remove_subtype_set, subtype_matches_core_types};
use crate::game::printed_cards::ensure_keyword_triggers_for_copiable_values;
use crate::types::ability::{
    AbilityDefinition, AbilityProvenance, AnnouncedThisAbility, CharacteristicSetRef,
    ContinuousModification, CopiableValues, CopyEffectInstanceRef, CopyRecipient,
    CostPaidObjectSnapshot, Duration, Effect, EffectError, EffectKind, ResolvedAbility,
    StaticDefinition, TargetChoiceTiming, TargetFilter, TargetRef, TriggerDefinition,
    TriggerDefinitionOccurrenceRef, TriggerDefinitionRef, TriggerPrintedOrigin,
};
use crate::types::card::PrintedLoyalty;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    AbilityUsageKey, GameState, PendingCounterAddition, PendingEffectResolved, StackEntry,
    TransientContinuousEffectBindings,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::keywords::Keyword;
use crate::types::player::PlayerId;
use crate::types::proposed_event::CounterCause;

/// CR 400.7j + CR 608.2c: "that card" in a copy that follows a move is the one
/// object the move put there. It becomes the copy step's own target, so an
/// event referent can't stand in for it.
pub(crate) fn bind_moved_pick(
    chain: &mut ResolvedAbility,
    source_id: ObjectId,
    moved: &CostPaidObjectSnapshot,
) {
    if chain.source_id != source_id
        || !chain.targets.is_empty()
        || !matches!(
            chain.effect,
            Effect::BecomeCopy {
                target: TargetFilter::ParentTarget,
                ..
            }
        )
    {
        return;
    }
    chain.replace_target_occurrences(vec![(
        TargetRef::Object(moved.object_id),
        Some(ObjectIncarnationRef::of(moved.object_id, moved.incarnation)),
    )]);
}

/// CR 607.2a + CR 115.10a: "a card exiled with it" is an untargeted
/// choice for the controller's optional self-copy. Once accepted, the
/// instruction keeps its resolution timing until the card is bound.
pub(super) fn linked_copy_filter(ability: &ResolvedAbility) -> Option<&TargetFilter> {
    let Effect::BecomeCopy {
        recipient: CopyRecipient::Source,
        target,
        ..
    } = &ability.effect
    else {
        return None;
    };
    (target.references_exiled_by_source()
        && ability.targets.is_empty()
        && ability.illegal_local_target_slots.is_empty()
        && !ability.has_authoritative_empty_binding()
        && ability.multi_target.is_none()
        && !ability.optional_targeting
        && ability.distribution.is_none()
        && ability.optional_for.is_none()
        && (ability.optional || ability.target_choice_timing == TargetChoiceTiming::Resolution)
        && crate::types::ability::optional_addressee_is_always_controller(
            &ability.effect,
            ability.optional_player.as_ref(),
            false,
        ))
    .then_some(target)
}

/// CR 400.7 + CR 702.26b: only the original, phased-in permanent can
/// become the copy. CR 113.8 + CR 800.4a: a departed trigger controller
/// cannot make a choice, even if the permanent and a single card remain.
pub(super) fn linked_copy_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<Vec<ObjectId>> {
    let filter = linked_copy_filter(ability)?;
    if !crate::game::players::is_alive(state, ability.controller)
        || !ability.source_is_current(state)
        || !state
            .objects
            .get(&ability.source_id)
            .is_some_and(|o| o.is_phased_in_permanent())
    {
        return Some(Vec::new());
    }
    let mut cards = super::resolved_battlefield_object_ids(state, ability, filter);
    // CR 800.4a: a departed owner's cards leave the game even though
    // their records remain in exile.
    cards.retain(|id| {
        state
            .objects
            .get(id)
            .is_some_and(|card| crate::game::players::is_alive(state, card.owner))
    });
    Some(cards)
}

/// CR 608.2d: an empty linked pool leaves no legal copy to accept.
pub(super) fn linked_copy_is_infeasible(
    state: &GameState,
    ability: &ResolvedAbility,
    pending: Option<&StackEntry>,
) -> bool {
    let Some(entry) = pending else {
        return linked_copy_candidates(state, ability).is_some_and(|cards| cards.is_empty());
    };
    if linked_copy_filter(ability).is_none() {
        return false;
    }
    // CR 607.2a + CR 608.2h: read later exiles through the pending
    // trigger's own link, just as when it actually resolves.
    let Some((board, prepared)) = super::stack_reach::resolution_board(state, entry, ability)
    else {
        return true;
    };
    linked_copy_candidates(&board, &prepared).is_none_or(|cards| cards.is_empty())
}

/// CR 707.2 / CR 613.1a: Become a copy of the selected object via a layer-1 copy effect.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // CR 609.3: if a departure left the choice with no legal card,
    // the shared choice handler could neither bind a card nor ask for one.
    if super::awaits_resolution_object_choice(ability) {
        return Ok(());
    }
    let (recipient, duration, additional_modifications) = match &ability.effect {
        Effect::BecomeCopy {
            recipient,
            duration,
            additional_modifications,
            ..
        } => (
            recipient.clone(),
            duration
                .clone()
                .or(ability.duration.clone())
                .unwrap_or(Duration::Permanent),
            additional_modifications.clone(),
        ),
        // CR 707.2: a non-`BecomeCopy` effect reaching this resolver has no
        // recipient axis of its own, so the copy lands on the ability's own
        // source — the same default `CopyRecipient::Source` encodes.
        _ => (
            crate::types::ability::CopyRecipient::Source,
            ability.duration.clone().unwrap_or(Duration::Permanent),
            Vec::new(),
        ),
    };

    // CR 707.2 + CR 608.2h: the copy source is read once, through the
    // copy-source authority. "It becomes a copy of this creature" (`SelfRef`,
    // The Flood of Mars) copies the ability's own source, with its last-known
    // copiable values once it has left. The object slot otherwise holds
    // the declared target or the card chosen on resolution (CR 608.2d).
    let source = if copies_own_source(&ability.effect) {
        copy_source(state, ability, CopySourceReferent::OwnSource)
            .ok_or(EffectError::ObjectNotFound(ability.source_id))?
    } else {
        let target_id = ability
            .targets
            .iter()
            .filter_map(|t| match t {
                TargetRef::Object(id) => Some(*id),
                TargetRef::Player(_) => None,
            })
            // CR 115.1 + CR 601.2c: when the RECIPIENT is itself an announced target
            // (Shuri: "Target artifact you control becomes a copy of a second target
            // artifact you control"), it was declared FIRST, so the copy source is
            // the SECOND declared object. `become_copy_copy_source_target_index` is
            // derived from the same authority the slot builder uses, so this index
            // cannot drift from the surfaced slot order. Mirrors
            // `fight::resolve_fight_fighters`.
            .nth(crate::game::ability_utils::become_copy_copy_source_target_index(&ability.effect))
            .ok_or_else(|| EffectError::MissingParam("BecomeCopy requires a target".to_string()))?;
        copy_source(state, ability, CopySourceReferent::Object(target_id))
            .ok_or(EffectError::ObjectNotFound(target_id))?
    };

    if matches!(recipient, CopyRecipient::Exchange) {
        return resolve_copy_exchange(
            state,
            ability,
            source,
            duration,
            additional_modifications,
            events,
        );
    }

    // Display identity follows the copy: carry the source's image routing so the
    // copying object renders the copied source's art. Not a CR 707.2 copiable
    // value (kept off `CopiableValues`); rides on the modification so it reverts
    // with the effect. The authority supplies it with the values.
    //
    // CR 111.1 + CR 707.2: when the source is a true token, `printed_ref` is
    // `None` and the token's art lives only in the token database — so capture
    // `display_source` + `token_image_ref` too, otherwise a copy-of-token (e.g.
    // Mockingbird copying a Rabbit token) is stranded on the real-card name path
    // for a name that has no real-card printing and renders blank.
    let copy = PrecomputedCopyValues {
        source_id: ability.source_id,
        controller: ability.controller,
        duration_subject: source.incarnation,
        duration,
        values: source.values,
        display: source.display,
        additional_modifications,
        effect_kind: EffectKind::from(&ability.effect),
    };

    apply_copy_values_to_recipients(state, ability, &recipient, copy, events)
}

/// CR 707.2 + CR 707.2b: the ability's source and `chosen` become copies of each
/// other (Kallist Rhoka; see [`CopyRecipient::Exchange`] for the reading). Both
/// copiable-value sets are read before either copy is installed, so the second
/// copy never reads what the first one wrote (CR 707.3).
///
/// CR 609.3: each half happens if it can. The source may have left the zone the
/// ability captured it in (Kallist countered with its cast trigger on the
/// stack); it then becomes nothing, and the chosen permanent still copies its
/// last-known copiable values (CR 608.2h). The text says "becomes a copy", not
/// "exchange", so CR 701.12a's all-or-nothing rule doesn't apply.
fn resolve_copy_exchange(
    state: &mut GameState,
    ability: &ResolvedAbility,
    chosen: CopySource,
    duration: Duration,
    additional_modifications: Vec<ContinuousModification>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let own = copy_source(state, ability, CopySourceReferent::OwnSource);
    let chosen_id = chosen.incarnation.object_id;
    let source_is_current = ability.source_is_current(state);

    let mut install = |recipient: ObjectId, copied: CopySource| {
        let duration_subject = state
            .objects
            .get(&recipient)
            .map(ObjectIncarnationRef::from_object)
            .ok_or(EffectError::ObjectNotFound(recipient))?;
        apply_precomputed_copy_values(
            state,
            recipient,
            PrecomputedCopyValues {
                source_id: ability.source_id,
                controller: ability.controller,
                duration_subject,
                duration: duration.clone(),
                values: copied.values,
                display: copied.display,
                additional_modifications: additional_modifications.clone(),
                effect_kind: EffectKind::from(&ability.effect),
            },
            events,
        )
    };
    if source_is_current {
        install(ability.source_id, chosen)?;
    }
    if let Some(own) = own {
        install(chosen_id, own)?;
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct PrecomputedCopyValues {
    pub source_id: ObjectId,
    pub controller: PlayerId,
    /// CR 611.2b: the concrete object a target- or recipient-relative
    /// `ForAsLongAs` duration tracks. For self-copy effects this is the copy
    /// target; for effects applied to another recipient (Assimilation Aegis), this
    /// is the recipient while `values` carries the copied object's characteristics.
    pub duration_subject: ObjectIncarnationRef,
    pub duration: Duration,
    pub values: CopiableValues,
    pub display: DisplayIdentity,
    pub additional_modifications: Vec<ContinuousModification>,
    pub effect_kind: EffectKind,
}

/// CR 707.2 + CR 613.1a: Install a precomputed copiable-values payload as a
/// layer-1 copy effect on one concrete recipient. This is shared by ordinary
/// `BecomeCopy` resolution and pre-entry copy replacements, whose copied
/// values were chosen earlier in the replacement pipeline (CR 614.12a).
pub(crate) fn apply_precomputed_copy_values(
    state: &mut GameState,
    recipient_id: ObjectId,
    copy: PrecomputedCopyValues,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    install_copy_values(state, recipient_id, copy, &[], events)
}

/// CR 707.2 + CR 613.1a + CR 707.9a: install one copy effect on one recipient,
/// with "this ability" (`this_ability`) already bound by the resolving ability
/// (see [`bind_this_ability`]). Callers with no resolving ability pass `&[]`.
fn install_copy_values(
    state: &mut GameState,
    recipient_id: ObjectId,
    copy: PrecomputedCopyValues,
    this_ability: &[ThisAbility],
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let PrecomputedCopyValues {
        source_id,
        controller,
        duration_subject,
        duration,
        mut values,
        display,
        additional_modifications,
        effect_kind,
    } = copy;

    let classified_modifications: Vec<_> = additional_modifications
        .iter()
        .map(CopyExceptionOperation::classify)
        .collect();

    // CR 202.1b + CR 707.9: "except it has no mana cost" is a copy-value
    // exception consumed at resolution — strip the copied mana cost from the
    // values themselves so the continuous copy carries mana value 0 on every
    // layer pass (BecomeCopy re-applies `CopyValues` each pass; a one-shot bake
    // would be overwritten). Mirrors token_copy.rs, which bakes the strip into
    // the freshly created token's base mana cost.
    //
    // `CopyExceptionOperation::classify` is the sole authority for deciding
    // which modifications are resolution-time exceptions. It is exhaustive over
    // `ContinuousModification`, so adding a new variant cannot silently drift
    // from the snapshot-folding decision below.
    if classified_modifications
        .iter()
        .any(|operation| matches!(operation, CopyExceptionOperation::RemoveManaCost))
    {
        values.mana_cost = crate::types::mana::ManaCost::NoCost;
    }
    if let Some(loyalty) = classified_modifications.iter().rev().find_map(|operation| {
        if let CopyExceptionOperation::SetStartingLoyalty { value } = operation {
            Some(*value)
        } else {
            None
        }
    }) {
        values.loyalty = Some(loyalty);
        values.printed_loyalty = Some(PrintedLoyalty::Fixed(loyalty));
    }

    // CR 707.9a + CR 113.2c: the gained ability is an instance of its own, even
    // when the copied values already hold an equal one (Unstable Shapeshifter,
    // Vesuvan Doppelganger rulings). It joins the copiable values here, before
    // the fold, so it is part of this copy's `CopyValues` payload whether or not
    // the other exceptions fold. A retained trigger's printed origin is pushed
    // in the same position, keeping `copied_slot` and `printed_origin` aligned.
    for retained in this_ability {
        match retained {
            ThisAbility::Activated { definition } => {
                std::sync::Arc::make_mut(&mut values.abilities).push((**definition).clone());
            }
            ThisAbility::Triggered {
                definition,
                printed_origin,
            } => {
                let trigger_count = values.trigger_definitions.len();
                let origins = std::sync::Arc::make_mut(&mut values.trigger_printed_origins);
                origins.resize(trigger_count, None);
                origins.push(printed_origin.clone());
                std::sync::Arc::make_mut(&mut values.trigger_definitions)
                    .push((**definition).clone());
            }
        }
    }

    // CR 122.1 + CR 614.1c + CR 202.1b + CR 707.9b: resolution-time
    // exceptions never enter the continuous-layer list. Retain every
    // non-resolution modification in its original order, so an unsupported
    // snapshot fold can install the exact legacy representation.
    let layered_operations: Vec<_> = classified_modifications
        .iter()
        .copied()
        .filter(|operation| operation.is_layered())
        .collect();
    let legacy_layered_modifications: Vec<_> = additional_modifications
        .iter()
        .zip(&classified_modifications)
        .filter_map(|(modification, operation)| operation.legacy_modification(modification))
        .collect();

    // CR 707.9d: A supplied characteristic excludes the copied CDA that
    // defines it, even when another exception rider must remain layered. This
    // pruning is independent of snapshot folding: a mixed exception such as a
    // name change plus a dynamic P/T value cannot fold all of its riders, but
    // a subsequent copy must still not inherit the source P/T CDA.
    let cda_pruning = super::copy_exception::prune_copy_exception_overridden_cdas(
        &values.static_definitions,
        &mut values.keywords,
        &additional_modifications,
    );
    cda_pruning.restore_mana_cost_colors(&mut values.color, &values.mana_cost);
    values.static_definitions = std::sync::Arc::new(cda_pruning.definitions);

    // CR 707.9a + CR 707.9b: Ability grants and characteristic modifications
    // made during copying become copiable values. The layer pipeline used to
    // install these riders after `CopyValues`; that realizes the first copy
    // correctly, but a later copy snapshots only the unmodified source values.
    // Fold the supported permanent-copy exception vocabulary into the one
    // `CopyValues` payload instead. This is deliberately all-or-nothing: an
    // unfamiliar modification keeps the historical layered representation,
    // rather than making a partial snapshot with silently different semantics.
    // If any CDA classification failed, retain that same fallback so its
    // unknown source definition is never folded around selectively. Classified
    // sibling CDAs have still been pruned above. "This ability" is not part of
    // this fold: it was bound at resolution and pushed into `values` above, so
    // it never takes the legacy layered path.
    let folded = cda_pruning.all_definitions_classified
        && fold_admitted_copy_exceptions_into_values(
            &mut values,
            state.objects.get(&source_id),
            &layered_operations,
            &state.all_creature_types,
        );

    let mut modifications = vec![ContinuousModification::CopyValues {
        values: Box::new(values),
        display,
    }];
    if !folded {
        modifications.extend(legacy_layered_modifications.into_iter().cloned());
    }

    let recipient_object = state
        .objects
        .get(&recipient_id)
        .ok_or(EffectError::ObjectNotFound(recipient_id))?;
    // CR 400.7: the copy ends with the permanent it was installed on. CR 400.7a: a
    // copy of a permanent SPELL also applies to the permanent that spell becomes,
    // so it names the object only by id; `zones::prune_object_bound_effects_on_exit`
    // ends it on every other exit from the stack.
    let affected_recipient = (recipient_object.zone != crate::types::zones::Zone::Stack)
        .then(|| ObjectIncarnationRef::from_object(recipient_object));
    state.add_transient_continuous_effect_with_bindings(
        source_id,
        controller,
        duration,
        TargetFilter::SpecificObject { id: recipient_id },
        modifications,
        None,
        TransientContinuousEffectBindings {
            affected_recipient,
            duration_subject: Some(duration_subject),
            granting_object: None,
            fixed_affected_set: None,
        },
    );

    // CR 707.9f: "Some exceptions to the copying process apply only if the
    // copy is or has certain characteristics" — flush the layer re-evaluation
    // queued by `add_transient_continuous_effect` so the copied card_types is
    // realized. This is required for keyword grants (e.g., "except it has
    // myriad") to synthesize their associated triggers. Counters are then
    // placed via the shared replacement-aware primitive (Doubling Season etc.
    // apply normally).
    crate::game::layers::flush_layers(state);

    if !classified_modifications.is_empty() {
        let additions: Vec<_> = entry_exception_counters(
            state,
            source_id,
            controller,
            recipient_id,
            &additional_modifications,
        )
        .map(|(counter_type, count)| PendingCounterAddition::Object {
            actor: controller,
            object_id: recipient_id,
            counter_type,
            count,
            // CR 614.16: copy-entry exceptions are entering-with-counters
            // placements (replacement-driven entry modification).
            cause: CounterCause::ReplacementOrPrevention,
            ability_tag: None,
        })
        .collect();
        for (index, addition) in additions.iter().cloned().enumerate() {
            let PendingCounterAddition::Object {
                actor,
                object_id,
                counter_type,
                count,
                cause,
                ability_tag: _,
            } = addition
            else {
                continue;
            };
            if !super::counters::add_counter_with_replacement(
                state,
                actor,
                object_id,
                counter_type,
                count,
                cause,
                events,
            ) {
                super::counters::stash_pending_counter_additions(
                    state,
                    additions[index + 1..].to_vec(),
                    PendingEffectResolved::new(effect_kind, source_id),
                );
                return Ok(());
            }
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: effect_kind,
        source_id,
        subject: None,
    });

    Ok(())
}

/// CR 707.9f: evaluate counter exceptions against the realized copy, after layers.
/// Both immediate copy resolution and merged entry placement use this authority.
pub(crate) fn entry_exception_counters<'a>(
    state: &'a GameState,
    source_id: ObjectId,
    controller: PlayerId,
    recipient_id: ObjectId,
    modifications: &'a [ContinuousModification],
) -> impl Iterator<Item = (crate::types::counter::CounterType, u32)> + 'a {
    modifications.iter().filter_map(move |modification| {
        let CopyExceptionOperation::AddCounterOnEnter {
            counter_type,
            count,
            if_type,
        } = CopyExceptionOperation::classify(modification)
        else {
            return None;
        };
        let count = crate::game::quantity::resolve_quantity(state, count, controller, source_id)
            .max(0) as u32;
        if count == 0 {
            return None;
        }
        let gate_passes = if_type.is_none_or(|core_type| {
            state
                .objects
                .get(&recipient_id)
                .is_some_and(|object| object.card_types.core_types.contains(core_type))
        });
        gate_passes.then(|| (counter_type.clone(), count))
    })
}

/// CR 614.1c + CR 707.9f: split the resolution-time entry-counter exceptions
/// from a copy's other modifications. `CopyExceptionOperation::classify` is the
/// sole authority for which modifications are resolution-time exceptions, so a
/// caller that places those counters itself (the merged enter-as-copy
/// placement) cannot drift from the resolver's own classification.
///
/// Returns `(entry_counter_exceptions, remaining_modifications)`, each in
/// their original order.
pub(crate) fn partition_entry_counter_exceptions(
    modifications: Vec<ContinuousModification>,
) -> (Vec<ContinuousModification>, Vec<ContinuousModification>) {
    modifications.into_iter().partition(|modification| {
        matches!(
            CopyExceptionOperation::classify(modification),
            CopyExceptionOperation::AddCounterOnEnter { .. }
        )
    })
}

/// CR 707.2 + CR 613.1a: whether `recipient` carries a layer-1 copy effect
/// installed by [`apply_precomputed_copy_values`]. A `BecomeCopy` that errored
/// (for example because its source is gone) installs none, so entry-time copy
/// exceptions must not be evaluated against the uncopied object.
pub(crate) fn has_installed_copy_effect(
    state: &GameState,
    recipient: ObjectIncarnationRef,
) -> bool {
    state.transient_continuous_effects.iter().any(|effect| {
        effect.affected_recipient == Some(recipient)
            && effect.modifications.iter().any(|modification| {
                matches!(modification, ContinuousModification::CopyValues { .. })
            })
    })
}

/// Fold the permanent `BecomeCopy` exception vocabulary into `values`.
///
/// CR 707.9a + CR 707.9b: Ability grants and characteristic modifications made
/// during copying become copiable values. This helper has a closed admission
/// set on purpose: callers must retain the legacy layer sequence for any shape
/// it cannot model completely.
fn fold_admitted_copy_exceptions_into_values(
    values: &mut CopiableValues,
    source: Option<&crate::game::game_object::GameObject>,
    operations: &[CopyExceptionOperation<'_>],
    all_creature_types: &[String],
) -> bool {
    let Some(foldable_operations) = operations
        .iter()
        .copied()
        .map(CopyExceptionOperation::foldable)
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };

    let mut candidate = values.clone();
    let trigger_count = candidate.trigger_definitions.len();
    std::sync::Arc::make_mut(&mut candidate.trigger_printed_origins).resize(trigger_count, None);
    for operation in foldable_operations {
        operation.apply(&mut candidate, source, all_creature_types);
    }

    ensure_keyword_triggers_for_copiable_values(&mut candidate);
    *values = candidate;
    true
}

/// One compiler-audited classification of every copy exception modification.
///
/// The public `ContinuousModification` enum also serves effects that cannot
/// become copiable values. This private view separates the permanent-copy
/// vocabulary, resolution-time exceptions, and legacy layered operations
/// without adding a second, drifting admission predicate.
#[derive(Clone, Copy)]
enum CopyExceptionOperation<'a> {
    Fold(FoldableCopyException<'a>),
    AddCounterOnEnter {
        counter_type: &'a crate::types::counter::CounterType,
        count: &'a crate::types::ability::QuantityExpr,
        if_type: Option<&'a crate::types::card_type::CoreType>,
    },
    SetStartingLoyalty {
        value: u32,
    },
    RemoveManaCost,
    /// CR 707.9a: "except it has this ability" — bound at resolution to the
    /// resolving ability itself ([`bind_this_ability`]), never layered.
    RetainThisAbility(RetainedAbilityKind),
    Layered(&'a ContinuousModification),
}

impl<'a> CopyExceptionOperation<'a> {
    fn classify(modification: &'a ContinuousModification) -> Self {
        match modification {
            ContinuousModification::CopyValues { .. }
            | ContinuousModification::CopyChosen
            | ContinuousModification::SetTextName { .. }
            | ContinuousModification::AddPower { .. }
            | ContinuousModification::AddToughness { .. }
            | ContinuousModification::RemoveKeyword { .. }
            | ContinuousModification::GrantAllActivatedAbilitiesOf { .. }
            | ContinuousModification::GrantAllTriggeredAbilitiesOf { .. }
            | ContinuousModification::GrantReplacement { .. }
            | ContinuousModification::RemoveAllAbilities
            // CR 613.1f: a layer-6 ability removal, not a copiable value — it
            // is layered like `RemoveAllAbilities`, never folded into the copy.
            | ContinuousModification::RemoveSourceAbility { .. }
            | ContinuousModification::RemoveType { .. }
            | ContinuousModification::RemoveSubtype { .. }
            | ContinuousModification::SetDynamicPower { .. }
            | ContinuousModification::SetDynamicToughness { .. }
            | ContinuousModification::SetPowerDynamic { .. }
            | ContinuousModification::SetToughnessDynamic { .. }
            | ContinuousModification::AddDynamicPower { .. }
            | ContinuousModification::AddDynamicToughness { .. }
            | ContinuousModification::AddDynamicKeyword { .. }
            | ContinuousModification::AddKeywordWithDerivedCost { .. }
            | ContinuousModification::AddAllCreatureTypes
            | ContinuousModification::AddAllBasicLandTypes
            | ContinuousModification::AddAllLandTypes
            | ContinuousModification::AddChosenSubtype { .. }
            | ContinuousModification::AddChosenColor { .. }
            | ContinuousModification::RemoveChosenKeyword
            | ContinuousModification::AddChosenKeyword
            | ContinuousModification::AddStaticMode { .. }
            | ContinuousModification::SwitchPowerToughness
            | ContinuousModification::AssignDamageFrom { .. }
            | ContinuousModification::AssignDamageAsThoughUnblocked
            | ContinuousModification::AssignNoCombatDamage
            | ContinuousModification::ChangeController
            // CR 613.1b: designation-anchored control is layered (layer 2)
            // like its source-controller sibling — preserved, not folded.
            | ContinuousModification::ChangeControllerToDesignation { .. }
            | ContinuousModification::SetBasicLandType { .. }
            | ContinuousModification::SetChosenBasicLandType
            | ContinuousModification::SetChosenName
            | ContinuousModification::SubstituteTextWord { .. } => Self::Layered(modification),
            ContinuousModification::SetName { name } => {
                Self::Fold(FoldableCopyException::SetName { name })
            }
            ContinuousModification::SetPower { value } => {
                Self::Fold(FoldableCopyException::SetPower { value })
            }
            ContinuousModification::SetToughness { value } => {
                Self::Fold(FoldableCopyException::SetToughness { value })
            }
            ContinuousModification::AddKeyword { keyword } => {
                Self::Fold(FoldableCopyException::AddKeyword { keyword })
            }
            ContinuousModification::GrantAbility { definition } => {
                Self::Fold(FoldableCopyException::GrantAbility { definition })
            }
            ContinuousModification::GrantTrigger { trigger } => {
                Self::Fold(FoldableCopyException::GrantTrigger { trigger })
            }
            ContinuousModification::AddType { core_type } => {
                Self::Fold(FoldableCopyException::AddType { core_type })
            }
            ContinuousModification::AddSubtype { subtype } => {
                Self::Fold(FoldableCopyException::AddSubtype { subtype })
            }
            ContinuousModification::SetCardTypes { core_types } => {
                Self::Fold(FoldableCopyException::SetCardTypes { core_types })
            }
            ContinuousModification::RemoveAllSubtypes { set } => {
                Self::Fold(FoldableCopyException::RemoveAllSubtypes { set })
            }
            ContinuousModification::AddColor { color } => {
                Self::Fold(FoldableCopyException::AddColor { color })
            }
            ContinuousModification::SetColor { colors } => {
                Self::Fold(FoldableCopyException::SetColor { colors })
            }
            ContinuousModification::GrantStaticAbility { definition } => {
                Self::Fold(FoldableCopyException::GrantStaticAbility { definition })
            }
            // CR 707.9a: the AST index is the printed slot on the authoring
            // card; the engine binds "this ability" to the resolving ability's
            // own identity instead (`bind_this_ability`).
            ContinuousModification::RetainPrintedTriggerFromSource { .. } => {
                Self::RetainThisAbility(RetainedAbilityKind::Triggered)
            }
            ContinuousModification::RetainPrintedAbilityFromSource { .. } => {
                Self::RetainThisAbility(RetainedAbilityKind::Activated)
            }
            ContinuousModification::RetainAllOtherAbilitiesFromSource => {
                Self::Fold(FoldableCopyException::RetainAllOtherAbilitiesFromSource)
            }
            ContinuousModification::AddSupertype { supertype } => {
                Self::Fold(FoldableCopyException::AddSupertype { supertype })
            }
            ContinuousModification::RemoveSupertype { supertype } => {
                Self::Fold(FoldableCopyException::RemoveSupertype { supertype })
            }
            ContinuousModification::AddCounterOnEnter {
                counter_type,
                count,
                if_type,
            } => Self::AddCounterOnEnter {
                counter_type,
                count,
                if_type: if_type.as_ref(),
            },
            ContinuousModification::SetStartingLoyalty { value } => {
                Self::SetStartingLoyalty { value: *value }
            }
            ContinuousModification::RemoveManaCost => Self::RemoveManaCost,
        }
    }

    fn is_layered(self) -> bool {
        match self {
            Self::Fold(_) | Self::Layered(_) => true,
            Self::AddCounterOnEnter { .. }
            | Self::SetStartingLoyalty { .. }
            | Self::RemoveManaCost
            | Self::RetainThisAbility(_) => false,
        }
    }

    fn foldable(self) -> Option<FoldableCopyException<'a>> {
        match self {
            Self::Fold(operation) => Some(operation),
            Self::Layered(_)
            | Self::AddCounterOnEnter { .. }
            | Self::SetStartingLoyalty { .. }
            | Self::RemoveManaCost
            | Self::RetainThisAbility(_) => None,
        }
    }

    fn legacy_modification(
        self,
        original: &'a ContinuousModification,
    ) -> Option<&'a ContinuousModification> {
        match self {
            Self::Fold(_) => Some(original),
            Self::Layered(modification) => Some(modification),
            Self::AddCounterOnEnter { .. }
            | Self::SetStartingLoyalty { .. }
            | Self::RemoveManaCost
            | Self::RetainThisAbility(_) => None,
        }
    }
}

/// CR 707.9a: which kind of ability "this ability" names — the triggered or
/// the activated ability that contains the copy effect. The parser emits the
/// kind of the enclosing ability.
#[derive(Clone, Copy)]
enum RetainedAbilityKind {
    Triggered,
    Activated,
}

/// CR 707.9a: whether one effect is a copy effect that keeps the activated
/// ability it belongs to ("except it has this ability").
fn effect_retains_activated_this_ability(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::BecomeCopy { additional_modifications, .. }
            if additional_modifications.iter().any(|modification| matches!(
                CopyExceptionOperation::classify(modification),
                CopyExceptionOperation::RetainThisAbility(RetainedAbilityKind::Activated)
            ))
    )
}

/// CR 707.9a: whether an activated chain contains a copy effect that keeps the
/// activated ability it belongs to ("except it has this ability").
pub(crate) fn chain_retains_activated_this_ability(ability: &ResolvedAbility) -> bool {
    effect_retains_activated_this_ability(&ability.effect)
        || ability
            .child_links()
            .any(|(_, child)| chain_retains_activated_this_ability(child))
}

/// CR 707.9a + CR 608.2c: whether an ability definition (a granted one, before
/// it is activated) contains, in its own resolution, a copy effect that keeps
/// it. Same leaf as [`chain_retains_activated_this_ability`], over the shared
/// definition walk.
pub(crate) fn definition_retains_activated_this_ability(definition: &AbilityDefinition) -> bool {
    use crate::types::ability_visit::{visit_ability_def_scoped, ResolutionScope};
    use std::ops::ControlFlow;

    visit_ability_def_scoped(
        definition,
        ResolutionScope::OwnResolutionOnly,
        &mut |effect| {
            if effect_retains_activated_this_ability(effect) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        },
    )
    .is_break()
}

/// CR 602.2a + CR 707.9a: bind "this ability" at announcement. A granted
/// slot supplies its selected definition, including when a snapshot outlives
/// the donor's original ability. The announced key and provenance identify the
/// characteristic set or grant. An existing binding stays fixed.
pub(crate) fn bind_announced_this_ability(
    state: &GameState,
    ability: &mut ResolvedAbility,
    selected: Option<&AbilityDefinition>,
) {
    if ability.context.announced_this_ability.is_some()
        || !chain_retains_activated_this_ability(ability)
    {
        return;
    }
    let definition = ability
        .announced_usage_key
        .as_deref()
        .zip(ability.context.source_ability_provenance)
        .and_then(|(key, provenance)| activated_definition(state, key, provenance, selected));
    ability.set_announced_this_ability_recursive(Some(match definition {
        Some(definition) => AnnouncedThisAbility::Definition(Box::new(definition)),
        None => AnnouncedThisAbility::Unnamed,
    }));
}

/// CR 113.7a + CR 602.2a + CR 603.3: the identity the resolving ability
/// latched when it was triggered or activated — the exact trigger occurrence,
/// or the text its activation's announcement bound (CR 602.2a).
enum ResolvingIdentity<'a> {
    Triggered(&'a TriggerDefinitionRef),
    Activated(&'a AbilityDefinition),
    Unattributed,
}

/// CR 707.9a: "this ability", bound once per resolution, as it becomes part of
/// the copy's copiable values.
#[derive(Clone)]
enum ThisAbility {
    Triggered {
        definition: Box<TriggerDefinition>,
        printed_origin: Option<TriggerPrintedOrigin>,
    },
    Activated {
        definition: Box<AbilityDefinition>,
    },
}

/// CR 707.9a + CR 113.7a: sole authority for the ability "except it has this
/// ability" names. It is the resolving ability itself (CR 602.2a: the stack
/// object "has the text of the ability that created it"), so it is read through
/// the identity latched when the ability was triggered (its occurrence
/// snapshot) or activated (the text bound at announcement) — never through a
/// printed slot on whichever object holds it now. `None` retains nothing.
fn bind_this_ability(
    state: &GameState,
    resolving: &ResolvedAbility,
    kind: RetainedAbilityKind,
) -> Option<ThisAbility> {
    // CR 707.9a + CR 113.7a: "this ability" is the resolving ability itself, read through the identity latched when it was triggered or activated, never through the holder's printed slot.
    match (resolving_identity(resolving), kind) {
        (ResolvingIdentity::Triggered(definition_ref), RetainedAbilityKind::Triggered) => {
            Some(ThisAbility::Triggered {
                definition: Box::new(resolving.triggered_definition()?.clone()),
                printed_origin: occurrence_printed_origin(state, definition_ref),
            })
        }
        (ResolvingIdentity::Activated(definition), RetainedAbilityKind::Activated) => {
            Some(ThisAbility::Activated {
                definition: Box::new(definition.clone()),
            })
        }
        // The parser emits the retain kind of the enclosing ability, so an
        // identity of the other kind names no ability to retain.
        (ResolvingIdentity::Triggered(_), RetainedAbilityKind::Activated)
        | (ResolvingIdentity::Activated(_), RetainedAbilityKind::Triggered) => None,
        // Fail closed: without an identity there is no ability to name.
        (
            ResolvingIdentity::Unattributed,
            RetainedAbilityKind::Triggered | RetainedAbilityKind::Activated,
        ) => None,
    }
}

/// Read the identity the resolving ability latched: its trigger occurrence, or
/// the "this ability" text its activation's announcement bound.
fn resolving_identity(resolving: &ResolvedAbility) -> ResolvingIdentity<'_> {
    if let Some(definition_ref) = resolving.trigger_definition_ref.as_ref() {
        return ResolvingIdentity::Triggered(definition_ref);
    }
    // CR 602.2a + CR 608.2c: every node of the activation carries the text its announcement bound; a sub-ability node receives it with its parent's context.
    match resolving.context.announced_this_ability.as_ref() {
        Some(AnnouncedThisAbility::Definition(definition)) => {
            ResolvingIdentity::Activated(definition)
        }
        Some(AnnouncedThisAbility::Unnamed) | None => ResolvingIdentity::Unattributed,
    }
}

/// CR 707.2 + CR 707.9a: the printed identity a retained trigger carries into
/// the copy, read from its occurrence. Occurrences with no printed identity
/// (`None`) fail closed, as `trigger_printed_origins` documents.
fn occurrence_printed_origin(
    state: &GameState,
    definition_ref: &TriggerDefinitionRef,
) -> Option<TriggerPrintedOrigin> {
    match &definition_ref.occurrence {
        TriggerDefinitionOccurrenceRef::Printed {
            base_set,
            printed_index,
        } => {
            let holder = state
                .objects
                .get(&definition_ref.source.object_id)
                .filter(|holder| holder.trigger_base_set_instance == *base_set)?;
            crate::game::printed_cards::base_trigger_printed_origins(holder)
                .get(*printed_index)
                .cloned()
                .flatten()
        }
        TriggerDefinitionOccurrenceRef::CopiedValue { printed_origin, .. } => {
            printed_origin.clone()
        }
        TriggerDefinitionOccurrenceRef::KeywordCompanion { .. }
        | TriggerDefinitionOccurrenceRef::CopyRetained { .. }
        | TriggerDefinitionOccurrenceRef::Granted { .. }
        | TriggerDefinitionOccurrenceRef::ExpandedGrant { .. }
        | TriggerDefinitionOccurrenceRef::Unmaterialized => None,
    }
}

/// CR 707.9a + CR 602.2a: bind the characteristic set named by the announced
/// key, or retain the selected granted definition without its acquisition data.
///
/// The key was built from the announced definition after cost concretization
/// (`SelfManaCost` / `SelfManaValue` placeholders); no class ability's cost
/// carries those placeholders, and a mismatch fails closed.
fn activated_definition(
    state: &GameState,
    key: &AbilityUsageKey,
    provenance: AbilityProvenance,
    selected: Option<&AbilityDefinition>,
) -> Option<AbilityDefinition> {
    match provenance {
        AbilityProvenance::Characteristic(CharacteristicSetRef::Own) => {
            let holder = state.objects.get(&key.source)?;
            definition_for_usage_key(&holder.base_abilities, key)
        }
        // CR 707.2 + CR 613.1a: the copiable values of the copy effect that
        // supplied the slot, so an ability lost in layer 6 in response is
        // still "this ability".
        AbilityProvenance::Characteristic(CharacteristicSetRef::Copied(copy_effect)) => {
            definition_for_usage_key(&copy_effect_values(state, copy_effect)?.abilities, key)
        }
        AbilityProvenance::Granted => selected
            .cloned()
            .map(|definition| granted_definition(state, key, definition)),
    }
}

/// The first definition whose full usage key equals `key` (the predicate of
/// `analysis::resource::ability_definition_for_usage_key`).
fn definition_for_usage_key(
    abilities: &[AbilityDefinition],
    key: &AbilityUsageKey,
) -> Option<AbilityDefinition> {
    abilities
        .iter()
        .find(|definition| {
            crate::game::restrictions::ability_usage_key_for_definition(key.source, definition)
                == *key
        })
        .cloned()
}

/// The first donor definition with the selected ability's rules text.
fn donor_definition_for_text(
    abilities: &[AbilityDefinition],
    description: Option<&str>,
    fingerprint: &str,
) -> Option<AbilityDefinition> {
    abilities
        .iter()
        .find(|definition| {
            definition.description.as_deref() == description
                && crate::game::restrictions::ability_text_fingerprint(definition) == fingerprint
        })
        .cloned()
}

/// CR 707.2 + CR 613.1a: the `CopyValues` payload of one installed copy effect.
pub(crate) fn copy_effect_values(
    state: &GameState,
    copy_effect: CopyEffectInstanceRef,
) -> Option<&CopiableValues> {
    let effect = state
        .transient_continuous_effects
        .iter()
        .find(|effect| effect.id == copy_effect.continuous_effect_id)?;
    let ContinuousModification::CopyValues { values, .. } =
        effect.modifications.get(copy_effect.modification_index)?
    else {
        return None;
    };
    Some(values)
}

/// CR 707.9a + CR 602.5c + CR 609.4b: retain the selected ability with its
/// own restrictions. The donor lineage can identify restrictions that came
/// from the ability itself, such as a printed limit on when it can be used.
/// A temporary payment permission belongs to the acquisition.
fn granted_definition(
    state: &GameState,
    key: &AbilityUsageKey,
    mut definition: AbilityDefinition,
) -> AbilityDefinition {
    let restricted_donor = key
        .provenance
        .filter(|_| !definition.activation_restrictions.is_empty());
    if let Some(donor) = restricted_donor {
        // The acquired copy's separate budget identifies the grant, while the
        // text identifies the donor definition that supplies its restrictions.
        let fingerprint = crate::game::restrictions::ability_text_fingerprint(&definition);
        let matching_text = |abilities: &[AbilityDefinition]| {
            donor_definition_for_text(abilities, definition.description.as_deref(), &fingerprint)
        };
        let donor_definition = std::iter::once(donor)
            .chain(key.grant_chain.iter().copied())
            .find_map(|stamp| {
                copiable_values_at(state, stamp).and_then(|values| matching_text(&values.abilities))
            })
            .or_else(|| {
                let donor_object = state
                    .objects
                    .get(&donor.object_id)
                    .filter(|object| object.incarnation == donor.incarnation)?;
                matching_text(&donor_object.abilities)
            });
        if let Some(donor_definition) = donor_definition {
            definition.activation_restrictions.retain(|restriction| {
                donor_definition
                    .activation_restrictions
                    .contains(restriction)
            });
        }
    }
    definition.without_acquisition()
}

/// CR 707.2 + CR 400.7: an object's copiable values at one incarnation, read at
/// an activation's announcement — the current ones while the object is still
/// that incarnation, else the last-known ones recorded when that incarnation
/// left its zone (a grant snapshotted by a resolved effect keeps the stamp of a
/// donor that has since left; the step transition keeps those values while the
/// grant lives, `GameState::retain_readable_lki_at_step_change`).
fn copiable_values_at(
    state: &GameState,
    incarnation: ObjectIncarnationRef,
) -> Option<CopiableValues> {
    let is_current = state
        .objects
        .get(&incarnation.object_id)
        .is_some_and(|object| object.incarnation == incarnation.incarnation);
    if is_current {
        crate::game::layers::compute_current_copiable_values(state, incarnation.object_id)
    } else {
        super::token_copy::last_known_copiable_values(state, incarnation).cloned()
    }
}

#[derive(Clone, Copy)]
enum FoldableCopyException<'a> {
    SetName {
        name: &'a String,
    },
    SetPower {
        value: &'a i32,
    },
    SetToughness {
        value: &'a i32,
    },
    AddKeyword {
        keyword: &'a crate::types::keywords::Keyword,
    },
    GrantAbility {
        definition: &'a crate::types::ability::AbilityDefinition,
    },
    GrantTrigger {
        trigger: &'a crate::types::ability::TriggerDefinition,
    },
    AddType {
        core_type: &'a crate::types::card_type::CoreType,
    },
    AddSubtype {
        subtype: &'a String,
    },
    SetCardTypes {
        core_types: &'a Vec<crate::types::card_type::CoreType>,
    },
    RemoveAllSubtypes {
        set: &'a crate::types::card_type::SubtypeSet,
    },
    AddColor {
        color: &'a crate::types::mana::ManaColor,
    },
    SetColor {
        colors: &'a Vec<crate::types::mana::ManaColor>,
    },
    GrantStaticAbility {
        definition: &'a StaticDefinition,
    },
    RetainAllOtherAbilitiesFromSource,
    AddSupertype {
        supertype: &'a crate::types::card_type::Supertype,
    },
    RemoveSupertype {
        supertype: &'a crate::types::card_type::Supertype,
    },
}

impl FoldableCopyException<'_> {
    fn apply(
        self,
        values: &mut CopiableValues,
        source: Option<&crate::game::game_object::GameObject>,
        all_creature_types: &[String],
    ) {
        match self {
            Self::SetName { name } => {
                values.name = name.clone();
                values.name_origin = crate::types::ability::CopiedNameOrigin::Exception;
            }
            // CR 208.4b: the exception also sets the base without a perpetual bonus.
            Self::SetPower { value } => {
                values.power = Some(*value);
                if let Some((power, _)) = &mut values.perpetual_base_pt {
                    *power = *value;
                }
            }
            Self::SetToughness { value } => {
                values.toughness = Some(*value);
                if let Some((_, toughness)) = &mut values.perpetual_base_pt {
                    *toughness = *value;
                }
            }
            Self::AddKeyword { keyword } => {
                let added = !values.keywords.contains(keyword);
                crate::game::keywords::grant_keyword_instance_into(
                    &mut values.keywords,
                    keyword.clone(),
                    |keyword| keyword,
                    crate::game::keywords::RedundantGrant::KeepEarlier,
                );
                if added {
                    install_copy_exception_equip_ability(
                        keyword,
                        &values.mana_cost,
                        &mut values.abilities,
                    );
                }
                // CR 702.73a + CR 604.3a: Changeling acquired through a copy effect
                // (Omni-Changeling's "except it has changeling") is the
                // characteristic-defining ability, which applies first in layer 4
                // (CR 613.3), so a later "loses all creature types" outlasts it.
                if matches!(keyword, Keyword::Changeling) {
                    install_changeling_cda_for_keywords(
                        &values.keywords,
                        std::sync::Arc::make_mut(&mut values.static_definitions),
                    );
                }
            }
            Self::GrantAbility { definition } => {
                let abilities = std::sync::Arc::make_mut(&mut values.abilities);
                if !abilities.contains(definition) {
                    abilities.push(definition.clone());
                }
            }
            Self::GrantTrigger { trigger } => {
                let triggers = std::sync::Arc::make_mut(&mut values.trigger_definitions);
                if !triggers.contains(trigger) {
                    triggers.push(trigger.clone());
                    std::sync::Arc::make_mut(&mut values.trigger_printed_origins).push(None);
                }
            }
            Self::AddType { core_type } => {
                if !values.card_types.core_types.contains(core_type) {
                    values.card_types.core_types.push(*core_type);
                }
            }
            Self::AddSubtype { subtype } => {
                if !values.card_types.subtypes.contains(subtype) {
                    values.card_types.subtypes.push(subtype.clone());
                }
            }
            Self::SetCardTypes { core_types } => {
                values.card_types.core_types = core_types.clone();
                values
                    .card_types
                    .subtypes
                    .retain(|subtype| subtype_matches_core_types(subtype, core_types));
            }
            Self::RemoveAllSubtypes { set } => {
                remove_subtype_set(&mut values.card_types.subtypes, *set, all_creature_types);
            }
            Self::AddColor { color } => {
                if !values.color.contains(color) {
                    values.color.push(*color);
                }
            }
            Self::SetColor { colors } => values.color = colors.clone(),
            Self::GrantStaticAbility { definition } => {
                let statics = std::sync::Arc::make_mut(&mut values.static_definitions);
                if !statics.contains(definition) {
                    // This is a copiable static definition, not an outer
                    // layer-6 grant. Preserve the inner definition verbatim.
                    statics.push(definition.clone());
                }
            }
            Self::RetainAllOtherAbilitiesFromSource => {
                if let Some(source) = source {
                    let abilities = std::sync::Arc::make_mut(&mut values.abilities);
                    for ability in source.base_abilities.iter() {
                        if !abilities.contains(ability) {
                            abilities.push(ability.clone());
                        }
                    }
                    let triggers = std::sync::Arc::make_mut(&mut values.trigger_definitions);
                    let origins = std::sync::Arc::make_mut(&mut values.trigger_printed_origins);
                    let source_origins =
                        crate::game::printed_cards::base_trigger_printed_origins(source);
                    for (printed_occurrence, trigger) in
                        source.base_trigger_definitions.iter().enumerate()
                    {
                        if !triggers.contains(trigger) {
                            triggers.push(trigger.clone());
                            origins.push(source_origins[printed_occurrence].clone());
                        }
                    }
                    let statics = std::sync::Arc::make_mut(&mut values.static_definitions);
                    for static_definition in source.base_static_definitions.iter() {
                        if !statics.contains(static_definition) {
                            statics.push(static_definition.clone());
                        }
                    }
                    for keyword in &source.base_keywords {
                        if !values.keywords.contains(keyword) {
                            values.keywords.push(keyword.clone());
                        }
                    }
                }
            }
            Self::AddSupertype { supertype } => {
                if !values.card_types.supertypes.contains(supertype) {
                    values.card_types.supertypes.push(*supertype);
                }
            }
            Self::RemoveSupertype { supertype } => {
                values
                    .card_types
                    .supertypes
                    .retain(|existing| existing != supertype);
            }
        }
    }
}

fn apply_copy_values_to_recipients(
    state: &mut GameState,
    ability: &ResolvedAbility,
    recipient: &CopyRecipient,
    copy: PrecomputedCopyValues,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // CR 707.9a + CR 113.7a: bind "this ability" once per resolution, before any
    // recipient is changed — one resolving ability names one ability.
    let this_ability: Vec<ThisAbility> = copy
        .additional_modifications
        .iter()
        .filter_map(
            |modification| match CopyExceptionOperation::classify(modification) {
                CopyExceptionOperation::RetainThisAbility(kind) => {
                    bind_this_ability(state, ability, kind)
                }
                CopyExceptionOperation::Fold(_)
                | CopyExceptionOperation::AddCounterOnEnter { .. }
                | CopyExceptionOperation::SetStartingLoyalty { .. }
                | CopyExceptionOperation::RemoveManaCost
                | CopyExceptionOperation::Layered(_) => None,
            },
        )
        .collect();
    let recipient_ids: Vec<ObjectId> = match recipient {
        // CR 707.2: the ability's own source becomes the copy. Every incumbent
        // self-copy card (Mirage Mirror, Thespian's Stage, Lazav, …).
        //
        // `Exchange` never reaches here: `resolve` hands it to
        // `resolve_copy_exchange`, which reads both donors first.
        crate::types::ability::CopyRecipient::Source
        | crate::types::ability::CopyRecipient::Exchange => {
            return install_copy_values(state, ability.source_id, copy, &this_ability, events)
        }
        // CR 115.1: an announced recipient — the FIRST declared object target
        // (the copy source is the second; see `resolve`). Read straight off the
        // chosen targets rather than re-evaluating the filter: CR 115.1 fixes
        // the chosen objects at announcement, and the resolution-time legality
        // recheck (CR 608.2b) is the skip guard in the loop below, not a
        // re-selection.
        crate::types::ability::CopyRecipient::Target(_) => ability
            .targets
            .iter()
            .filter_map(|t| match t {
                TargetRef::Object(id) => Some(*id),
                TargetRef::Player(_) => None,
            })
            .take(1)
            .collect(),
        // CR 611.2c: untargeted recipient set. `ParentTarget` reads the
        // inherited object target(s); any other filter resolves against the
        // battlefield at resolution and is then locked (Mirrorweave,
        // Mirrorform, Niko's "Shards you control", Assimilation Aegis' host).
        crate::types::ability::CopyRecipient::Untargeted(TargetFilter::ParentTarget) => ability
            .targets
            .iter()
            .filter_map(|t| match t {
                TargetRef::Object(id) => Some(*id),
                TargetRef::Player(_) => None,
            })
            .collect(),
        crate::types::ability::CopyRecipient::Untargeted(filter) => {
            let ctx = FilterContext::from_ability(ability);
            // CR 608.2c: "each OTHER creature becomes a copy of target creature"
            // (Mirrorweave) leaves out the creature being copied. The filter's
            // `Another` names only the ability's source.
            let copied = super::destroy::filter_excludes_other(filter)
                .then_some(copy.duration_subject.object_id);
            state
                .battlefield
                .iter()
                .copied()
                .filter(|id| Some(*id) != copied)
                .filter(|id| matches_target_filter(state, *id, filter, &ctx))
                .collect()
        }
    };
    for id in recipient_ids {
        // CR 608.2b (announced recipient) / CR 611.2c (untargeted set): a
        // recipient that is no longer on the battlefield at resolution is
        // skipped and the rest of the effect still happens. The two readings
        // reach the same action by different routes — a `Target` recipient is a
        // target whose legality is rechecked on resolution (608.2b), while an
        // `Untargeted` recipient is never a target at all and simply is not
        // among the objects the locked set can still affect (611.2c).
        if !state.objects.contains_key(&id) {
            continue;
        }
        let mut recipient_copy = copy.clone();
        // CR 611.2b: recipient-relative durations ("for as long as ~
        // remains attached to it") track the concrete object receiving
        // the copy effect, while the copied values may come from a
        // different object ("a creature card exiled with ~").
        recipient_copy.duration_subject = ObjectIncarnationRef::from_object(&state.objects[&id]);
        install_copy_values(state, id, recipient_copy, &this_ability, events)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::game::object_reads::Reader;
    use std::sync::Arc;

    use super::*;
    use crate::database::synthesis::KeywordTriggerInstaller;
    use crate::game::game_object::GameObject;
    use crate::game::layers::{compute_current_copiable_values, evaluate_layers};
    use crate::game::printed_cards::intrinsic_copiable_values;
    use crate::game::turns::execute_cleanup;
    use crate::game::zones::{create_object, move_to_zone};
    use crate::types::ability::{AbilityCost, Effect, StaticCondition, TargetFilter, TargetRef};
    use crate::types::card::PrintedLoyalty;
    use crate::types::card_type::{CardType, CoreType};
    use crate::types::counter::CounterType;
    use crate::types::identifiers::CardId;
    use crate::types::keywords::Keyword;
    use crate::types::mana::{ManaColor, ManaCost, ManaCostShard};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    /// Helper: create a battlefield creature with base characteristics set.
    fn create_creature(
        state: &mut GameState,
        card_id: u64,
        player: PlayerId,
        name: &str,
        power: i32,
        toughness: i32,
    ) -> crate::types::identifiers::ObjectId {
        let id = create_object(
            state,
            CardId(card_id),
            player,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.base_name = name.to_string();
        obj.set_copiable_base_power(Some(power));
        obj.set_copiable_base_toughness(Some(toughness));
        obj.base_card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec![],
        };
        id
    }

    fn make_copy_ability(
        target_id: crate::types::identifiers::ObjectId,
        source_id: crate::types::identifiers::ObjectId,
        player: PlayerId,
        duration: Option<Duration>,
    ) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration,
                mana_value_limit: None,
                additional_modifications: Vec::new(),
            },
            vec![TargetRef::Object(target_id)],
            source_id,
            player,
        )
    }

    /// CR 602.2a: latch what `casting::record_activation_announcement`
    /// latches: the key (built from the announced definition), the provenance
    /// on every node, and the bound text.
    fn with_activated_identity(
        state: &GameState,
        ability: &mut ResolvedAbility,
        source: crate::types::identifiers::ObjectId,
        definition: &crate::types::ability::AbilityDefinition,
        provenance: crate::types::ability::AbilityProvenance,
    ) {
        ability.announced_usage_key = Some(Box::new(
            crate::game::restrictions::ability_usage_key_for_definition(source, definition),
        ));
        ability.set_source_ability_provenance_recursive(Some(provenance));
        bind_announced_this_ability(state, ability, Some(definition));
    }

    /// CR 113.7a + CR 603.3: latch the identity trigger instantiation gives a
    /// triggered ability — the source snapshot and the exact printed occurrence
    /// at `printed_index`. Call after `evaluate_layers`, which materializes the
    /// printed occurrences.
    fn with_printed_trigger_identity(
        state: &GameState,
        ability: &mut ResolvedAbility,
        source: crate::types::identifiers::ObjectId,
        printed_index: usize,
    ) {
        let context =
            crate::game::triggers::trigger_source_context_for_latch(state, &state.objects[&source]);
        let occurrence = context
            .trigger_entries
            .iter()
            .map(|entry| &entry.occurrence)
            .find(|occurrence| {
                matches!(
                    occurrence,
                    crate::types::ability::TriggerDefinitionOccurrenceRef::Printed {
                        printed_index: index,
                        ..
                    } if *index == printed_index
                )
            })
            .cloned()
            .expect("the latched source snapshot holds the printed trigger occurrence");
        let definition_ref = crate::types::ability::TriggerDefinitionRef {
            source: context.identity.reference,
            occurrence,
        };
        ability.set_trigger_source_recursive(context);
        ability.set_trigger_definition_ref_recursive(definition_ref);
    }

    #[test]
    fn become_copy_copies_characteristics_via_layer_one() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Target Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let target = state.objects.get_mut(&target_id).unwrap();
            target.base_name = "Target Bear".to_string();
            target.set_copiable_base_power(Some(2));
            target.set_copiable_base_toughness(Some(2));
            target.base_color = vec![ManaColor::Green];
            target.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Bear".to_string()],
            };
            target.base_keywords = vec![Keyword::Trample];
        }
        let source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Copy Source".to_string(),
            Zone::Battlefield,
        );
        {
            let source = state.objects.get_mut(&source_id).unwrap();
            source.base_name = "Copy Source".to_string();
            source.set_copiable_base_power(Some(1));
            source.set_copiable_base_toughness(Some(1));
            source.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Shapeshifter".to_string()],
            };
        }

        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: Vec::new(),
            },
            vec![TargetRef::Object(target_id)],
            source_id,
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        let source = state.objects.get(&source_id).unwrap();
        assert_eq!(source.name, "Target Bear");
        assert_eq!(source.power(Reader::Outside), Some(2));
        assert_eq!(source.toughness(Reader::Outside), Some(2));
        assert_eq!(source.color, vec![ManaColor::Green]);
        assert!(source.card_types.core_types.contains(&CoreType::Creature));
        assert!(source.card_types.subtypes.iter().any(|i| i == "Bear"));
        assert!(source.keywords.contains(&Keyword::Trample));
    }

    #[test]
    fn become_copy_starting_loyalty_override_is_copiable() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_creature(&mut state, 1, PlayerId(0), "X Walker", 0, 0);
        {
            let target = state.objects.get_mut(&target_id).expect("target exists");
            target.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Planeswalker],
                subtypes: vec!["Test".to_string()],
            };
            target.card_types = target.base_card_types.clone();
            target.base_loyalty = Some(0);
            target.set_loyalty(Some(0));
            target.base_printed_loyalty = Some(PrintedLoyalty::X);
            target.printed_loyalty = Some(PrintedLoyalty::X);
        }
        let recipient_id = create_creature(&mut state, 2, PlayerId(0), "Copy", 1, 1);

        let ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![ContinuousModification::SetStartingLoyalty {
                    value: 1,
                }],
            },
            vec![TargetRef::Object(target_id)],
            recipient_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).expect("copy resolves");
        evaluate_layers(&mut state);

        let recipient = &state.objects[&recipient_id];
        assert_eq!(recipient.printed_loyalty, Some(PrintedLoyalty::Fixed(1)));
        assert_eq!(recipient.loyalty(Reader::Outside), Some(1));
        let subsequent_copy = compute_current_copiable_values(&state, recipient_id)
            .expect("copy recipient has copiable values");
        assert_eq!(
            subsequent_copy.printed_loyalty,
            Some(PrintedLoyalty::Fixed(1)),
            "CR 707.9b: a later copy sees the starting-loyalty exception, not X"
        );
    }

    #[test]
    fn become_copy_until_end_of_turn_reverts_at_cleanup() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Target Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let target = state.objects.get_mut(&target_id).unwrap();
            target.base_name = "Target Bear".to_string();
            target.set_copiable_base_power(Some(2));
            target.set_copiable_base_toughness(Some(2));
            target.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Bear".to_string()],
            };
        }
        let source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Copy Source".to_string(),
            Zone::Battlefield,
        );
        {
            let source = state.objects.get_mut(&source_id).unwrap();
            source.base_name = "Copy Source".to_string();
            source.set_copiable_base_power(Some(1));
            source.set_copiable_base_toughness(Some(1));
            source.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Shapeshifter".to_string()],
            };
        }

        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: Some(Duration::UntilEndOfTurn),
                mana_value_limit: None,
                additional_modifications: Vec::new(),
            },
            vec![TargetRef::Object(target_id)],
            source_id,
            PlayerId(0),
        );
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&source_id].name, "Target Bear");

        execute_cleanup(&mut state, &mut events);
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&source_id].name, "Copy Source");
        assert_eq!(state.objects[&source_id].power(Reader::Outside), Some(1));
    }

    #[test]
    fn become_copy_propagates_source_printed_ref_and_reverts_at_cleanup() {
        // Display identity follows the copy: a creature that becomes a copy of
        // another renders the copied card's art (its `printed_ref`), and on a
        // temporary copy that art reverts to its own when the effect expires —
        // the same lifecycle as name/P-T. Drives the real pipeline (resolve →
        // evaluate_layers → cleanup → evaluate_layers), asserting the revert.
        let mut state = GameState::new_two_player(42);

        let copied_ref = crate::types::card::PrintedCardRef {
            oracle_id: "copied-oracle-id".to_string(),
            face_name: "Target Bear".to_string(),
        };
        let own_ref = crate::types::card::PrintedCardRef {
            oracle_id: "own-oracle-id".to_string(),
            face_name: "Copy Source".to_string(),
        };

        let target_id = create_creature(&mut state, 1, PlayerId(0), "Target Bear", 2, 2);
        {
            let target = state.objects.get_mut(&target_id).unwrap();
            target.printed_ref = Some(copied_ref.clone());
            target.base_printed_ref = Some(copied_ref.clone());
        }
        let source_id = create_creature(&mut state, 2, PlayerId(0), "Copy Source", 1, 1);
        {
            let source = state.objects.get_mut(&source_id).unwrap();
            source.printed_ref = Some(own_ref.clone());
            source.base_printed_ref = Some(own_ref.clone());
        }

        let mut events = Vec::new();
        let ability = make_copy_ability(
            target_id,
            source_id,
            PlayerId(0),
            Some(Duration::UntilEndOfTurn),
        );
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&source_id].printed_ref,
            Some(copied_ref),
            "while the copy is active, the copying object renders the copied card's art"
        );

        execute_cleanup(&mut state, &mut events);
        evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&source_id].printed_ref,
            Some(own_ref),
            "when the temporary copy expires, the art reverts to the object's own"
        );
    }

    #[test]
    fn become_copy_of_token_carries_token_display_routing_and_reverts() {
        // CR 111.1 + CR 707.2: a nontoken that becomes a copy of a *token* (e.g.
        // Mockingbird copying a Rabbit token) stays a nontoken but takes the
        // token's name — which only resolves in the token art database. The copy
        // must therefore carry the source token's `display_source = Token` +
        // `token_image_ref` (not `printed_ref`), or it renders blank on the
        // real-card name path. On a temporary copy that routing reverts to the
        // copier's own when the effect expires. Drives the real pipeline
        // (resolve → evaluate_layers → cleanup → evaluate_layers). Token-source
        // analog of `become_copy_propagates_source_printed_ref_and_reverts_at_cleanup`.
        let mut state = GameState::new_two_player(42);

        let token_ref = crate::types::card::TokenImageRef {
            scryfall_id: "rabbit-scryfall-id".to_string(),
            scryfall_oracle_id: Some("rabbit-oracle-id".to_string()),
            face_name: None,
            preset_id: "rabbit-preset".to_string(),
        };
        let own_ref = crate::types::card::PrintedCardRef {
            oracle_id: "mockingbird-oracle-id".to_string(),
            face_name: "Mockingbird".to_string(),
        };

        // Copy source: a true 1/1 Rabbit token (no printed identity).
        let token_id = create_creature(&mut state, 1, PlayerId(0), "Rabbit", 1, 1);
        {
            let token = state.objects.get_mut(&token_id).unwrap();
            token.is_token = true;
            token.display_source = crate::game::game_object::DisplaySource::Token;
            token.token_image_ref = Some(token_ref.clone());
        }
        // Copier: a real nontoken card with its own printed identity.
        let copier_id = create_creature(&mut state, 2, PlayerId(0), "Mockingbird", 1, 1);
        {
            let copier = state.objects.get_mut(&copier_id).unwrap();
            copier.printed_ref = Some(own_ref.clone());
            copier.base_printed_ref = Some(own_ref.clone());
        }

        let mut events = Vec::new();
        let ability = make_copy_ability(
            token_id,
            copier_id,
            PlayerId(0),
            Some(Duration::UntilEndOfTurn),
        );
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        let copy = &state.objects[&copier_id];
        assert_eq!(
            copy.display_source,
            crate::game::game_object::DisplaySource::Token,
            "a copy of a token must route art through the token database"
        );
        assert_eq!(
            copy.token_image_ref,
            Some(token_ref),
            "the copy must carry the source token's exact art pointer"
        );
        assert_eq!(
            copy.printed_ref, None,
            "a token source has no printed identity to carry"
        );
        assert_eq!(copy.name, "Rabbit");
        assert!(
            !copy.is_token,
            "CR 111.1: copying a token does not make the copy a token"
        );

        // Temporary copy expires: display routing reverts to the copier's own.
        execute_cleanup(&mut state, &mut events);
        evaluate_layers(&mut state);
        let reverted = &state.objects[&copier_id];
        assert_eq!(
            reverted.display_source,
            crate::game::game_object::DisplaySource::Card,
            "when the copy expires, a nontoken reverts to card-database routing"
        );
        assert_eq!(
            reverted.token_image_ref, None,
            "the stale token-art pointer is cleared on revert"
        );
        assert_eq!(
            reverted.printed_ref,
            Some(own_ref),
            "the copier's own printed identity is restored"
        );
        assert_eq!(reverted.name, "Mockingbird");
    }

    #[test]
    fn copy_of_token_carries_source_art_descriptor_and_reverts() {
        // Token-source analog of the Mockingbird row above for the
        // ref-LESS case: the source token has no exact `token_image_ref`,
        // so the copy must ride the source's intrinsic `token_art`
        // descriptor (not its own stale/absent one) — and drop it when
        // the copy expires.
        let mut state = GameState::new_two_player(42);

        let source_art = crate::types::card::TokenArtDescriptor {
            power: Some(2),
            toughness: Some(2),
            colors: vec![ManaColor::Green],
            subtypes: vec!["Bear".to_string()],
            keywords: vec![],
            has_abilities: false,
        };
        let token_id = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        {
            let token = state.objects.get_mut(&token_id).unwrap();
            token.is_token = true;
            token.display_source = crate::game::game_object::DisplaySource::Token;
            token.token_image_ref = None;
            token.token_art = Some(source_art.clone());
        }
        let copier_id = create_creature(&mut state, 2, PlayerId(0), "Mockingbird", 1, 1);

        let mut events = Vec::new();
        let ability = make_copy_ability(
            token_id,
            copier_id,
            PlayerId(0),
            Some(Duration::UntilEndOfTurn),
        );
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        let copy = &state.objects[&copier_id];
        assert_eq!(
            copy.token_art,
            Some(source_art),
            "the copy renders from the source token's intrinsic body"
        );

        execute_cleanup(&mut state, &mut events);
        evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&copier_id].token_art, None,
            "a nontoken carries no art body of its own after revert"
        );
    }

    #[test]
    fn permanent_become_copy_is_pruned_when_object_leaves_battlefield() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Target Bear".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&target_id).unwrap().base_name = "Target Bear".to_string();
        let source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Copy Source".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&source_id).unwrap().base_name = "Copy Source".to_string();

        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: Vec::new(),
            },
            vec![TargetRef::Object(target_id)],
            source_id,
            PlayerId(0),
        );
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&source_id].name, "Target Bear");

        move_to_zone(&mut state, source_id, Zone::Graveyard, &mut events);
        assert_eq!(
            state.objects[&source_id].name, "Copy Source",
            "copy identity must not persist in graveyard after leaving the battlefield"
        );

        move_to_zone(&mut state, source_id, Zone::Battlefield, &mut events);
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&source_id].name, "Copy Source");
    }

    #[test]
    fn become_copy_preserves_additional_modifications() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Target Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let target = state.objects.get_mut(&target_id).unwrap();
            target.base_name = "Target Bear".to_string();
            target.set_copiable_base_power(Some(2));
            target.set_copiable_base_toughness(Some(2));
            target.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Bear".to_string()],
            };
        }
        let source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Mockingbird".to_string(),
            Zone::Battlefield,
        );
        {
            let source = state.objects.get_mut(&source_id).unwrap();
            source.base_name = "Mockingbird".to_string();
            source.set_copiable_base_power(Some(1));
            source.set_copiable_base_toughness(Some(1));
            source.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Bird".to_string()],
            };
            source.base_keywords = vec![Keyword::Flying];
        }

        let ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![
                    ContinuousModification::AddSubtype {
                        subtype: "Bird".to_string(),
                    },
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Flying,
                    },
                ],
            },
            vec![TargetRef::Object(target_id)],
            source_id,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        let source = state.objects.get(&source_id).unwrap();
        assert_eq!(source.name, "Target Bear");
        assert!(source.card_types.subtypes.iter().any(|i| i == "Bear"));
        assert!(source.card_types.subtypes.iter().any(|i| i == "Bird"));
        assert!(source.keywords.contains(&Keyword::Flying));
    }

    /// CR 202.1b + CR 707.9: a BecomeCopy "except it has no mana cost" exception
    /// strips the copied mana cost from the copy's copiable values. Because
    /// BecomeCopy re-applies `CopyValues` on every layer pass, the strip must
    /// survive re-evaluation — a one-shot bake would be overwritten with the
    /// copied {4}{R}{R}.
    #[test]
    fn become_copy_strips_mana_cost_and_survives_layer_reeval() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pricey Source".to_string(),
            Zone::Battlefield,
        );
        {
            let target = state.objects.get_mut(&target_id).unwrap();
            target.base_name = "Pricey Source".to_string();
            target.set_copiable_base_power(Some(3));
            target.set_copiable_base_toughness(Some(3));
            target.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Dragon".to_string()],
            };
            target.base_mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Red, ManaCostShard::Red],
                generic: 4,
            };
        }
        let clone_id = create_creature(&mut state, 2, PlayerId(0), "Clone", 0, 0);

        let ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![ContinuousModification::RemoveManaCost],
            },
            vec![TargetRef::Object(target_id)],
            clone_id,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        // Gains the source's characteristics but with no mana cost (mana value 0).
        assert_eq!(state.objects[&clone_id].name, "Pricey Source");
        assert_eq!(state.objects[&clone_id].mana_cost, ManaCost::NoCost);

        // The strip rides on the copied values, not a one-shot bake, so a second
        // layer pass must NOT restore the copied {4}{R}{R}.
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&clone_id].mana_cost, ManaCost::NoCost);
    }

    // ── Plan test 3/8: Chained copies ─────────────────────────────────────
    // CR 613.2c: After layer-1 application, the resulting values are
    // the object's copiable values. A copies B, then C copies A → C gets
    // B's characteristics (the copy of a copy).
    #[test]
    fn chained_copy_uses_current_copiable_values_not_base() {
        let mut state = GameState::new_two_player(42);
        let bear = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        state.objects.get_mut(&bear).unwrap().base_color = vec![ManaColor::Green];
        state.objects.get_mut(&bear).unwrap().base_keywords = vec![Keyword::Trample];

        let clone_a = create_creature(&mut state, 2, PlayerId(0), "Clone A", 0, 0);
        let clone_b = create_creature(&mut state, 3, PlayerId(0), "Clone B", 0, 0);

        let mut events = Vec::new();

        // Clone A becomes a copy of Bear
        let ability_a = make_copy_ability(bear, clone_a, PlayerId(0), None);
        resolve(&mut state, &ability_a, &mut events).unwrap();
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&clone_a].name, "Bear");

        // Clone B becomes a copy of Clone A (which is itself a copy of Bear)
        // CR 707.2: Copiable values include modifications from other copy effects
        let ability_b = make_copy_ability(clone_a, clone_b, PlayerId(0), None);
        resolve(&mut state, &ability_b, &mut events).unwrap();
        evaluate_layers(&mut state);

        let b = &state.objects[&clone_b];
        assert_eq!(b.name, "Bear", "should get Bear's name through the chain");
        assert_eq!(b.power(Reader::Outside), Some(2));
        assert_eq!(b.toughness(Reader::Outside), Some(2));
        assert_eq!(b.color, vec![ManaColor::Green]);
        assert!(b.keywords.contains(&Keyword::Trample));
    }

    // ── Plan test 4: intrinsic_copiable_values extraction ─────────────────
    #[test]
    fn intrinsic_copiable_values_reads_base_fields_only() {
        let mut state = GameState::new_two_player(42);
        let id = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.base_color = vec![ManaColor::Green];
            obj.base_mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            };
            // Set computed fields to different values (as if layer effects applied)
            obj.name = "Pumped Bear".to_string();
            obj.set_power(Some(5));
            obj.color = vec![ManaColor::Green, ManaColor::Blue];
        }

        let values = intrinsic_copiable_values(state.objects.get(&id).unwrap());
        assert_eq!(values.name, "Bear", "should use base_name, not name");
        assert_eq!(values.power, Some(2), "should use base_power, not power");
        assert_eq!(
            values.color,
            vec![ManaColor::Green],
            "should use base_color"
        );
        assert_eq!(
            values.mana_cost,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1
            },
            "should capture base_mana_cost"
        );
    }

    // ── Plan test 5: Layer reset with new base fields ─────────────────────
    #[test]
    fn layer_reset_restores_name_mana_cost_loyalty_from_base() {
        let mut state = GameState::new_two_player(42);
        let id = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.base_mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            };
            obj.base_loyalty = Some(3);
            // Simulate stale computed values from a previous layer evaluation
            obj.name = "Stale Name".to_string();
            obj.mana_cost = ManaCost::default();
            obj.set_loyalty(Some(99));
        }

        evaluate_layers(&mut state);

        let obj = state.objects.get(&id).unwrap();
        assert_eq!(obj.name, "Bear", "name must reset to base_name");
        assert_eq!(
            obj.mana_cost,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1
            },
            "mana_cost must reset to base_mana_cost"
        );
        assert_eq!(
            obj.loyalty(Reader::Outside),
            Some(3),
            "loyalty must reset to base_loyalty"
        );
    }

    // ── Plan test 9: Noncopy later-layer modifications not copied ─────────
    // CR 707.2: Copiable values do not include non-copy modifications.
    #[test]
    fn noncopy_modifications_are_not_copied() {
        let mut state = GameState::new_two_player(42);
        let target = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        let source = create_creature(&mut state, 2, PlayerId(0), "Clone", 0, 0);

        // Give the target a +3/+3 pump via a transient layer-7c effect
        state.add_transient_continuous_effect(
            target,
            PlayerId(0),
            Duration::Permanent,
            TargetFilter::SpecificObject { id: target },
            vec![
                ContinuousModification::AddPower { value: 3 },
                ContinuousModification::AddToughness { value: 3 },
            ],
            None,
        );
        evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&target].power(Reader::Outside),
            Some(5),
            "target is pumped"
        );

        // Clone copies the target — should get base 2/2, NOT pumped 5/5
        let mut events = Vec::new();
        let ability = make_copy_ability(target, source, PlayerId(0), None);
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        let s = &state.objects[&source];
        assert_eq!(
            s.power(Reader::Outside),
            Some(2),
            "copy should not inherit pump"
        );
        assert_eq!(
            s.toughness(Reader::Outside),
            Some(2),
            "copy should not inherit pump"
        );
    }

    // ── Plan test 11: No ETB/LTB events from copy change ─────────────────
    // CR 707.4: Changing what a permanent copies does not trigger ETB or LTB.
    #[test]
    fn become_copy_does_not_emit_etb_or_ltb_events() {
        let mut state = GameState::new_two_player(42);
        let target = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        let source = create_creature(&mut state, 2, PlayerId(0), "Clone", 0, 0);

        let mut events = Vec::new();
        let ability = make_copy_ability(target, source, PlayerId(0), None);
        resolve(&mut state, &ability, &mut events).unwrap();

        // Only EffectResolved should be emitted — no ZoneChange, no ETB
        for event in &events {
            assert!(
                !matches!(event, GameEvent::ZoneChanged { .. }),
                "copy change must not emit ZoneChange events"
            );
        }
    }

    // ── Plan test 12: Cleanup regression for non-copy UntilEndOfTurn ──────
    #[test]
    fn non_copy_until_end_of_turn_effects_still_expire_at_cleanup() {
        let mut state = GameState::new_two_player(42);
        let id = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);

        // Add a non-copy +1/+1 pump until end of turn
        state.add_transient_continuous_effect(
            id,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificObject { id },
            vec![
                ContinuousModification::AddPower { value: 1 },
                ContinuousModification::AddToughness { value: 1 },
            ],
            None,
        );
        evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&id].power(Reader::Outside),
            Some(3),
            "pumped before cleanup"
        );

        let mut events = Vec::new();
        execute_cleanup(&mut state, &mut events);
        evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&id].power(Reader::Outside),
            Some(2),
            "pump expired after cleanup"
        );
    }

    // ── Plan test 13: Token copy of copied permanent ──────────────────────
    // CR 707.2: CopyTokenOf should use current copiable values, not base.
    #[test]
    fn token_copy_of_copied_permanent_gets_copy_characteristics() {
        let mut state = GameState::new_two_player(42);
        let bear = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        state.objects.get_mut(&bear).unwrap().base_keywords = vec![Keyword::Trample];

        let clone = create_creature(&mut state, 2, PlayerId(0), "Clone", 0, 0);

        let mut events = Vec::new();

        // Clone becomes a copy of Bear
        let ability = make_copy_ability(bear, clone, PlayerId(0), None);
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&clone].name, "Bear");

        // Create a token that's a copy of Clone (which is a copy of Bear)
        let token_ability = ResolvedAbility::new(
            Effect::CopyTokenOf {
                target: TargetFilter::Any,
                owner: TargetFilter::Controller,
                source_filter: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                tapped: false,
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                extra_keywords: vec![],
                additional_modifications: vec![],
            },
            vec![TargetRef::Object(clone)],
            clone,
            PlayerId(0),
        );
        crate::game::effects::token_copy::resolve(&mut state, &token_ability, &mut events).unwrap();

        // Find the token — newest object
        let token_id = crate::types::identifiers::ObjectId(state.next_object_id - 1);
        let token = state.objects.get(&token_id).unwrap();
        assert_eq!(token.name, "Bear", "token should have Bear's name");
        assert_eq!(token.power(Reader::Outside), Some(2));
        assert!(token.keywords.contains(&Keyword::Trample));
        assert!(token.is_token);
    }

    // ── Plan test 14: DFC transform regression ────────────────────────────
    #[test]
    fn dfc_transform_still_works_after_refactor() {
        use crate::game::game_object::BackFaceData;
        use crate::game::transform::transform_permanent;

        let mut state = GameState::new_two_player(42);
        let id = create_creature(&mut state, 1, PlayerId(0), "Front Face", 2, 3);
        {
            let obj = state.objects.get_mut(&id).unwrap();
            // Set computed fields to match base (as evaluate_layers would)
            obj.set_power(Some(2));
            obj.set_toughness(Some(3));
            obj.card_types = obj.base_card_types.clone();
            obj.color = vec![ManaColor::Green];
            obj.base_color = vec![ManaColor::Green];
            obj.back_face = Some(BackFaceData {
                is_swap_snapshot: false,
                trigger_printed_origins: Vec::new(),
                name: "Back Face".to_string(),
                power: Some(5),
                toughness: Some(4),
                loyalty: None,
                printed_loyalty: None,
                defense: None,
                card_types: CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Creature],
                    subtypes: vec!["Werewolf".to_string()],
                },
                mana_cost: ManaCost::default(),
                keywords: vec![Keyword::Trample],
                abilities: vec![],
                trigger_definitions: Default::default(),
                replacement_definitions: Default::default(),
                static_definitions: Default::default(),
                color: vec![ManaColor::Red],
                printed_ref: None,
                modal: None,
                additional_cost: None,
                strive_cost: None,
                casting_restrictions: vec![],
                casting_options: vec![],
                layout_kind: None,
                parse_warnings: vec![],
            });
        }

        let mut events = Vec::new();
        transform_permanent(&mut state, id, &mut events).unwrap();

        let obj = state.objects.get(&id).unwrap();
        assert_eq!(obj.base_name, "Back Face");
        assert_eq!(obj.copiable_base_power(Reader::Outside), Some(5));
        assert_eq!(obj.copiable_base_toughness(Reader::Outside), Some(4));
        assert_eq!(obj.base_color, vec![ManaColor::Red]);
        assert!(obj.transformed);
        assert!(
            obj.back_face.is_some(),
            "front face stored for reverse transform"
        );

        // Transform back
        transform_permanent(&mut state, id, &mut events).unwrap();
        let obj = state.objects.get(&id).unwrap();
        assert_eq!(obj.base_name, "Front Face");
        assert_eq!(obj.copiable_base_power(Reader::Outside), Some(2));
        assert!(!obj.transformed);
    }

    // ── Plan test supplement: compute_current_copiable_values building block ──
    #[test]
    fn compute_current_copiable_values_with_no_effects_returns_base() {
        let mut state = GameState::new_two_player(42);
        let id = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        state.objects.get_mut(&id).unwrap().base_keywords = vec![Keyword::Trample];

        let values = compute_current_copiable_values(&state, id).unwrap();
        assert_eq!(values.name, "Bear");
        assert_eq!(values.power, Some(2));
        assert!(values.keywords.contains(&Keyword::Trample));
    }

    // ── Superior Spider-Man: zone-qualified clone + name/PT/type overrides ──
    // CR 707.9b + CR 613.1d + CR 613.1a: When a clone replacement carries
    // additional modifications (name, P/T, type additions), the resulting
    // permanent must end up with the target's abilities (from CopyValues) but
    // the overridden name + P/T (from SetName, SetPower, SetToughness) and
    // additional subtypes layered on top.
    #[test]
    fn become_copy_with_set_name_and_pt_and_subtype_overrides() {
        let mut state = GameState::new_two_player(42);

        // Set up Elesh Norn as the copy source in a graveyard (PlayerId(1)'s).
        let elesh = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Elesh Norn".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&elesh).unwrap();
            obj.base_name = "Elesh Norn".to_string();
            obj.set_copiable_base_power(Some(7));
            obj.set_copiable_base_toughness(Some(7));
            obj.base_card_types = CardType {
                supertypes: vec![crate::types::card_type::Supertype::Legendary],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Phyrexian".to_string(), "Praetor".to_string()],
            };
        }

        // Set up Superior Spider-Man on the battlefield (just-entered clone).
        let spidey = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Superior Spider-Man".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&spidey).unwrap();
            obj.base_name = "Superior Spider-Man".to_string();
            obj.set_copiable_base_power(Some(4));
            obj.set_copiable_base_toughness(Some(4));
            obj.base_card_types = CardType {
                supertypes: vec![crate::types::card_type::Supertype::Legendary],
                core_types: vec![CoreType::Creature],
                subtypes: vec![
                    "Spider".to_string(),
                    "Human".to_string(),
                    "Hero".to_string(),
                ],
            };
        }

        // Resolve BecomeCopy with exactly the modifications the parser would emit.
        let ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![
                    ContinuousModification::SetName {
                        name: "Superior Spider-Man".to_string(),
                    },
                    ContinuousModification::SetPower { value: 4 },
                    ContinuousModification::SetToughness { value: 4 },
                    ContinuousModification::AddSubtype {
                        subtype: "Spider".to_string(),
                    },
                    ContinuousModification::AddSubtype {
                        subtype: "Human".to_string(),
                    },
                    ContinuousModification::AddSubtype {
                        subtype: "Hero".to_string(),
                    },
                ],
            },
            vec![TargetRef::Object(elesh)],
            spidey,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        let result = state.objects.get(&spidey).unwrap();

        // Name override (CR 707.9b): not Elesh Norn.
        assert_eq!(result.name, "Superior Spider-Man");

        // P/T override (CR 707.9b + CR 613.4b SetPT): 4/4, not 7/7.
        assert_eq!(result.power(Reader::Outside), Some(4));
        assert_eq!(result.toughness(Reader::Outside), Some(4));

        // Types include Elesh Norn's (Phyrexian, Praetor) + Spider-Man's additive
        // list (Spider, Human, Hero) per CR 613.1d. `AddSubtype` is idempotent.
        for subtype in ["Phyrexian", "Praetor", "Spider", "Human", "Hero"] {
            assert!(
                result.card_types.subtypes.iter().any(|s| s == subtype),
                "missing subtype {subtype} in {:?}",
                result.card_types.subtypes
            );
        }
        // Core type preserved (Creature from Elesh Norn).
        assert!(result.card_types.core_types.contains(&CoreType::Creature));
    }

    // CR 707.9b + CR 707.2c: When a second copy effect targets a permanent
    // that already has a copy effect with an overridden name, the second copy
    // must see the overridden name as part of the copiable values, not the
    // original object's base name.
    #[test]
    fn chained_copy_reads_set_name_override_as_copiable_value() {
        let mut state = GameState::new_two_player(42);

        let elesh = create_creature(&mut state, 1, PlayerId(1), "Elesh Norn", 7, 7);
        let spidey = create_creature(&mut state, 2, PlayerId(0), "Superior Spider-Man", 4, 4);

        // Spider-Man copies Elesh Norn with SetName override.
        let spidey_ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![ContinuousModification::SetName {
                    name: "Superior Spider-Man".to_string(),
                }],
            },
            vec![TargetRef::Object(elesh)],
            spidey,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &spidey_ability, &mut events).unwrap();
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&spidey].name, "Superior Spider-Man");

        // Now a vanilla Clone copies Spider-Man.
        let clone = create_creature(&mut state, 3, PlayerId(0), "Clone", 0, 0);
        let clone_ability = make_copy_ability(spidey, clone, PlayerId(0), None);
        resolve(&mut state, &clone_ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        assert_eq!(
            state.objects[&clone].name, "Superior Spider-Man",
            "clone of Spider-Man copy should see the overridden name as copiable value (CR 707.9b)"
        );
    }

    // ── CR 707.9a: Retain printed trigger from source ─────────────────────
    //
    // Class: Irma, Part-Time Mutant / Cryptoplasm / Volrath's Shapeshifter —
    // the source object copies a target but retains its own printed trigger
    // ("and she has this ability"). The retained trigger must end up in the
    // source's `trigger_definitions` after Layer 1 application alongside any
    // copied triggers; idempotent under repeat application.
    #[test]
    fn become_copy_retains_printed_trigger_from_source() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ContinuousModification, TriggerDefinition,
        };
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let target = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        state.objects.get_mut(&target).unwrap().base_keywords = vec![Keyword::Trample];

        // Source ("Irma") has one printed trigger that must be retained.
        let source = create_creature(&mut state, 2, PlayerId(0), "Irma", 1, 1);
        let printed_trigger = TriggerDefinition::new(TriggerMode::Phase)
            .phase(crate::types::phase::Phase::BeginCombat)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            ));
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .base_trigger_definitions = Arc::new(vec![printed_trigger.clone()]);
        state.objects.get_mut(&source).unwrap().trigger_definitions =
            crate::types::definitions::Definitions::from(vec![printed_trigger.clone()]);

        // Build the BecomeCopy ability with the retain modification — exactly
        // what the parser emits for "except she has this ability" with
        // current_trigger_index = 0 — carrying the identity trigger
        // instantiation latches (the printed occurrence at index 0).
        let mut ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![
                    ContinuousModification::SetName {
                        name: "Irma".to_string(),
                    },
                    ContinuousModification::RetainPrintedTriggerFromSource {
                        source_trigger_index: 0,
                    },
                ],
            },
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        );
        evaluate_layers(&mut state);
        with_printed_trigger_identity(&state, &mut ability, source, 0);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        let copied = state.objects.get(&source).unwrap();
        // CopyValues overwrites trigger_definitions with the target's (Bear's)
        // empty list. SetName overrides the name back to "Irma". Then the
        // RetainPrintedTriggerFromSource pushes the printed trigger back.
        assert_eq!(copied.name, "Irma", "SetName must override the copy name");
        assert_eq!(
            copied.trigger_definitions.iter_all().count(),
            1,
            "exactly one trigger after retain (printed source trigger only — Bear has none); \
             got {:?}",
            copied.trigger_definitions.iter_all().collect::<Vec<_>>()
        );
        assert!(
            copied
                .trigger_definitions
                .iter_all()
                .any(|t| matches!(t.definition.mode, TriggerMode::Phase)),
            "retained trigger must be the printed BeginCombat phase trigger"
        );
    }

    // CR 707.9a: A retained ability is part of the COPIABLE values of the
    // copy. When a *second* copy effect targets a permanent that already
    // retained a trigger via a prior copy, the second copy must see the
    // retained trigger as one of the source's copiable triggers — i.e.
    // `compute_current_copiable_values` must honour
    // `RetainPrintedTriggerFromSource`, not silently drop it.
    //
    // Concrete scenario: Irma becomes a copy of a Bear (Irma's first copy
    // retains her own trigger). Then Phantasmal Image enters as a copy of
    // Irma — it must inherit the retained trigger as part of Irma's
    // copiable values. If `compute_current_copiable_values` short-circuits
    // on the unknown variant, the second copy's `trigger_definitions` will
    // be Bear's (empty) and the cycle breaks.
    #[test]
    fn retained_trigger_propagates_through_chained_copy() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ContinuousModification, TriggerDefinition,
        };
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);

        // Bear: vanilla 2/2 with no triggers.
        let bear = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);

        // Irma: 1/1 with a printed BoC phase trigger. Mirror the printed
        // setup the database uses (base_trigger_definitions + trigger_definitions
        // both populated).
        let irma = create_creature(&mut state, 2, PlayerId(0), "Irma", 1, 1);
        let printed_trigger = TriggerDefinition::new(TriggerMode::Phase)
            .phase(crate::types::phase::Phase::BeginCombat)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            ));
        state
            .objects
            .get_mut(&irma)
            .unwrap()
            .base_trigger_definitions = Arc::new(vec![printed_trigger.clone()]);
        state.objects.get_mut(&irma).unwrap().trigger_definitions =
            crate::types::definitions::Definitions::from(vec![printed_trigger.clone()]);

        // Step 1: Irma becomes a copy of Bear (with the retain modification —
        // exactly what the parser emits for "and she has this ability" — and
        // the identity trigger instantiation latches).
        let mut irma_to_bear = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![
                    ContinuousModification::SetName {
                        name: "Irma".to_string(),
                    },
                    ContinuousModification::RetainPrintedTriggerFromSource {
                        source_trigger_index: 0,
                    },
                ],
            },
            vec![TargetRef::Object(bear)],
            irma,
            PlayerId(0),
        );
        evaluate_layers(&mut state);
        with_printed_trigger_identity(&state, &mut irma_to_bear, irma, 0);
        let mut events = Vec::new();
        resolve(&mut state, &irma_to_bear, &mut events).unwrap();
        evaluate_layers(&mut state);
        // Sanity: Irma now has Bear's stats but retains her own trigger.
        assert_eq!(state.objects[&irma].name, "Irma");
        assert_eq!(
            state.objects[&irma].trigger_definitions.iter_all().count(),
            1,
            "step 1: Irma must keep her retained trigger"
        );

        // Step 2: Phantasmal Image (a vanilla 0/0 with no abilities of its
        // own) becomes a copy of Irma — uses the COPIABLE values of Irma,
        // which per CR 707.9a must include the retained trigger.
        let phantasmal = create_creature(&mut state, 3, PlayerId(0), "Phantasmal Image", 0, 0);
        let phantasmal_to_irma = make_copy_ability(irma, phantasmal, PlayerId(0), None);
        resolve(&mut state, &phantasmal_to_irma, &mut events).unwrap();
        evaluate_layers(&mut state);

        // The chained copy must propagate the retained trigger.
        let phantasmal_obj = state.objects.get(&phantasmal).unwrap();
        assert_eq!(
            phantasmal_obj.name, "Irma",
            "chained copy reads the SetName-overridden copiable name"
        );
        assert_eq!(
            phantasmal_obj.trigger_definitions.iter_all().count(),
            1,
            "CR 707.9a: chained copy must inherit the retained trigger as a \
             copiable value (compute_current_copiable_values must honour \
             RetainPrintedTriggerFromSource); got {:?}",
            phantasmal_obj
                .trigger_definitions
                .iter_all()
                .collect::<Vec<_>>()
        );
        assert!(
            phantasmal_obj
                .trigger_definitions
                .iter_all()
                .any(|t| matches!(t.definition.mode, TriggerMode::Phase)),
            "the propagated trigger must be the printed BoC phase trigger"
        );
    }

    #[test]
    fn granted_trigger_propagates_through_chained_copy() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ContinuousModification, TriggerDefinition,
        };
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let bear = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        let assassin = create_creature(&mut state, 2, PlayerId(0), "Callidus Assassin", 3, 3);
        let trigger = TriggerDefinition::new(TriggerMode::ChangesZone)
            .execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::Destroy {
                    target: TargetFilter::Typed(
                        crate::types::ability::TypedFilter::creature().properties(vec![
                            crate::types::ability::FilterProp::Another,
                            crate::types::ability::FilterProp::SameName,
                        ]),
                    ),
                    cant_regenerate: false,
                },
            ))
            .valid_card(TargetFilter::SelfRef)
            .destination(Zone::Battlefield);

        let assassin_to_bear = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![ContinuousModification::GrantTrigger {
                    trigger: Box::new(trigger.clone()),
                }],
            },
            vec![TargetRef::Object(bear)],
            assassin,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &assassin_to_bear, &mut events).unwrap();
        evaluate_layers(&mut state);
        assert!(
            state.objects[&assassin]
                .trigger_definitions
                .iter_all()
                .any(|t| t.definition == trigger),
            "the first copy must receive the granted trigger"
        );

        let image = create_creature(&mut state, 3, PlayerId(0), "Phantasmal Image", 0, 0);
        let image_to_assassin = make_copy_ability(assassin, image, PlayerId(0), None);
        resolve(&mut state, &image_to_assassin, &mut events).unwrap();
        evaluate_layers(&mut state);

        assert!(
            state.objects[&image]
                .trigger_definitions
                .iter_all()
                .any(|t| t.definition == trigger),
            "CR 707.9a: copy-effect granted triggers are copiable values"
        );
    }

    // CR 707.9a + CR 113.7a: "this ability" is the resolving ability itself. A
    // resolving ability that carries no trigger occurrence and no activation
    // identity names no ability, so nothing is retained — even when the holder's
    // printed slot at the parser's index holds a trigger. Positive partner on the
    // same board: `become_copy_retains_printed_trigger_from_source`, which
    // carries the trigger identity and retains exactly one trigger.
    #[test]
    fn retain_without_resolving_identity_retains_nothing() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ContinuousModification, TriggerDefinition,
        };
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let target = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        let source = create_creature(&mut state, 2, PlayerId(0), "Irma", 1, 1);
        let printed_trigger = TriggerDefinition::new(TriggerMode::Phase)
            .phase(crate::types::phase::Phase::BeginCombat)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            ));
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .base_trigger_definitions = Arc::new(vec![printed_trigger.clone()]);
        state.objects.get_mut(&source).unwrap().trigger_definitions =
            crate::types::definitions::Definitions::from(vec![printed_trigger]);

        // No `trigger_definition_ref`, no announced usage key, no provenance.
        let ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![
                    ContinuousModification::SetName {
                        name: "Irma".to_string(),
                    },
                    ContinuousModification::RetainPrintedTriggerFromSource {
                        source_trigger_index: 0,
                    },
                ],
            },
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        );
        evaluate_layers(&mut state);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        // Reach-guard: the copy itself resolved (Bear's 2/2 under the folded
        // name exception).
        let copied = &state.objects[&source];
        assert_eq!(
            copied.name, "Irma",
            "the copy and its name exception applied"
        );
        assert_eq!(
            (
                copied.power(Reader::Outside),
                copied.toughness(Reader::Outside)
            ),
            (Some(2), Some(2))
        );
        assert_eq!(
            copied.trigger_definitions.iter_all().count(),
            0,
            "fail closed: without a resolving identity no trigger is retained; got {:?}",
            copied.trigger_definitions.iter_all().collect::<Vec<_>>()
        );
    }

    // CR 707.9a: Activated-ability "except it has this ability" (Thespian's
    // Stage class) retains the source's printed activated ability on the copy.
    #[test]
    fn become_copy_retains_printed_ability_from_source() {
        use crate::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, ContinuousModification,
        };

        let mut state = GameState::new_two_player(42);
        let target = create_creature(&mut state, 1, PlayerId(0), "Urza's Saga", 2, 2);
        state.objects.get_mut(&target).unwrap().base_keywords = vec![Keyword::Trample];

        let source = create_creature(&mut state, 2, PlayerId(0), "Thespian's Stage", 0, 0);
        let copy_ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![],
            },
        )
        .cost(AbilityCost::Tap);
        state.objects.get_mut(&source).unwrap().base_abilities =
            Arc::new(vec![copy_ability.clone()]);

        let mut ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![
                    ContinuousModification::RetainPrintedAbilityFromSource {
                        source_ability_index: 0,
                    },
                ],
            },
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        );
        with_activated_identity(
            &state,
            &mut ability,
            source,
            &copy_ability,
            crate::types::ability::AbilityProvenance::Characteristic(
                crate::types::ability::CharacteristicSetRef::Own,
            ),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        let copied = state.objects.get(&source).unwrap();
        assert!(
            copied.abilities.iter().any(|a| a == &copy_ability),
            "retained activated copy ability must survive Layer 1; got {:?}",
            copied.abilities
        );
    }

    // CR 707.9a + CR 613.1a: "this ability" is bound at resolution and folded
    // into the copy's `CopyValues` payload even when another exception keeps the
    // legacy layered path; the retain itself is never installed as a layered
    // modification. Synthetic exception pair: no printed card pairs a layered
    // exception with "this ability" (nearest printed card: Volrath, the
    // Shapestealer, "except it's 7/5 and it has this ability", both foldable).
    #[test]
    fn retain_is_bound_at_resolution_even_on_the_legacy_layered_path() {
        use crate::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, ContinuousModification,
        };

        let mut state = GameState::new_two_player(42);
        let target = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        let source = create_creature(&mut state, 2, PlayerId(0), "Shapestealer", 0, 0);
        let copy_ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![],
            },
        )
        .cost(AbilityCost::Tap);
        state.objects.get_mut(&source).unwrap().base_abilities =
            Arc::new(vec![copy_ability.clone()]);

        let mut ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![
                    ContinuousModification::AddPower { value: 1 },
                    ContinuousModification::RetainPrintedAbilityFromSource {
                        source_ability_index: 0,
                    },
                ],
            },
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        );
        with_activated_identity(
            &state,
            &mut ability,
            source,
            &copy_ability,
            crate::types::ability::AbilityProvenance::Characteristic(
                crate::types::ability::CharacteristicSetRef::Own,
            ),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        let installed = state
            .transient_continuous_effects
            .iter()
            .find(|effect| {
                effect.modifications.iter().any(|modification| {
                    matches!(modification, ContinuousModification::CopyValues { .. })
                })
            })
            .expect("the copy effect is installed");
        // Reach-guard: the layered exception kept the legacy layered path.
        assert!(
            installed.modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::AddPower { .. }
            )),
            "AddPower must stay a layered modification; got {:?}",
            installed.modifications
        );
        assert!(
            !installed.modifications.iter().any(|modification| matches!(
                modification,
                ContinuousModification::RetainPrintedAbilityFromSource { .. }
                    | ContinuousModification::RetainPrintedTriggerFromSource { .. }
            )),
            "CR 707.9a: the retain is bound at resolution, never layered; got {:?}",
            installed.modifications
        );
        let payload_abilities = installed
            .modifications
            .iter()
            .find_map(|modification| {
                let ContinuousModification::CopyValues { values, .. } = modification else {
                    return None;
                };
                Some(values.abilities.clone())
            })
            .expect("the copy effect carries a CopyValues payload");
        assert!(
            payload_abilities.iter().any(|a| a == &copy_ability),
            "CR 707.9a: \"this ability\" is part of the copiable values; got {payload_abilities:?}"
        );
        let copied = &state.objects[&source];
        assert_eq!(
            copied.power(Reader::Outside),
            Some(3),
            "Bear's 2 plus the layered +1"
        );
        assert!(copied.abilities.iter().any(|a| a == &copy_ability));
    }

    // CR 602.2a + CR 707.9a: an announcement whose usage key names no
    // definition of its characteristic set binds `Unnamed`, and the copy keeps
    // no extra ability (fail closed). Synthetic: the key is built from a cost
    // the holder does not print; nearest printed card Thespian's Stage
    // ("{2}, {T}: This land becomes a copy of target land, except it has this
    // ability.").
    #[test]
    fn an_announcement_whose_key_names_no_definition_retains_nothing() {
        use crate::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, ContinuousModification,
        };

        let mut state = GameState::new_two_player(42);
        let target = create_creature(&mut state, 1, PlayerId(0), "Bear", 2, 2);
        let source = create_creature(&mut state, 2, PlayerId(0), "Stage", 0, 0);
        let retaining_effect = Effect::BecomeCopy {
            recipient: crate::types::ability::CopyRecipient::Source,
            target: TargetFilter::Any,
            duration: None,
            mana_value_limit: None,
            additional_modifications: vec![
                ContinuousModification::RetainPrintedAbilityFromSource {
                    source_ability_index: 0,
                },
            ],
        };
        let printed = AbilityDefinition::new(AbilityKind::Activated, retaining_effect.clone())
            .cost(AbilityCost::Tap);
        state.objects.get_mut(&source).unwrap().base_abilities = Arc::new(vec![printed]);
        // The key names a `{1}` ability the holder does not print.
        let unprinted = AbilityDefinition::new(AbilityKind::Activated, retaining_effect.clone())
            .cost(AbilityCost::Mana {
                cost: ManaCost::generic(1),
            });

        let mut ability = ResolvedAbility::new(
            retaining_effect,
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        );
        with_activated_identity(
            &state,
            &mut ability,
            source,
            &unprinted,
            crate::types::ability::AbilityProvenance::Characteristic(
                crate::types::ability::CharacteristicSetRef::Own,
            ),
        );
        assert_eq!(
            ability.context.announced_this_ability,
            Some(AnnouncedThisAbility::Unnamed),
            "the key names no printed definition, so the binding fails closed"
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        // Reach-guard: the copy itself applied.
        let copied = &state.objects[&source];
        assert_eq!(copied.name, "Bear", "the copy applied");
        assert_eq!(
            (
                copied.power(Reader::Outside),
                copied.toughness(Reader::Outside)
            ),
            (Some(2), Some(2))
        );
        assert!(
            !copied
                .abilities
                .iter()
                .any(|a| matches!(a.effect.as_ref(), Effect::BecomeCopy { .. })),
            "fail closed: an Unnamed binding retains nothing; got {:?}",
            copied.abilities
        );
    }

    /// CR 707.9a (issue #6009): Sakashima of a Thousand Faces — "except it has
    /// ~'s other abilities" retains the SOURCE's entire other ability surface
    /// (static abilities + keywords here) on the copy, not just a single
    /// indexed ability like `RetainPrintedAbilityFromSource`.
    #[test]
    fn become_copy_retains_all_other_abilities_from_source() {
        use crate::game::static_abilities::{check_static_ability, StaticCheckContext};
        use crate::types::ability::{
            ContinuousModification, ControllerRef, StaticDefinition, TypedFilter,
        };
        use crate::types::keywords::PartnerType;
        use crate::types::statics::{RuleModExemptionAction, StaticMode};

        let mut state = GameState::new_two_player(42);
        let target = create_creature(&mut state, 1, PlayerId(0), "Target Bear", 2, 2);

        let source = create_creature(&mut state, 2, PlayerId(0), "Sakashima", 3, 1);
        {
            let src = state.objects.get_mut(&source).unwrap();
            src.base_keywords = vec![Keyword::Partner(PartnerType::Generic)];
            src.base_static_definitions =
                Arc::new(vec![StaticDefinition::new(StaticMode::RuleModExemption {
                    action: RuleModExemptionAction::LegendRule,
                })
                .affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                ))]);
        }

        let ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![
                    ContinuousModification::RetainAllOtherAbilitiesFromSource,
                ],
            },
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        let copied = state.objects.get(&source).unwrap();
        // The copy target's characteristics (name, P/T) are copied normally.
        assert_eq!(copied.name, "Target Bear");
        assert_eq!(copied.power(Reader::Outside), Some(2));
        assert_eq!(copied.toughness(Reader::Outside), Some(2));
        // Sakashima's own other abilities survive the copy.
        assert!(
            copied
                .keywords
                .contains(&Keyword::Partner(PartnerType::Generic)),
            "Partner keyword must be retained; got {:?}",
            copied.keywords
        );
        assert!(
            check_static_ability(
                &state,
                StaticMode::RuleModExemption {
                    action: RuleModExemptionAction::LegendRule,
                },
                &StaticCheckContext {
                    target_id: Some(source),
                    ..Default::default()
                },
            ),
            "legend-rule RuleModExemption static must be retained on the copy"
        );
    }

    /// CR 707.9b + CR 707.9d: Machine God's Effigy's `SetCardTypes` copy
    /// exception provides Artifact as the copied card-type set. Changeling
    /// defines creature subtypes, so its CDA survives in both copies.
    /// CR 205.3d: Neither copy can gain creature subtypes without an eligible type.
    #[test]
    fn machine_gods_effigy_type_replacement_keeps_changeling_cda_for_later_copies() {
        let mut state = GameState::new_two_player(42);
        state.all_creature_types = vec!["Dragon".to_string(), "Elf".to_string()];

        let donor = create_creature(&mut state, 1, PlayerId(0), "Changeling Donor", 2, 2);
        let changeling_cda = StaticDefinition::continuous()
            .affected(TargetFilter::SelfRef)
            .modifications(vec![ContinuousModification::AddAllCreatureTypes])
            .cda();
        state
            .objects
            .get_mut(&donor)
            .unwrap()
            .base_static_definitions = Arc::new(vec![changeling_cda]);
        state.layers_dirty.mark_full();
        evaluate_layers(&mut state);
        assert!(
            state.objects[&donor]
                .card_types
                .subtypes
                .iter()
                .any(|i| i == "Dragon"),
            "reach guard: the donor's characteristic-defining Changeling static must apply"
        );

        let effigy = create_creature(&mut state, 2, PlayerId(0), "Machine God's Effigy", 0, 0);
        let effigy_copy = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![ContinuousModification::SetCardTypes {
                    core_types: vec![CoreType::Artifact],
                }],
            },
            vec![TargetRef::Object(donor)],
            effigy,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &effigy_copy, &mut events).unwrap();
        evaluate_layers(&mut state);

        let copied_effigy = &state.objects[&effigy];
        assert_eq!(
            copied_effigy.card_types.core_types,
            vec![CoreType::Artifact]
        );
        assert!(
            !copied_effigy
                .card_types
                .subtypes
                .iter()
                .any(|i| i == "Dragon"),
            "the noncreature Artifact copy must not retain a creature subtype from the donor CDA"
        );
        assert!(
            copied_effigy
                .static_definitions
                .iter_all()
                .any(|definition| definition.characteristic_defining
                    && definition
                        .modifications
                        .contains(&ContinuousModification::AddAllCreatureTypes)),
            "Effigy's copiable values must keep the subtype-defining CDA"
        );

        let copy_artifact = create_creature(&mut state, 3, PlayerId(0), "Copy Artifact", 0, 0);
        let copy_artifact_copy = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![ContinuousModification::AddType {
                    core_type: CoreType::Enchantment,
                }],
            },
            vec![TargetRef::Object(effigy)],
            copy_artifact,
            PlayerId(0),
        );
        resolve(&mut state, &copy_artifact_copy, &mut events).unwrap();
        evaluate_layers(&mut state);

        let copied_artifact = &state.objects[&copy_artifact];
        assert!(copied_artifact
            .card_types
            .core_types
            .contains(&CoreType::Artifact));
        assert!(copied_artifact
            .card_types
            .core_types
            .contains(&CoreType::Enchantment));
        assert!(
            !copied_artifact
                .card_types
                .core_types
                .contains(&CoreType::Creature),
            "a later Copy Artifact copy must not regain Creature"
        );
        assert!(
            !copied_artifact
                .card_types
                .subtypes
                .iter()
                .any(|i| i == "Dragon"),
            "a later Copy Artifact copy must not regain the donor's creature subtype"
        );
        assert!(
            copied_artifact
                .static_definitions
                .iter_all()
                .any(|definition| definition.characteristic_defining
                    && definition
                        .modifications
                        .contains(&ContinuousModification::AddAllCreatureTypes)),
            "a later Copy Artifact copy must inherit the subtype-defining CDA"
        );
    }

    // ── Reset regression: abilities revert when copy ends ─────────────────
    #[test]
    fn abilities_revert_to_empty_when_copy_expires() {
        use crate::types::ability::{AbilityDefinition, AbilityKind};

        let mut state = GameState::new_two_player(42);
        let target = create_creature(&mut state, 1, PlayerId(0), "Flyer", 2, 2);
        state.objects.get_mut(&target).unwrap().base_abilities =
            Arc::new(vec![AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Draw {
                    count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            )]);

        // Source has no abilities
        let source = create_creature(&mut state, 2, PlayerId(0), "Vanilla", 1, 1);

        let mut events = Vec::new();
        let ability =
            make_copy_ability(target, source, PlayerId(0), Some(Duration::UntilEndOfTurn));
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&source].abilities.len(), 1, "copied ability");

        execute_cleanup(&mut state, &mut events);
        evaluate_layers(&mut state);
        assert!(
            state.objects[&source].abilities.is_empty(),
            "abilities must revert to empty base after copy expires"
        );
    }

    // ── Issue #1558: Keyword grants via except clause synthesize triggers ─────
    #[test]
    fn become_copy_with_except_it_has_myriad_synthesizes_trigger() {
        use crate::types::ability::ContinuousModification;
        use crate::types::keywords::Keyword;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let target = create_creature(&mut state, 1, PlayerId(0), "Target", 2, 2);
        let source = create_creature(&mut state, 2, PlayerId(0), "Muddle", 1, 1);

        let mut events = Vec::new();
        let ability = ResolvedAbility::new(
            Effect::BecomeCopy {
                recipient: crate::types::ability::CopyRecipient::Source,
                target: TargetFilter::Any,
                duration: None,
                mana_value_limit: None,
                additional_modifications: vec![ContinuousModification::AddKeyword {
                    keyword: Keyword::Myriad,
                }],
            },
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        );

        resolve(&mut state, &ability, &mut events).unwrap();
        // evaluate_layers is now called unconditionally in resolve()

        let source_obj = state.objects.get(&source).unwrap();
        assert!(
            source_obj.keywords.contains(&Keyword::Myriad),
            "Myriad keyword should be granted via except clause"
        );
        let has_myriad_trigger = source_obj.trigger_definitions.iter_all().any(|trigger| {
            matches!(trigger.definition.mode, TriggerMode::Attacks)
                && matches!(trigger.definition.valid_card, Some(TargetFilter::SelfRef))
                && trigger
                    .definition
                    .execute
                    .as_deref()
                    .is_some_and(|ability| {
                        ability.optional && matches!(ability.effect.as_ref(), Effect::Myriad)
                    })
        });
        assert!(
            has_myriad_trigger,
            "Myriad attack trigger should be synthesized when keyword is granted"
        );
    }

    // ── Issue #1514: Dark Depths copied by Thespian's Stage → Marit Lage ──────
    //
    // CR 707.2: A copy does not copy counters, so Thespian's Stage becoming a
    // copy of Dark Depths produces a Dark Depths with ZERO ice counters. CR
    // 603.8: the copied state-triggered ability ("When Dark Depths has no ice
    // counters on it, sacrifice it. If you do, create Marit Lage") is re-checked
    // when a player would receive priority; with no ice counters it fires
    // immediately. Resolving the trigger sacrifices the copy and creates the
    // 20/20 flying indestructible legendary Avatar token.
    //
    // This drives the real runtime path: BecomeCopy resolution → layer
    // evaluation → a priority pass's state-trigger check → stack
    // resolution of the Sacrifice + "if you do, create" chain.
    #[test]
    fn copying_dark_depths_with_zero_counters_creates_marit_lage() {
        use crate::game::scenario::GameRunner;
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::card_type::{CoreType, Supertype};
        use crate::types::counter::CounterType;
        use crate::types::game_state::WaitingFor;
        use crate::types::keywords::Keyword;
        use crate::types::triggers::TriggerMode;

        const DARK_DEPTHS_TEXT: &str = "Dark Depths enters the battlefield with ten ice counters on it.\n{3}: Remove an ice counter from Dark Depths.\nWhen Dark Depths has no ice counters on it, sacrifice it. If you do, create Marit Lage, a legendary 20/20 black Avatar creature token with flying and indestructible.";

        let parsed = parse_oracle_text(
            DARK_DEPTHS_TEXT,
            "Dark Depths",
            &[],
            &["Land".to_string()],
            &[],
        );
        // Sanity: the parser yields the state-triggered "has no ice counters"
        // ability that the copy must inherit (CR 603.8).
        assert!(
            parsed
                .triggers
                .iter()
                .any(|t| t.mode == TriggerMode::StateCondition),
            "Dark Depths must parse a StateCondition trigger; got {:?}",
            parsed.triggers
        );

        let mut state = GameState::new_two_player(42);
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);

        // Helper to install Dark Depths' parsed printed abilities onto a land.
        let install_dark_depths =
            |state: &mut GameState, id: crate::types::identifiers::ObjectId| {
                let obj = state.objects.get_mut(&id).unwrap();
                obj.base_card_types = CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Land],
                    subtypes: vec![],
                };
                obj.card_types = obj.base_card_types.clone();
                obj.base_abilities = Arc::new(parsed.abilities.clone());
                obj.base_trigger_definitions = Arc::new(parsed.triggers.clone());
                obj.base_replacement_definitions = Arc::new(parsed.replacements.clone());
            };

        // Target: a real Dark Depths on the battlefield with its 10 ice counters.
        let dark_depths = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Dark Depths".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&dark_depths).unwrap().base_name = "Dark Depths".to_string();
        install_dark_depths(&mut state, dark_depths);
        state
            .objects
            .get_mut(&dark_depths)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Generic("ice".to_string()), 10);

        // Source: Thespian's Stage (a Land). Its "{2}, {T}: becomes a copy of
        // target land, except it has this ability" produces a BecomeCopy effect.
        let stage = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Thespian's Stage".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&stage).unwrap();
            obj.base_name = "Thespian's Stage".to_string();
            obj.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Land],
                subtypes: vec![],
            };
            obj.card_types = obj.base_card_types.clone();
        }

        evaluate_layers(&mut state);

        // Thespian's Stage becomes a copy of Dark Depths (CR 707.2). The copy
        // inherits Dark Depths' abilities but NOT its ice counters.
        let mut events = Vec::new();
        let ability = make_copy_ability(dark_depths, stage, PlayerId(0), None);
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        // The copy is a Dark Depths with zero ice counters and the state trigger.
        let stage_obj = state.objects.get(&stage).unwrap();
        assert_eq!(stage_obj.name, "Dark Depths", "copy is named Dark Depths");
        assert_eq!(
            stage_obj
                .counters(Reader::Outside)
                .get(&CounterType::Generic("ice".to_string()))
                .copied()
                .unwrap_or(0),
            0,
            "CR 707.2: a copy does not copy counters — the Stage copy has no ice counters"
        );
        assert!(
            stage_obj
                .trigger_definitions
                .iter_all()
                .any(|t| t.definition.mode == TriggerMode::StateCondition),
            "the copy must inherit Dark Depths' state-triggered ability (CR 603.8)"
        );

        // CR 603.8 + CR 117.1: state triggers are checked whenever a player would
        // receive priority, so P0's pass puts the sacrifice trigger on the stack.
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut runner = GameRunner::from_state(state);
        runner
            .act(crate::types::actions::GameAction::PassPriority)
            .expect("P0 passes priority");
        assert!(
            runner
                .state()
                .stack
                .iter()
                .any(|entry| entry.source_id == stage),
            "reach: the copy's state trigger is on the stack"
        );
        runner.advance_until_stack_empty();
        let state = runner.state();

        // The copy must have been sacrificed (CR 603.8 → CR 701.21 Sacrifice).
        assert!(
            !state.battlefield.contains(&stage),
            "the Dark Depths copy must be sacrificed when it has no ice counters"
        );

        // A Marit Lage token (legendary 20/20 black Avatar, flying + indestructible)
        // must have been created (CR 111.1 / 707.2 combo payoff).
        let marit_lage = state
            .battlefield
            .iter()
            .filter_map(|id| state.objects.get(id))
            .find(|obj| obj.is_token && obj.name == "Marit Lage")
            .expect("Marit Lage token must be created");
        assert_eq!(
            marit_lage.power(Reader::Outside),
            Some(20),
            "Marit Lage is 20 power"
        );
        assert_eq!(
            marit_lage.toughness(Reader::Outside),
            Some(20),
            "Marit Lage is 20 toughness"
        );
        assert!(
            marit_lage
                .card_types
                .supertypes
                .contains(&Supertype::Legendary),
            "Marit Lage is legendary"
        );
        assert!(
            marit_lage.card_types.subtypes.iter().any(|s| s == "Avatar"),
            "Marit Lage is an Avatar"
        );
        assert!(
            marit_lage.keywords.contains(&Keyword::Flying),
            "Marit Lage has flying"
        );
        assert!(
            marit_lage.keywords.contains(&Keyword::Indestructible),
            "Marit Lage has indestructible"
        );
    }

    // ---- Zygon Infiltrator: target-relative `ForAsLongAs { IsTapped }` ----

    /// CR 611.2b + CR 110.5d: a `BecomeCopy` with a "for as long as that creature
    /// remains tapped" duration tracks the COPY TARGET's tap state. The copy
    /// holds while the target is tapped and lapses when the target untaps — even
    /// though the copy modification applies to the SOURCE and the source's own
    /// tap state never changes. This is the exact Zygon Infiltrator bug.
    #[test]
    fn become_copy_for_as_long_as_target_tapped_tracks_target() {
        use crate::types::ability::ObjectScope;

        let mut state = GameState::new_two_player(7);
        // Target: a tapped 3/3 the source will copy.
        let target_id = create_creature(&mut state, 1, PlayerId(0), "Tapped Bear", 3, 3);
        state.objects.get_mut(&target_id).unwrap().tapped = true;
        // Source: a 1/1 that becomes the copy. It is UNTAPPED and stays untapped
        // (Zygon's activation cost has no {T}).
        let source_id = create_creature(&mut state, 2, PlayerId(0), "Zygon", 1, 1);
        state.objects.get_mut(&source_id).unwrap().tapped = false;

        let duration = Some(Duration::ForAsLongAs {
            condition: StaticCondition::IsTapped {
                scope: ObjectScope::Target,
            },
        });
        let ability = make_copy_ability(target_id, source_id, PlayerId(0), duration);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        // While the target is tapped, the copy applies even though the source is
        // untapped — the duration tracks the target, not the source.
        let source = state.objects.get(&source_id).unwrap();
        assert_eq!(
            source.power(Reader::Outside),
            Some(3),
            "copy must apply while the TARGET is tapped (source is untapped)"
        );
        assert_eq!(source.name, "Tapped Bear");

        // Untap the target → the `ForAsLongAs { IsTapped { Target } }` duration
        // ends and the copy lapses.
        state.objects.get_mut(&target_id).unwrap().tapped = false;
        evaluate_layers(&mut state);
        let source = state.objects.get(&source_id).unwrap();
        assert_eq!(
            source.power(Reader::Outside),
            Some(1),
            "copy must lapse once the target untaps (CR 611.2b)"
        );
        assert_eq!(source.name, "Zygon");
    }

    /// Divergence guard: with `affected = SpecificObject { source }` but the
    /// duration subject bound to the TARGET, toggling the SOURCE's tap state must
    /// have NO effect on the duration — only the target's tap state matters. This
    /// pins the exact bug (source-binding) so it cannot silently return.
    #[test]
    fn become_copy_duration_ignores_source_tap_state() {
        use crate::types::ability::ObjectScope;

        let mut state = GameState::new_two_player(11);
        let target_id = create_creature(&mut state, 1, PlayerId(0), "Tapped Bear", 3, 3);
        state.objects.get_mut(&target_id).unwrap().tapped = true;
        let source_id = create_creature(&mut state, 2, PlayerId(0), "Zygon", 1, 1);
        // Source starts UNTAPPED — under the old (buggy) SourceIsTapped binding
        // the copy would never apply.
        state.objects.get_mut(&source_id).unwrap().tapped = false;

        let duration = Some(Duration::ForAsLongAs {
            condition: StaticCondition::IsTapped {
                scope: ObjectScope::Target,
            },
        });
        let ability = make_copy_ability(target_id, source_id, PlayerId(0), duration);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);
        assert_eq!(
            state
                .objects
                .get(&source_id)
                .unwrap()
                .power(Reader::Outside),
            Some(3),
            "copy applies with untapped source because the TARGET is tapped"
        );

        // Tap the source (target still tapped) → still applies.
        state.objects.get_mut(&source_id).unwrap().tapped = true;
        evaluate_layers(&mut state);
        assert_eq!(
            state
                .objects
                .get(&source_id)
                .unwrap()
                .power(Reader::Outside),
            Some(3),
            "tapping the source must not change the duration"
        );

        // Untap the source while the target stays tapped → STILL applies. Source
        // tap state is irrelevant; only the target's matters.
        state.objects.get_mut(&source_id).unwrap().tapped = false;
        evaluate_layers(&mut state);
        assert_eq!(
            state
                .objects
                .get(&source_id)
                .unwrap()
                .power(Reader::Outside),
            Some(3),
            "source tap state must not gate a target-relative duration"
        );
    }

    /// `duration_subject` is captured at resolution time and carried on the TCE.
    #[test]
    fn become_copy_captures_duration_subject_on_tce() {
        use crate::types::ability::ObjectScope;

        let mut state = GameState::new_two_player(13);
        let target_id = create_creature(&mut state, 1, PlayerId(0), "Tapped Bear", 3, 3);
        state.objects.get_mut(&target_id).unwrap().tapped = true;
        let source_id = create_creature(&mut state, 2, PlayerId(0), "Zygon", 1, 1);

        let duration = Some(Duration::ForAsLongAs {
            condition: StaticCondition::IsTapped {
                scope: ObjectScope::Target,
            },
        });
        let ability = make_copy_ability(target_id, source_id, PlayerId(0), duration);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let tce = state
            .transient_continuous_effects
            .iter()
            .find(|t| t.source_id == source_id)
            .expect("BecomeCopy must register a TCE");
        assert_eq!(
            tce.duration_subject,
            Some(ObjectIncarnationRef::from_object(
                &state.objects[&target_id]
            )),
            "the copy TARGET must be captured as the duration subject"
        );
        assert_eq!(
            tce.affected,
            TargetFilter::SpecificObject { id: source_id },
            "the copy modification still applies to the SOURCE"
        );
    }

    #[test]
    fn assimilation_aegis_copy_follows_attached_host_and_ends_on_detach() {
        use crate::game::ability_utils::build_resolved_from_def_with_targets;
        use crate::game::effects::attach::{attach_to, unattach};
        use crate::game::effects::resolve_ability_chain;
        use crate::game::filter::{matches_target_filter, FilterContext};
        use crate::parser::oracle_trigger::parse_trigger_line;

        let mut state = GameState::new_two_player(17);
        let donor = create_creature(&mut state, 1, PlayerId(1), "Exiled Beast", 5, 4);
        let mut events = Vec::new();
        let first_host = create_creature(&mut state, 2, PlayerId(0), "First Host", 1, 1);
        let second_host = create_creature(&mut state, 3, PlayerId(0), "Second Host", 2, 2);
        let equipment = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Assimilation Aegis".to_string(),
            Zone::Battlefield,
        );
        {
            let aegis = state.objects.get_mut(&equipment).unwrap();
            aegis.base_name = "Assimilation Aegis".to_string();
            aegis.base_card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Artifact],
                subtypes: vec!["Equipment".to_string()],
            };
            aegis.card_types = aegis.base_card_types.clone();
        }

        let etb = parse_trigger_line(
            "When ~ enters, exile up to one target creature until ~ leaves the battlefield.",
            "Assimilation Aegis",
        );
        let etb_ability = build_resolved_from_def_with_targets(
            etb.execute.as_ref().expect("ETB must execute"),
            equipment,
            PlayerId(0),
            vec![TargetRef::Object(donor)],
        );
        resolve_ability_chain(&mut state, &etb_ability, &mut events, 0).unwrap();
        assert_eq!(state.objects[&donor].zone, Zone::Exile);
        assert!(state
            .exile_links
            .iter()
            .any(|link| link.source_id == equipment && link.exiled_id == donor));

        attach_to(&mut state, equipment, first_host);
        let attached = parse_trigger_line(
            "Whenever ~ becomes attached to a creature, for as long as ~ remains attached to it, that creature becomes a copy of a creature card exiled with ~.",
            "Assimilation Aegis",
        );
        let execute = attached
            .execute
            .as_ref()
            .expect("attached trigger must execute");
        let Effect::BecomeCopy { target, .. } = &*execute.effect else {
            panic!("attached trigger must resolve BecomeCopy");
        };
        let context = FilterContext::from_source(&state, equipment);
        assert!(matches_target_filter(&state, donor, target, &context));
        assert!(!matches_target_filter(&state, first_host, target, &context));
        let ability = build_resolved_from_def_with_targets(
            execute,
            equipment,
            PlayerId(0),
            vec![TargetRef::Object(donor)],
        );

        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&first_host].name, "Exiled Beast");
        assert_eq!(state.objects[&first_host].power(Reader::Outside), Some(5));
        assert_eq!(state.objects[&equipment].name, "Assimilation Aegis");
        assert_eq!(state.objects[&equipment].power(Reader::Outside), None);

        unattach(&mut state, equipment);
        assert_eq!(state.objects[&first_host].name, "First Host");
        assert_eq!(state.objects[&first_host].power(Reader::Outside), Some(1));

        attach_to(&mut state, equipment, first_host);
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&first_host].name, "First Host");
        assert_eq!(state.objects[&first_host].power(Reader::Outside), Some(1));

        attach_to(&mut state, equipment, second_host);
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&first_host].name, "First Host");
        assert_eq!(state.objects[&second_host].name, "Second Host");

        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        evaluate_layers(&mut state);
        assert_eq!(state.objects[&first_host].name, "First Host");
        assert_eq!(state.objects[&second_host].name, "Exiled Beast");
        assert_eq!(state.objects[&second_host].power(Reader::Outside), Some(5));
        assert_eq!(state.objects[&equipment].name, "Assimilation Aegis");
    }

    /// CR 707.2: Keyword abilities such as Persist are copiable values. When
    /// the copied object carries the keyword but its printed trigger list was
    /// not populated (or was stripped before the copy snapshot), the copy must
    /// still receive the synthesized dies trigger so Persist/Undying function.
    #[test]
    fn become_copy_installs_keyword_triggers_for_copied_keywords() {
        let mut state = GameState::new_two_player(42);
        let target = create_creature(&mut state, 1, PlayerId(0), "Persist Bear", 2, 2);
        {
            let obj = state.objects.get_mut(&target).unwrap();
            obj.base_keywords = vec![Keyword::Persist];
            obj.keywords = vec![Keyword::Persist];
        }

        let clone = create_creature(&mut state, 2, PlayerId(0), "Clone", 0, 0);
        let ability = make_copy_ability(target, clone, PlayerId(0), None);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        evaluate_layers(&mut state);

        assert!(
            state.objects[&clone].keywords.contains(&Keyword::Persist),
            "copy must receive Persist keyword"
        );
        assert!(
            state.objects[&clone]
                .trigger_definitions
                .iter_all()
                .any(|trigger| {
                    KeywordTriggerInstaller::trigger_matches_keyword_kind(
                        &trigger.definition,
                        &Keyword::Persist,
                    )
                }),
            "copy must carry Persist's dies trigger even when the target had no printed trigger entry"
        );

        state.objects.get_mut(&clone).unwrap().set_damage_marked(99);
        let mut death_events = Vec::new();
        crate::game::sba::check_state_based_actions(&mut state, &mut death_events);
        crate::game::triggers::process_triggers(&mut state, &death_events);
        while !state.stack.is_empty() {
            crate::game::stack::resolve_top(&mut state, &mut Vec::new());
        }

        assert_eq!(
            state.objects[&clone].zone,
            Zone::Battlefield,
            "Persist copy must return to the battlefield"
        );
        assert!(
            state.objects[&clone]
                .counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1)
                .copied()
                .unwrap_or(0)
                >= 1,
            "Persist copy must re-enter with a -1/-1 counter"
        );
    }

    /// CR 707.9b + CR 208.4b: an exception that sets power or toughness also sets that
    /// half of the base without the perpetual bonus.
    #[test]
    fn a_folded_power_or_toughness_exception_sets_its_half_of_the_perpetual_base() {
        let object = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Copy".to_string(),
            Zone::Battlefield,
        );
        let mut values = crate::game::printed_cards::intrinsic_copiable_values(&object);
        let mut fold = |perpetual_base_pt, exception: FoldableCopyException<'_>| {
            values.perpetual_base_pt = perpetual_base_pt;
            exception.apply(&mut values, None, &[]);
            values.perpetual_base_pt
        };
        let power = FoldableCopyException::SetPower { value: &7 };
        let toughness = FoldableCopyException::SetToughness { value: &8 };
        assert_eq!(fold(Some((2, 3)), power), Some((7, 3)));
        assert_eq!(fold(Some((2, 3)), toughness), Some((2, 8)));
        assert_eq!(fold(None, power), None);
        assert_eq!(fold(None, toughness), None);
    }

    /// CR 707.9a + CR 702.6a: the folded (copy effect) and stamped (copy token,
    /// extra keyword) exception paths give an added equip keyword the same ability,
    /// written with the object's mana cost, and none without a mana cost (CR 118.6).
    #[test]
    fn every_copy_exception_path_installs_the_equip_ability() {
        let keyword = Keyword::Equip(ManaCost::SelfManaCost);
        for (mana_cost, expected) in [
            (ManaCost::generic(3), Some(ManaCost::generic(3))),
            (ManaCost::NoCost, None),
        ] {
            let mut object = GameObject::new(
                ObjectId(1),
                CardId(1),
                PlayerId(0),
                "Copy".to_string(),
                Zone::Battlefield,
            );
            object.mana_cost = mana_cost.clone();

            let mut values = crate::game::printed_cards::intrinsic_copiable_values(&object);
            values.mana_cost = mana_cost.clone();
            FoldableCopyException::AddKeyword { keyword: &keyword }.apply(&mut values, None, &[]);

            let mut stamped = object.clone();
            crate::game::effects::token_copy::apply_immediate_copy_token_modifications_to_object(
                &mut stamped,
                &[ContinuousModification::AddKeyword {
                    keyword: keyword.clone(),
                }],
                &[],
            );
            let mut extra = object.clone();
            crate::game::effects::token::grant_copy_extra_keywords(
                &mut extra,
                std::slice::from_ref(&keyword),
            );

            for abilities in [
                &values.abilities,
                &stamped.abilities,
                &stamped.base_abilities,
                &extra.abilities,
                &extra.base_abilities,
            ] {
                let costs: Vec<_> = abilities.iter().map(|a| a.cost.clone()).collect();
                let expected: Vec<_> = expected
                    .iter()
                    .map(|cost| Some(AbilityCost::Mana { cost: cost.clone() }))
                    .collect();
                assert_eq!(costs, expected, "{mana_cost:?}");
            }
        }
    }
}
