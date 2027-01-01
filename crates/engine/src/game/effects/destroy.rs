use std::collections::HashSet;

use crate::game::replacement::{self, ReplacementResult};
use crate::game::zone_pipeline::{
    self, ApprovedZoneChange, DeliveryCtx, ExileLinkSpec, ZoneDeliveryResult,
};
use crate::types::ability::{
    Effect, EffectError, EffectKind, FilterProp, InstructionJoin, ResolvedAbility, TargetFilter,
    TargetRef, TypedFilter,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, PendingDestroyProvenance, ZoneChangeAnnouncement};
use crate::types::identifiers::ObjectId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::zones::Zone;

/// CR 701.8a + CR 614.5 + CR 614.6: Apply an accepted Destroy proposed event.
///
/// Routes the inner `ZoneChange(Battlefield → Graveyard)` through the
/// replacement pipeline (CR 614.6) so regeneration (CR 701.8c), redirects
/// (e.g., Rest in Peace → exile), and leaves-the-battlefield replacements
/// all compose on the destruction event.
///
/// Shared by the fresh-destroy path (`resolve`/`resolve_all`) and the
/// post-replacement-choice delivery path (`handle_replacement_choice`).
///
/// Returns `true` on success, `false` if the inner ZoneChange itself
/// needed a replacement choice (caller must not advance).
pub(crate) fn destroy_approved_outer(
    state: &mut GameState,
    event: ProposedEvent,
    events: &mut Vec<GameEvent>,
) -> bool {
    match event {
        ProposedEvent::Destroy {
            object_id,
            source,
            applied,
            ..
        } => {
            // CR 614.5: replacements spent on the destruction cannot apply
            // again to its modified inner move.
            let mut zone_proposed =
                ProposedEvent::zone_change(object_id, Zone::Battlefield, Zone::Graveyard, source);
            zone_proposed.applied_set_mut().extend(applied);
            match replacement::replace_event(state, zone_proposed, events) {
                ReplacementResult::Execute(zone_event) => {
                    // CR 701.8a + CR 614: the inner ZoneChange already cleared the
                    // replacement consult — seal it as a proof token and deliver
                    // through the single pipeline tail so a destruction redirected
                    // to the battlefield (e.g. "would die → return tapped/with
                    // counters") gets the same enter_tapped / enter_with_counters /
                    // ETB-counter-static treatment as any other entry.
                    if !deliver_destruction_zone_change(state, zone_event, source, events) {
                        return false;
                    }
                }
                ReplacementResult::Prevented => {}
                ReplacementResult::NeedsChoice(player) => {
                    // CR 701.8a + CR 702.89a: the approved destruction still
                    // owes its report after the nested Aura move resumes.
                    if let Some(pending) = state.pending_replacement.as_mut() {
                        pending.destroy_provenance = Some(PendingDestroyProvenance {
                            object_id,
                            source_id: source,
                        });
                    }
                    state.set_waiting_for(replacement::replacement_choice_waiting_for(
                        player, state,
                    ));
                    return false;
                }
            }
            events.push(GameEvent::creature_destroyed(state, object_id, source));
            true
        }
        ProposedEvent::ZoneChange { .. } => {
            // CR 614.6: the outer Destroy replacement redirected directly to a
            // zone change. Deliver through the pipeline tail so a redirect to the
            // battlefield gets the full delivery treatment, not a bare move.
            deliver_destruction_zone_change(state, event, None, events)
        }
        _ => true,
    }
}

/// CR 701.8a + CR 614.6: deliver an already-approved held child destruction.
pub fn apply_destroy_after_replacement(
    state: &mut GameState,
    event: ProposedEvent,
    events: &mut Vec<GameEvent>,
) -> bool {
    destroy_approved_outer(state, event, events)
}

/// CR 701.8a + CR 614.6: Deliver a post-replacement destruction `ZoneChange`
/// through the single zone-pipeline tail (`zone_pipeline::deliver`).
///
/// The event has already cleared the replacement consult, so it is sealed via
/// the `approve_post_replacement` proof token (which preserves its `applied`
/// set and re-validates that it is a ZoneChange). Routing through `deliver`
/// gives a destruction redirected to the battlefield the full enter-tapped /
/// enter-with-counters / ETB-counter-static delivery tail instead of a bare
/// `move_to_zone`. Returns `true` on completion, `false` if the delivery tail
/// itself surfaced a replacement choice (`state.waiting_for` is already set).
fn deliver_destruction_zone_change(
    state: &mut GameState,
    zone_event: ProposedEvent,
    source: Option<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> bool {
    let Ok(approved) = ApprovedZoneChange::approve_post_replacement(zone_event) else {
        // Defensive: the inner proposal is always a ZoneChange.
        return true;
    };
    let ctx = DeliveryCtx {
        source_id: source,
        exile_links: ExileLinkSpec::default(),
        drain: crate::types::game_state::PostReplacementDrainOwner::DeliveryTail,
    };
    !matches!(
        zone_pipeline::deliver(state, approved, ctx, events),
        ZoneDeliveryResult::NeedsChoice(_)
    )
}

/// Outcome of destroying a single object through the guarded path.
///
/// Lets callers (the top-level `Effect::Destroy` loop and the counter-source
/// rider) map a single-object destruction onto their own control flow:
/// `Completed`/`Skipped` continue, `NeedsChoice` requires returning without
/// advancing because the replacement pipeline set `state.waiting_for`.
pub(crate) enum DestroyOutcome {
    /// The object was destroyed (or its destruction was replaced/prevented
    /// inline, e.g. regeneration) — caller may continue.
    Completed,
    /// A guard fired (emblem CR 114.5, not on battlefield, or indestructible
    /// CR 702.12b) so nothing was destroyed — caller may continue.
    Skipped,
    /// A replacement requires a player choice mid-resolution; `state.waiting_for`
    /// is already set. Caller must return without advancing.
    NeedsChoice,
}

/// CR 114.5 / CR 701.8a / CR 702.12b: Destroy a single object through the
/// emblem, zone, and indestructible guards followed by the replacement-aware
/// destruction pipeline.
///
/// Factored out of `resolve`'s per-target loop body so that any caller wanting
/// to destroy one determined object (the top-level Destroy effect, the
/// counter-source rider in `counter.rs`) shares exactly one guarded path — the
/// guards (CR 114.5 emblem, battlefield-zone, CR 702.12b indestructible) live
/// here, *before* `ProposedEvent::Destroy`, so they cannot be bypassed.
pub(crate) fn destroy_single_object(
    state: &mut GameState,
    object_id: ObjectId,
    source: ObjectId,
    cant_regenerate: bool,
    events: &mut Vec<GameEvent>,
) -> DestroyOutcome {
    // CR 614.1 + CR 616.1: retain a terminal owner before any pausable consult.
    if replacement::destruction_may_pause(state, object_id, Some(source), cant_regenerate) {
        return match zone_pipeline::admit_staged_single_destroy_events_only(
            state,
            object_id,
            Some(source),
            cant_regenerate,
            None,
            events,
        ) {
            zone_pipeline::StagedFamilyOutcome::Settled => DestroyOutcome::Completed,
            zone_pipeline::StagedFamilyOutcome::Paused => DestroyOutcome::NeedsChoice,
        };
    }
    destroy_single_object_known_no_pause(state, object_id, source, cant_regenerate, events)
}

/// CR 114.5 + CR 701.8a + CR 702.12b: guarded destruction after the population's
/// pause predicate has ruled out retained delivery.
fn destroy_single_object_known_no_pause(
    state: &mut GameState,
    object_id: ObjectId,
    source: ObjectId,
    cant_regenerate: bool,
    events: &mut Vec<GameEvent>,
) -> DestroyOutcome {
    let Some(obj) = state.objects.get(&object_id) else {
        return DestroyOutcome::Skipped;
    };

    // CR 114.5: Emblems are neither cards nor permanents — cannot be destroyed.
    if obj.is_emblem {
        return DestroyOutcome::Skipped;
    }

    // CR 701.8a: Destroy moves a permanent from the battlefield to its owner's
    // graveyard — only battlefield objects are destroyable.
    if obj.zone != Zone::Battlefield {
        return DestroyOutcome::Skipped;
    }

    // CR 702.12b: A permanent with indestructible can't be destroyed.
    if obj.has_keyword(&crate::types::keywords::Keyword::Indestructible) {
        return DestroyOutcome::Skipped;
    }

    let proposed = ProposedEvent::Destroy {
        object_id,
        source: Some(source),
        cant_regenerate,
        applied: HashSet::new(),
    };

    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) => {
            if destroy_approved_outer(state, event, events) {
                DestroyOutcome::Completed
            } else {
                DestroyOutcome::NeedsChoice
            }
        }
        ReplacementResult::Prevented => DestroyOutcome::Completed,
        ReplacementResult::NeedsChoice(player) => {
            state.set_waiting_for(replacement::replacement_choice_waiting_for(player, state));
            DestroyOutcome::NeedsChoice
        }
    }
}

/// CR 608.2c + CR 603.10a: where the simultaneous-departure group of a destroy
/// node begins. A further slot of a target list ("destroy target artifact,
/// target creature, ...") is part of the instruction its first slot began, so
/// its group reaches back to that instruction's start and the list's last slot
/// groups every slot; any other node groups only its own events.
fn destroy_group_start(state: &GameState, ability: &ResolvedAbility, events_len: usize) -> usize {
    match ability.instruction_join.unwrap_or_default() {
        InstructionJoin::ListSlot => crate::game::zones::open_instruction_start(state, events_len),
        InstructionJoin::Own => events_len,
    }
}

/// CR 701.8a: Destroy moves permanent from battlefield to owner's graveyard.
/// CR 702.12b: Indestructible permanents can't be destroyed.
/// Skips objects with the "indestructible" keyword.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let cant_regenerate = matches!(
        &ability.effect,
        Effect::Destroy {
            cant_regenerate: true,
            ..
        }
    );
    // CR 701.8a: two or more determined objects are one announced
    // simultaneous destruction; stage the whole guarded population so a
    // replacement pause cannot drop the unprocessed suffix or its completion.
    let mut unique_targets: Vec<ObjectId> = Vec::new();
    for target in destroyed_targets(state, ability) {
        if let TargetRef::Object(obj_id) = target {
            if !unique_targets.contains(&obj_id) {
                unique_targets.push(obj_id);
            }
        }
    }
    // CR 614.1 + CR 616.1: even a singleton needs an owner if it can pause.
    if unique_targets.len() >= 2
        || unique_targets.iter().any(|&object_id| {
            replacement::destruction_may_pause(
                state,
                object_id,
                Some(ability.source_id),
                cant_regenerate,
            )
        })
    {
        let logical_zone_change_group = crate::game::triggers::allocate_logical_zone_change_group(
            state,
            &ZoneChangeAnnouncement::all(&unique_targets, Zone::Graveyard),
        );
        let requests = unique_targets
            .iter()
            .map(|&object_id| {
                crate::game::zone_pipeline::ZoneMoveRequest::effect(
                    object_id,
                    Zone::Graveyard,
                    ability.source_id,
                )
            })
            .collect();
        let _ = zone_pipeline::deliver_staged_destroy_batch(
            state,
            requests,
            logical_zone_change_group,
            ability,
            Some(ability.source_id),
            cant_regenerate,
            events,
        );
        return Ok(());
    }

    let instruction_start = destroy_group_start(state, ability, events.len());
    for target in destroyed_targets(state, ability) {
        if let TargetRef::Object(obj_id) = target {
            match destroy_single_object_known_no_pause(
                state,
                obj_id,
                ability.source_id,
                cant_regenerate,
                events,
            ) {
                DestroyOutcome::Completed | DestroyOutcome::Skipped => {}
                DestroyOutcome::NeedsChoice => return Ok(()),
            }
        }
    }

    // CR 603.10a + CR 608.2c: every permanent this instruction destroyed —
    // each target, and any permanent a destruction replacement moved instead
    // (CR 702.89a umbra armor destroys the Aura) — left the battlefield in one
    // simultaneous event, so co-departing observers see each other. The last
    // slot of a list restamps the whole list, so every slot's departure is in
    // one group.
    crate::game::zones::stamp_simultaneous_from_slice(state, &mut events[instruction_start..]);
    crate::game::triggers::restamp_collected_occurrence_copies(state, &events[instruction_start..]);

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 701.8a: the objects a single-target `Destroy` node destroys. Shared by
/// `resolve` and `stack_reach`, so a pending node is read with the resolver's
/// own binding.
pub(super) fn destroyed_targets(state: &GameState, ability: &ResolvedAbility) -> Vec<TargetRef> {
    let target_filter = match &ability.effect {
        Effect::Destroy { target, .. } => Some(target),
        _ => None,
    };
    // CR 700.7 + CR 608.2c: "destroy this" names the source. Any object target here came
    // from an earlier instruction (Loyal Sentry). CR 702.26b: a phased-out source is
    // treated as though it doesn't exist, so it isn't destroyed.
    if matches!(target_filter, Some(TargetFilter::SelfRef)) {
        return ability
            .self_ref_binding(state)
            .filter(|id| crate::game::targeting::is_phased_in_battlefield_permanent(state, *id))
            .map(TargetRef::Object)
            .into_iter()
            .collect();
    }
    // CR 400.7 + CR 603.7c: a delayed destroy's pinned referent that became a
    // new object is dropped.
    //
    // CR 603.2 + CR 608.2k: an untargeted object anaphor on a triggered ability
    // ("whenever ... is dealt damage, destroy IT") names an object carried by the
    // trigger EVENT, not a target the controller chose, so `ability.targets` is
    // empty and reading it alone destroys nothing. Resolve those referents
    // through the shared `resolved_targets` authority, which handles every pure
    // event-context filter uniformly via `is_pure_event_context_filter`.
    //
    // Deliberately the SHARED predicate rather than a handler-local
    // `matches!(.., TriggeringSource | ..)` list: three such lists already exist
    // (`effect.rs` covers only `TriggeringSource`; `change_zone.rs` and
    // `attach.rs` cover `TriggeringSource | AttachedTo`) and they have diverged,
    // because an omitted member is not a compile error — it degrades silently
    // into "this effect does nothing". Routing through the single authority means
    // a future event-context variant is picked up here for free.
    //
    // Gated on `ability.targets.is_empty()` so a genuinely targeted destroy still
    // affects exactly the chosen targets (CR 608.2b).
    match target_filter {
        Some(filter)
            if ability.targets.is_empty()
                && crate::game::targeting::is_pure_event_context_filter(filter) =>
        {
            crate::game::targeting::resolved_targets(ability, filter, state)
        }
        _ => ability.live_object_targets(state),
    }
}

/// Does this destroy filter carry the "other" qualifier? A spell that creates
/// tokens and then destroys "all other creatures" must spare its own freshly-
/// created tokens. This behavior is the official Martial Coup / White Sun's
/// Twilight Gatherer ruling ("creatures that are not [tokens] created by this
/// copy"); the Comprehensive Rules have no numbered entry for the "other"
/// qualifier itself. The parsed marker for "other" is `FilterProp::Another` on a
/// `Typed` filter. Recurse through the boolean combinators so a compound filter
/// ("all other creatures and all other artifacts" → `And`/`Or`) still trips the
/// exclusion when any branch is "other".
pub(crate) fn filter_excludes_other(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => tf
            .properties
            .iter()
            .any(|p| matches!(p, FilterProp::Another)),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(filter_excludes_other)
        }
        TargetFilter::Not { filter } => filter_excludes_other(filter),
        _ => false,
    }
}

/// Whether this destroy effect says "can't be regenerated"; `None` for any other effect.
fn destroy_cant_regenerate(effect: &Effect) -> Option<bool> {
    match effect {
        Effect::Destroy {
            cant_regenerate, ..
        }
        | Effect::DestroyAll {
            cant_regenerate, ..
        } => Some(*cant_regenerate),
        _ => None,
    }
}

/// CR 608.2f + CR 616.1: "destroy that creature and this creature" is one action on two
/// objects. Every slot is bound here, before any object moves, so a replacement choice on
/// one slot can't split the list. Two slots that name one permanent (CR 115.3) destroy it
/// once, so the first slot can't use up the regeneration (CR 701.19a) that would save it
/// from the second.
#[inline(never)]
pub(super) fn prepare_joined_destroy_run(
    state: &GameState,
    head: &ResolvedAbility,
    events: &[GameEvent],
) -> Option<super::bounce::JoinedListRun> {
    let cant_regenerate = destroy_cant_regenerate(&head.effect)?;
    super::bounce::prepare_joined_list_run(state, head, |state, slot| {
        if destroy_cant_regenerate(&slot.effect) != Some(cant_regenerate)
            || !super::bounce::is_plain_list_slot(state, slot)
        {
            return None;
        }
        let slot = super::hydrate_event_context_targets(state, slot);
        let victims: Vec<ObjectId> = match &slot.effect {
            Effect::DestroyAll { .. } => destroyed_population(state, &slot, events),
            _ => destroyed_targets(state, &slot)
                .into_iter()
                .filter_map(|target| match target {
                    TargetRef::Object(id) => Some(id),
                    TargetRef::Player(_) => None,
                })
                .collect(),
        };
        Some(
            victims
                .into_iter()
                .filter(|id| crate::game::targeting::is_phased_in_battlefield_permanent(state, *id))
                .map(|id| {
                    zone_pipeline::ZoneMoveRequest::effect(id, Zone::Graveyard, slot.source_id)
                })
                .collect(),
        )
    })
}

/// CR 701.8a + CR 603.10a: destroy a joined list as one staged population. If it pauses,
/// the batch keeps every member until the answer.
#[inline(never)]
pub(super) fn resolve_joined_destroy_run(
    state: &mut GameState,
    head: &ResolvedAbility,
    requests: Vec<zone_pipeline::ZoneMoveRequest>,
    events: &mut Vec<GameEvent>,
) {
    let objects: Vec<ObjectId> = requests.iter().map(|request| request.object_id).collect();
    let group = crate::game::triggers::allocate_logical_zone_change_group(
        state,
        &ZoneChangeAnnouncement::all(&objects, Zone::Graveyard),
    );
    let cant_regenerate = destroy_cant_regenerate(&head.effect).unwrap_or(false);
    let _ = zone_pipeline::deliver_staged_destroy_batch(
        state,
        requests,
        group,
        head,
        Some(head.source_id),
        cant_regenerate,
        events,
    );
}

/// The permanents a `DestroyAll` destroys. `events` are this resolution's events so far.
fn destroyed_population(
    state: &GameState,
    ability: &ResolvedAbility,
    events: &[GameEvent],
) -> Vec<ObjectId> {
    let target_filter = match &ability.effect {
        Effect::DestroyAll { target, .. } => target.clone(),
        _ => crate::types::ability::TargetFilter::Any,
    };

    // Use a creature filter as default if the effect's target is None
    let effective_filter = if matches!(target_filter, crate::types::ability::TargetFilter::None) {
        crate::types::ability::TargetFilter::Typed(TypedFilter {
            type_filters: vec![crate::types::ability::TypeFilter::Creature],
            controller: None,
            properties: vec![],
        })
    } else {
        crate::game::effects::resolved_object_filter(state, ability, &target_filter)
    };

    // CR 701.7 (create) + CR 701.8 (destroy), per the Martial Coup / White Sun's
    // Twilight ruling: "destroy all OTHER creatures" on a token-creating spell does
    // NOT destroy the tokens that same spell just created — they are not "other"
    // creatures. `FilterProp::Another` is the parsed "other" marker.
    //
    // The ruling spares only tokens "created by this copy". Each `TokenCreated`
    // event carries the `source_id` of the effect that made the token, so the spared
    // set is exactly the tokens whose creator is THIS resolving ability's source —
    // the same `source_id` shared by the spell's own create and destroy steps. A
    // token an opponent's (or anyone's) replacement effect produces earlier in the
    // same resolution (e.g. Kalitas, Traitor of Ghet turning a creature's death into
    // a Zombie during an earlier "each player sacrifices" instruction) carries that
    // replacement source's id, not this spell's, so it remains an "other" creature
    // and is destroyed. Scanning `events` is resolution-scoped: `resolve_next`
    // resolves exactly one stack object per `apply` (priority resets afterward), so
    // no stale cross-resolution token leaks in.
    //
    // When the filter has no `Another` marker (plain "destroy all creatures") or this
    // spell created no tokens this resolution, the exclusion set is empty and behavior
    // is unchanged.
    let spare_self_created: HashSet<ObjectId> = if filter_excludes_other(&effective_filter) {
        events
            .iter()
            .filter_map(|e| match e {
                GameEvent::TokenCreated {
                    object_id,
                    source_id,
                    ..
                } if *source_id == ability.source_id => Some(*object_id),
                _ => None,
            })
            .collect()
    } else {
        HashSet::new()
    };

    // Collect matching object IDs that are on the battlefield and not indestructible.
    // CR 107.3a + CR 601.2b + CR 608.2h: bind created-token membership once per
    // sweep so `DistinctFrom { LastCreated }` stays O(N + X) rather than O(N * X).
    let ctx = crate::game::filter::FilterContext::from_ability(ability);
    let last_created = crate::game::filter::scan_last_created(state, &effective_filter, &ctx);
    let ctx = ctx.scoped_to_last_created(&last_created);
    state
        .battlefield
        .iter()
        .filter(|id| {
            let is_indestructible = state
                .objects
                .get(id)
                .map(|obj| obj.has_keyword(&crate::types::keywords::Keyword::Indestructible))
                .unwrap_or(false);
            !is_indestructible
                && !spare_self_created.contains(id)
                && crate::game::filter::matches_target_filter(state, **id, &effective_filter, &ctx)
        })
        .copied()
        .collect()
}

/// Destroy all permanents matching the filter.
/// CR 701.8: Routes each destruction through the replacement pipeline
/// so regeneration shields and other replacements can intercept.
pub fn resolve_all(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let cant_regenerate = destroy_cant_regenerate(&ability.effect).unwrap_or(false);
    let matching = destroyed_population(state, ability, events);

    // CR 701.8a: the whole guarded mass population is one announced
    // simultaneous destruction. A pause must not lose the unprocessed suffix.
    // CR 101.4 + CR 616.1: its replacement decisions are asked in APNAP order
    // by the staged batch's scheduler (`zone_pipeline::drive_staged_approval`).
    // CR 608.2c + CR 603.2c: an explicitly independent singleton also owns
    // its death occurrence. A following list slot shares this instruction;
    // missing join metadata cannot establish an independent boundary.
    let standalone_instruction = ability.instruction_join == Some(InstructionJoin::Own)
        && ability
            .sub_ability
            .as_deref()
            .is_none_or(|next| next.instruction_join == Some(InstructionJoin::Own));
    // CR 614.1 + CR 616.1: preserve singleton ownership when delivery can pause.
    if !matching.is_empty()
        && (matching.len() >= 2
            || ability.declares_return_result.is_some()
            || standalone_instruction
            || matching.iter().any(|&object_id| {
                replacement::destruction_may_pause(
                    state,
                    object_id,
                    Some(ability.source_id),
                    cant_regenerate,
                )
            }))
    {
        let logical_zone_change_group = crate::game::triggers::allocate_logical_zone_change_group(
            state,
            &ZoneChangeAnnouncement::all(&matching, Zone::Graveyard),
        );
        let requests = matching
            .iter()
            .map(|&object_id| {
                crate::game::zone_pipeline::ZoneMoveRequest::effect(
                    object_id,
                    Zone::Graveyard,
                    ability.source_id,
                )
            })
            .collect();
        let _ = zone_pipeline::deliver_staged_destroy_batch(
            state,
            requests,
            logical_zone_change_group,
            ability,
            Some(ability.source_id),
            cant_regenerate,
            events,
        );
        return Ok(());
    }
    // CR 400.7j + CR 608.2c: a result reader sees this instruction's exact
    // arrivals. A singleton uses the same settlement as a larger population;
    // with no eligible subjects, the instruction explicitly publishes empty.
    if let Some(declaration) = ability.declares_return_result {
        super::publish_empty_return_result_for_active(state, declaration)?;
    }

    let instruction_start = destroy_group_start(state, ability, events.len());
    for &obj_id in &matching {
        match destroy_single_object_known_no_pause(
            state,
            obj_id,
            ability.source_id,
            cant_regenerate,
            events,
        ) {
            DestroyOutcome::Completed | DestroyOutcome::Skipped => {}
            DestroyOutcome::NeedsChoice => return Ok(()),
        }
    }

    // CR 603.10a + CR 608.2c: all departures of this instruction are simultaneous.
    // group is read from this instruction's own events, so a permanent a
    // destruction replacement moved instead (CR 702.89a: umbra armor destroys
    // the Aura) is part of it. CR 701.19a/b: a regenerated member (and any
    // other Prevented destruction) stays on the battlefield and emits no
    // departure, so it is in no survivor's co-departed group.
    crate::game::zones::stamp_simultaneous_from_slice(state, &mut events[instruction_start..]);
    crate::game::triggers::restamp_collected_occurrence_copies(state, &events[instruction_start..]);

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::effects::resolve_ability_chain;
    use crate::game::object_reads::Reader;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityCondition, PtValue, QuantityExpr, SubAbilityLink, TargetFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::counter::CounterType;
    use crate::types::game_state::WaitingFor;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::keywords::Keyword;
    use crate::types::player::PlayerId;

    #[test]
    fn destroy_moves_to_graveyard() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.battlefield.contains(&obj_id));
        assert!(state.players[0].graveyard.contains(&obj_id));
    }

    /// Spawn a battlefield creature for the "destroy all other creatures" tests.
    fn battlefield_creature(state: &mut GameState, name: &str) -> ObjectId {
        let id = create_object(
            state,
            CardId(1),
            PlayerId(0),
            name.to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().card_types.core_types = vec![CoreType::Creature];
        id
    }

    /// A `DestroyAll` over creatures carrying the `FilterProp::Another` ("other")
    /// marker — the parsed shape of "destroy all other creatures".
    fn destroy_all_other_creatures() -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::DestroyAll {
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Creature],
                    controller: None,
                    properties: vec![FilterProp::Another],
                }),
                cant_regenerate: false,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    /// Martial Coup / White Sun's Twilight ruling: "destroy all OTHER creatures"
    /// spares the tokens this spell created earlier in the same resolution. Those
    /// tokens are identified by a `TokenCreated` event whose `source_id` matches the
    /// resolving ability's source (`ObjectId(100)`, per `destroy_all_other_creatures`);
    /// a creature with no such event is destroyed.
    #[test]
    fn destroy_all_other_creatures_spares_same_resolution_tokens() {
        let mut state = GameState::new_two_player(42);
        let token = battlefield_creature(&mut state, "Mite");
        let other = battlefield_creature(&mut state, "Grizzly Bears");

        // The event buffer carries the spell's earlier token creation, exactly as a
        // token-then-wrath chain produces it during a single resolution.
        let mut events = vec![GameEvent::TokenCreated {
            object_id: token,
            name: "Mite".to_string(),
            source_id: ObjectId(100),
        }];

        resolve_all(&mut state, &destroy_all_other_creatures(), &mut events).unwrap();

        assert!(
            state.battlefield.contains(&token),
            "a token created this resolution is not 'other' and must survive"
        );
        assert!(
            !state.battlefield.contains(&other),
            "a creature not created this resolution is destroyed"
        );
    }

    /// The "this copy" clause of the Martial Coup ruling: only the tokens THIS
    /// spell created are spared. A token a replacement effect makes earlier in the
    /// same resolution (e.g. Kalitas turning a death into a Zombie) carries a
    /// `TokenCreated` event too, but with that replacement's `source_id` — not this
    /// spell's — so it is still an "other" creature and is destroyed.
    ///
    /// The foreign token is deliberately given the SAME controller as the resolving
    /// spell (`PlayerId(0)`): identity here is the creating SOURCE, not the
    /// controller, so a caster-controlled replacement token is correctly destroyed —
    /// the case a controller-only check would miss.
    #[test]
    fn destroy_all_other_creatures_does_not_spare_foreign_replacement_token() {
        let mut state = GameState::new_two_player(42);
        let own = battlefield_creature(&mut state, "Mite");
        let foreign = battlefield_creature(&mut state, "Zombie");

        let mut events = vec![
            // `own` was created by the resolving spell (source ObjectId(100)).
            GameEvent::TokenCreated {
                object_id: own,
                name: "Mite".to_string(),
                source_id: ObjectId(100),
            },
            // `foreign` was created this resolution by a DIFFERENT source (a
            // replacement effect, ObjectId(200)) — same controller, different creator.
            GameEvent::TokenCreated {
                object_id: foreign,
                name: "Zombie".to_string(),
                source_id: ObjectId(200),
            },
        ];

        resolve_all(&mut state, &destroy_all_other_creatures(), &mut events).unwrap();

        assert!(
            state.battlefield.contains(&own),
            "the spell's own token is not 'other' and survives"
        );
        assert!(
            !state.battlefield.contains(&foreign),
            "a token created by a different source is not 'this copy' and must be destroyed, \
             even under the spell's own controller"
        );
    }

    /// The "other" marker is recognized through boolean filter combinators, so a
    /// compound "destroy all other creatures and all other artifacts" (`And`/`Or` of
    /// `Another`-bearing `Typed` filters) still triggers the self-token exclusion. A
    /// compound filter with no `Another` does not.
    #[test]
    fn filter_excludes_other_recurses_through_compound_filters() {
        let other = TargetFilter::Typed(TypedFilter {
            type_filters: vec![crate::types::ability::TypeFilter::Creature],
            controller: None,
            properties: vec![FilterProp::Another],
        });
        assert!(filter_excludes_other(&other));
        assert!(filter_excludes_other(&TargetFilter::Or {
            filters: vec![other.clone()],
        }));
        assert!(filter_excludes_other(&TargetFilter::And {
            filters: vec![other.clone()],
        }));
        assert!(filter_excludes_other(&TargetFilter::Not {
            filter: Box::new(other),
        }));

        let plain = TargetFilter::Typed(TypedFilter {
            type_filters: vec![crate::types::ability::TypeFilter::Creature],
            controller: None,
            properties: vec![],
        });
        assert!(!filter_excludes_other(&TargetFilter::And {
            filters: vec![plain],
        }));
    }

    /// Negative control: with no `TokenCreated` event in the buffer (the destroy
    /// did not create anything this resolution), "destroy all other creatures"
    /// destroys every matching creature — the exclusion set is empty.
    #[test]
    fn destroy_all_other_creatures_without_self_tokens_destroys_all() {
        let mut state = GameState::new_two_player(42);
        let a = battlefield_creature(&mut state, "Bear A");
        let b = battlefield_creature(&mut state, "Bear B");

        resolve_all(&mut state, &destroy_all_other_creatures(), &mut Vec::new()).unwrap();

        assert!(!state.battlefield.contains(&a));
        assert!(!state.battlefield.contains(&b));
    }

    /// Negative control: a plain "destroy all creatures" (no `FilterProp::Another`
    /// marker) destroys even a same-resolution token — the exclusion is gated on
    /// the "other" qualifier, so it must not fire here.
    #[test]
    fn destroy_all_creatures_without_other_marker_destroys_self_token() {
        let mut state = GameState::new_two_player(42);
        let token = battlefield_creature(&mut state, "Mite");

        let mut events = vec![GameEvent::TokenCreated {
            object_id: token,
            name: "Mite".to_string(),
            source_id: ObjectId(100),
        }];

        let ability = ResolvedAbility::new(
            Effect::DestroyAll {
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                cant_regenerate: false,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert!(
            !state.battlefield.contains(&token),
            "without the 'other' marker, a same-resolution token is destroyed too"
        );
    }

    /// CR 122.1c: a permanent with shield counters is not destroyed by a
    /// destruction effect; one shield counter is removed instead, per use.
    #[test]
    fn shield_counter_prevents_destruction_and_is_consumed_per_use() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Shielded Bear".to_string(),
            Zone::Battlefield,
        );
        // CR 122.1c: one or more shield counters share a single replacement.
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Shield, 2);

        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );

        // First destruction: prevented, one shield counter removed (2 -> 1).
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();
        assert!(
            state.battlefield.contains(&obj_id),
            "shield counter must prevent destruction"
        );
        assert_eq!(
            state.objects[&obj_id]
                .counters(Reader::Outside)
                .get(&CounterType::Shield),
            Some(&1)
        );

        // Second destruction: removes the last counter (1 -> 0); still alive.
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();
        assert!(state.battlefield.contains(&obj_id));
        assert_eq!(
            state.objects[&obj_id]
                .counters(Reader::Outside)
                .get(&CounterType::Shield),
            None
        );

        // Third destruction: no shield left -> destroyed.
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();
        assert!(
            !state.battlefield.contains(&obj_id),
            "with no shield counter, the permanent is destroyed"
        );
        assert!(state.players[0].graveyard.contains(&obj_id));
    }

    #[test]
    fn destroy_self_ref_moves_source_to_graveyard() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Experimental Frenzy".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::SelfRef,
                cant_regenerate: false,
            },
            Vec::new(),
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.battlefield.contains(&obj_id));
        assert!(state.players[0].graveyard.contains(&obj_id));
    }

    #[test]
    fn destroy_skips_indestructible() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "God".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Indestructible);

        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.battlefield.contains(&obj_id));
    }

    fn make_if_you_do_token_rider(source_id: ObjectId) -> ResolvedAbility {
        let mut rider = ResolvedAbility::new(
            Effect::Token {
                attack_requirement: None,
                enters_blocking: None,
                name: "Destroy Rider Token".to_string(),
                power: PtValue::Fixed(1),
                toughness: PtValue::Fixed(1),
                types: vec!["Creature".to_string()],
                colors: Vec::new(),
                keywords: Vec::new(),
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                owner: TargetFilter::Controller,
                attach_to: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                supertypes: Vec::new(),
                static_abilities: Vec::new(),
                enter_with_counters: Vec::new(),
                additional_members: Vec::new(),
            },
            Vec::new(),
            source_id,
            PlayerId(0),
        )
        .condition(AbilityCondition::effect_performed());
        rider.sub_link = SubAbilityLink::SequentialSibling;
        rider
    }

    fn destroy_with_if_you_do_rider(target: ObjectId) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(target)],
            ObjectId(100),
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(make_if_you_do_token_rider(ObjectId(100))));
        ability
    }

    /// CR 608.2c + CR 701.8a: a mandatory destroy instruction that actually
    /// moves the target satisfies its following "if you do" rider.
    #[test]
    fn mandatory_destroy_if_you_do_rider_fires_when_destroyed() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mortal Bear".to_string(),
            Zone::Battlefield,
        );
        let ability = destroy_with_if_you_do_rider(obj_id);
        let mut events = Vec::new();

        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert!(!state.battlefield.contains(&obj_id));
        assert!(state
            .objects
            .values()
            .any(|obj| obj.is_token && obj.name == "Destroy Rider Token"));
    }

    /// CR 608.2c + CR 702.12b: a skipped destroy instruction did not happen,
    /// so it must not satisfy a following "if you do" rider.
    #[test]
    fn mandatory_destroy_if_you_do_rider_skips_when_indestructible() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Indestructible Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Indestructible);
        let ability = destroy_with_if_you_do_rider(obj_id);
        let mut events = Vec::new();

        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert!(state.battlefield.contains(&obj_id));
        assert!(!state
            .objects
            .values()
            .any(|obj| obj.is_token && obj.name == "Destroy Rider Token"));
    }

    /// CR 701.8a: the destruction names the object whose instruction destroyed it.
    #[test]
    fn destroy_emits_creature_destroyed_event() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::CreatureDestroyed { object_id, source_id, .. }
                if *object_id == obj_id && *source_id == Some(ObjectId(100))
        )));
    }

    #[test]
    fn destroy_all_creatures() {
        let mut state = GameState::new_two_player(42);
        let bear1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bear1)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let bear2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opp Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bear2)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Non-creature should survive
        let _land = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );

        let ability = ResolvedAbility::new(
            Effect::DestroyAll {
                target: TargetFilter::None,
                cant_regenerate: false,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert!(!state.battlefield.contains(&bear1));
        assert!(!state.battlefield.contains(&bear2));
        // Land survives
        assert_eq!(state.battlefield.len(), 1);
    }

    /// CR 122.1c: a shield counter replaces destruction from a mass-destruction
    /// effect (board wipe), not just single-target destruction. The shielded
    /// creature survives (one counter removed); an unshielded creature dies.
    #[test]
    fn shield_counter_prevents_destroy_all_and_is_consumed() {
        let mut state = GameState::new_two_player(42);

        let shielded = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Shielded Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&shielded).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Shield, 1);
        }

        let plain = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Plain Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&plain)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::DestroyAll {
                target: TargetFilter::None,
                cant_regenerate: false,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        resolve_all(&mut state, &ability, &mut Vec::new()).unwrap();

        assert!(
            state.battlefield.contains(&shielded),
            "shield counter must save the creature from a board wipe"
        );
        assert_eq!(
            state.objects[&shielded]
                .counters(Reader::Outside)
                .get(&CounterType::Shield),
            None,
            "the shield counter is consumed"
        );
        assert!(
            !state.battlefield.contains(&plain),
            "unshielded creature is destroyed by the board wipe"
        );
    }

    #[test]
    fn destroy_all_shield_counter_and_umbra_prompt_for_order() {
        let mut state = GameState::new_two_player(42);

        let shielded = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Shielded Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&shielded).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Shield, 1);
        }

        let umbra = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Hyena Umbra".to_string(),
            Zone::Battlefield,
        );
        {
            let aura = state.objects.get_mut(&umbra).unwrap();
            aura.card_types.core_types.push(CoreType::Enchantment);
            aura.card_types.subtypes.push("Aura".to_string());
            aura.keywords.push(Keyword::TotemArmor);
            aura.attached_to = Some(shielded.into());
        }
        state
            .objects
            .get_mut(&shielded)
            .unwrap()
            .attachments
            .push(umbra);

        let ability = ResolvedAbility::new(
            Effect::DestroyAll {
                target: TargetFilter::None,
                cant_regenerate: false,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        let WaitingFor::ReplacementChoice {
            player,
            candidate_count,
            candidates,
            kind,
            ..
        } = &state.waiting_for
        else {
            panic!(
                "shield counter plus umbra armor under DestroyAll must prompt for CR 616 \
                 order, got {:?}",
                state.waiting_for
            );
        };
        assert_eq!(*player, PlayerId(0));
        assert_eq!(*candidate_count, 2);
        // CR 616.1e: two distinct competing replacements — an ordering decision,
        // not an optional accept/decline. The frontend keys its presentation off
        // this discriminator, so pin it here.
        assert_eq!(
            *kind,
            crate::types::game_state::ReplacementChoiceKind::Order
        );
        let descriptions: Vec<&str> = candidates.iter().map(|c| c.description.as_str()).collect();
        assert_eq!(
            descriptions.as_slice(),
            &[
                "Remove a shield counter",
                "Umbra armor: destroy Hyena Umbra instead",
            ]
        );
        assert_eq!(
            state.objects[&shielded]
                .counters(Reader::Outside)
                .get(&CounterType::Shield),
            Some(&1),
            "the shield counter must not be consumed before the replacement choice"
        );
        assert!(
            state.battlefield.contains(&umbra),
            "the Umbra must not be destroyed before the replacement choice"
        );
    }

    #[test]
    fn destroy_all_or_filter_destroys_every_matching_permanent() {
        fn permanent(
            state: &mut GameState,
            card_id: u64,
            owner: PlayerId,
            name: &str,
            core_type: CoreType,
        ) -> ObjectId {
            let id = create_object(
                state,
                CardId(card_id),
                owner,
                name.to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(core_type);
            id
        }

        let mut state = GameState::new_two_player(42);
        let p0_artifact = permanent(
            &mut state,
            1,
            PlayerId(0),
            "Player Artifact",
            CoreType::Artifact,
        );
        let p0_creature = permanent(
            &mut state,
            2,
            PlayerId(0),
            "Player Creature",
            CoreType::Creature,
        );
        let p0_land = permanent(&mut state, 3, PlayerId(0), "Player Land", CoreType::Land);
        let p1_artifact = permanent(
            &mut state,
            4,
            PlayerId(1),
            "Opponent Artifact",
            CoreType::Artifact,
        );
        let p1_creature = permanent(
            &mut state,
            5,
            PlayerId(1),
            "Opponent Creature",
            CoreType::Creature,
        );
        let p1_land = permanent(&mut state, 6, PlayerId(1), "Opponent Land", CoreType::Land);
        let enchantment = permanent(
            &mut state,
            7,
            PlayerId(1),
            "Opponent Enchantment",
            CoreType::Enchantment,
        );

        let ability = ResolvedAbility::new(
            Effect::DestroyAll {
                target: TargetFilter::Or {
                    filters: vec![
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Land)),
                    ],
                },
                cant_regenerate: true,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        for destroyed in [
            p0_artifact,
            p0_creature,
            p0_land,
            p1_artifact,
            p1_creature,
            p1_land,
        ] {
            assert_eq!(state.objects[&destroyed].zone, Zone::Graveyard);
        }
        assert_eq!(state.objects[&enchantment].zone, Zone::Battlefield);
    }

    #[test]
    fn destroy_prevented_by_regen_shield() {
        use crate::types::ability::ReplacementDefinition;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let bear_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        // Add regeneration shield
        let shield = ReplacementDefinition::new(ReplacementEvent::Destroy)
            .valid_card(TargetFilter::SelfRef)
            .description("Regenerate".to_string())
            .regeneration_shield();
        state
            .objects
            .get_mut(&bear_id)
            .unwrap()
            .replacement_definitions
            .push(shield);

        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(bear_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Creature survived
        assert!(
            state.battlefield.contains(&bear_id),
            "Creature with regen shield should survive Destroy"
        );
        // No CreatureDestroyed event
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::CreatureDestroyed { .. })));
        // Regenerated event emitted
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::Regenerated { .. })));
    }

    #[test]
    fn destroy_all_prevented_by_regen_shield() {
        use crate::types::ability::ReplacementDefinition;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);

        // Protected creature
        let protected_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Shielded".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&protected_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let shield = ReplacementDefinition::new(ReplacementEvent::Destroy)
            .valid_card(TargetFilter::SelfRef)
            .description("Regenerate".to_string())
            .regeneration_shield();
        state
            .objects
            .get_mut(&protected_id)
            .unwrap()
            .replacement_definitions
            .push(shield);

        // Unprotected creature
        let unprotected_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Unshielded".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&unprotected_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::DestroyAll {
                target: TargetFilter::None,
                cant_regenerate: false,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        // Protected creature survives
        assert!(
            state.battlefield.contains(&protected_id),
            "Creature with regen shield should survive DestroyAll"
        );
        // Unprotected creature destroyed
        assert!(
            !state.battlefield.contains(&unprotected_id),
            "Unshielded creature should be destroyed by DestroyAll"
        );
    }

    #[test]
    fn destroy_all_cant_regenerate_bypasses_shield() {
        use crate::types::ability::ReplacementDefinition;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let bear_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bear_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let shield = ReplacementDefinition::new(ReplacementEvent::Destroy)
            .valid_card(TargetFilter::SelfRef)
            .description("Regenerate".to_string())
            .regeneration_shield();
        state
            .objects
            .get_mut(&bear_id)
            .unwrap()
            .replacement_definitions
            .push(shield);

        let ability = ResolvedAbility::new(
            Effect::DestroyAll {
                target: TargetFilter::None,
                cant_regenerate: true,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert!(
            !state.battlefield.contains(&bear_id),
            "cant_regenerate should bypass regen shield in DestroyAll"
        );
    }

    // ---------------------------------------------------------------------
    // "Destroyed this way" tracked-set regression tests (Fumigate class).
    // CR 603.7 + CR 701.8a: DestroyAll must record the actually-destroyed
    // objects into a tracked set so downstream sub-abilities referencing
    // `QuantityRef::TrackedSetSize` resolve against the correct count.
    // ---------------------------------------------------------------------

    use crate::types::ability::{QuantityRef, TypeFilter, TypedFilter};

    /// Builds the Fumigate-shape chain: `DestroyAll(creatures)` followed by
    /// `GainLife(amount = TrackedSetSize, player = Controller)`.
    fn fumigate_chain(source_id: ObjectId, controller: PlayerId) -> ResolvedAbility {
        let gain_life = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::TrackedSetSize,
                },
                player: TargetFilter::Controller,
            },
            vec![],
            source_id,
            controller,
        );
        ResolvedAbility::new(
            Effect::DestroyAll {
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                cant_regenerate: false,
            },
            vec![],
            source_id,
            controller,
        )
        .sub_ability(gain_life)
    }

    fn spawn_creature(
        state: &mut GameState,
        card_id: CardId,
        owner: PlayerId,
        name: &str,
    ) -> ObjectId {
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        id
    }

    #[test]
    fn fumigate_gains_zero_life_when_no_creatures_on_battlefield() {
        let mut state = GameState::new_two_player(42);
        let starting_life = state.players[0].life;

        let ability = fumigate_chain(ObjectId(100), PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(state.players[0].life, starting_life);
        // A tracked set must still be recorded (even if empty) so stale prior
        // sets are not reused by TrackedSetSize.
        assert_eq!(state.tracked_object_sets.len(), 1);
        assert!(state
            .tracked_object_sets
            .values()
            .next()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn fumigate_gains_one_life_for_one_destroyed_creature() {
        let mut state = GameState::new_two_player(42);
        let _bear = spawn_creature(&mut state, CardId(1), PlayerId(0), "Bear");
        let starting_life = state.players[0].life;

        let ability = fumigate_chain(ObjectId(100), PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(state.players[0].life, starting_life + 1);
    }

    #[test]
    fn fumigate_gains_n_life_for_n_destroyed_creatures() {
        let mut state = GameState::new_two_player(42);
        for i in 0u64..5 {
            spawn_creature(
                &mut state,
                CardId(i + 1),
                PlayerId((i % 2) as u8),
                "Creature",
            );
        }
        let starting_life = state.players[0].life;

        let ability = fumigate_chain(ObjectId(100), PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(state.players[0].life, starting_life + 5);
    }

    #[test]
    fn fumigate_excludes_regenerated_creature_from_life_gained() {
        use crate::types::ability::ReplacementDefinition;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let shielded = spawn_creature(&mut state, CardId(1), PlayerId(0), "Shielded");
        // CR 701.8c: regeneration shield replaces the destruction.
        let shield = ReplacementDefinition::new(ReplacementEvent::Destroy)
            .valid_card(TargetFilter::SelfRef)
            .description("Regenerate".to_string())
            .regeneration_shield();
        state
            .objects
            .get_mut(&shielded)
            .unwrap()
            .replacement_definitions
            .push(shield);

        // Two unshielded creatures + one shielded = 2 should actually die.
        spawn_creature(&mut state, CardId(2), PlayerId(0), "UnshieldedA");
        spawn_creature(&mut state, CardId(3), PlayerId(1), "UnshieldedB");
        let starting_life = state.players[0].life;

        let ability = fumigate_chain(ObjectId(100), PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // Life gained must equal *actually destroyed* count (2), not filter-matched (3).
        assert_eq!(state.players[0].life, starting_life + 2);
        // Regenerated creature survives.
        assert!(state.battlefield.contains(&shielded));
    }

    #[test]
    fn fumigate_excludes_indestructible_creature_from_life_gained() {
        let mut state = GameState::new_two_player(42);
        let god = spawn_creature(&mut state, CardId(1), PlayerId(0), "God");
        state
            .objects
            .get_mut(&god)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Indestructible);
        spawn_creature(&mut state, CardId(2), PlayerId(1), "Bear");
        let starting_life = state.players[0].life;

        let ability = fumigate_chain(ObjectId(100), PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // Only the non-indestructible creature was destroyed.
        assert_eq!(state.players[0].life, starting_life + 1);
        assert!(state.battlefield.contains(&god));
    }

    #[test]
    fn destroy_single_target_records_tracked_set_for_downstream_gain_life() {
        // Single-target `Destroy` variant (not DestroyAll) — the class fix must
        // cover both resolve() and resolve_all() paths.
        let mut state = GameState::new_two_player(42);
        let bear = spawn_creature(&mut state, CardId(1), PlayerId(1), "Bear");
        let starting_life = state.players[0].life;

        let gain_life = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::TrackedSetSize,
                },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(200),
            PlayerId(0),
        );
        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(bear)],
            ObjectId(200),
            PlayerId(0),
        )
        .sub_ability(gain_life);

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(state.players[0].life, starting_life + 1);
    }
    /// Synthetic resolver contract: no printed DestroyAll declares this result.
    /// The Eagles Are Coming! is the printed BounceAll result producer;
    /// Decree of Pain is the printed destruction/count-reader analogue.
    #[test]
    fn return_result_singleton_skips_pause_probe() {
        use crate::types::ability::ReturnResultId;
        use crate::types::game_state::ReturnResultOccurrenceId;
        for (declared, populated) in [(true, true), (false, true), (true, false)] {
            let mut state = GameState::new_two_player(42);
            let victim = populated.then(|| battlefield_creature(&mut state, "Grizzly Bears"));
            let occurrence = ReturnResultOccurrenceId(1);
            let result_id = ReturnResultId(1);
            state
                .return_result_frames
                .insert(occurrence, Default::default());
            state.active_return_result_occurrence = Some(occurrence);
            let mut ability = ResolvedAbility::new(
                Effect::DestroyAll {
                    target: TargetFilter::Typed(TypedFilter::creature()),
                    cant_regenerate: false,
                },
                Vec::new(),
                ObjectId(100),
                PlayerId(0),
            );
            ability.instruction_join = None;
            ability.declares_return_result = declared.then_some(
                crate::types::ability::InstructionResultDeclaration::ZoneChanges(result_id),
            );
            let mut events = Vec::new();
            let (result, work) = replacement::measure_replacement_work(|| {
                resolve_all(&mut state, &ability, &mut events)
            });
            result.unwrap();
            let staged = u64::from(declared && populated);
            assert_eq!(work.destroy_stagings, staged);
            assert_eq!(work.staged_outer_consults, staged);
            assert_eq!(work.staged_inner_consults, staged);
            assert_eq!(work.pause_probes, u64::from(!declared && populated));
            assert_eq!(
                [
                    work.staged_zone_move_consults,
                    work.staged_held_reconsults,
                    work.armor_admission_entries,
                    work.reconciliation_entries,
                    work.reconciliation_member_visits,
                    work.destruction_index_builds,
                    work.destruction_index_lookups
                ],
                [0; 7]
            );
            if let Some(victim) = victim {
                assert!(state.players[0].graveyard.contains(&victim));
                assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == victim)).count(), 1);
            }
            if declared {
                let records = state.return_result_frames[&occurrence][&result_id]
                    .zone_changes()
                    .unwrap();
                assert_eq!(records.len(), usize::from(populated));
                if let Some(victim) = victim {
                    assert_eq!(records[0].object_id, victim);
                }
            } else {
                assert!(state.return_result_frames[&occurrence].is_empty());
            }
        }
    }

    /// CR 608.2f: a destroy list is joined only when every slot can be, and only when its
    /// slots name at least two objects, counting one that fills two slots twice.
    #[test]
    fn a_destroy_list_is_joined_whole_or_not_at_all() {
        fn slot(head: &mut ResolvedAbility) -> &mut ResolvedAbility {
            head.sub_ability.as_deref_mut().expect("the second slot")
        }
        let mut state = GameState::new_two_player(42);
        let first = battlefield_creature(&mut state, "Grizzly Bears");
        let second = battlefield_creature(&mut state, "Runeclaw Bear");
        let destroy = |target: ObjectId| {
            ResolvedAbility::new(
                Effect::Destroy {
                    target: TargetFilter::Any,
                    cant_regenerate: false,
                },
                vec![TargetRef::Object(target)],
                ObjectId(100),
                PlayerId(0),
            )
        };
        let list = |target: ObjectId| {
            let mut head = destroy(first);
            let mut next = destroy(target);
            next.instruction_join = Some(InstructionJoin::ListSlot);
            head.sub_ability = Some(Box::new(next));
            head
        };
        let joined = |head: &ResolvedAbility| {
            prepare_joined_destroy_run(&state, head, &[]).map(|run| {
                run.requests
                    .iter()
                    .map(|request| request.object_id)
                    .collect::<Vec<_>>()
            })
        };

        assert_eq!(joined(&list(second)), Some(vec![first, second]));
        let mut mode_root = list(second);
        mode_root.modal_instruction_ordinal = Some(0);
        assert_eq!(joined(&mode_root), Some(vec![first, second]));

        // CR 115.3: both slots name one permanent. It is destroyed once.
        assert_eq!(joined(&list(first)), Some(vec![first]));
        assert_eq!(joined(&list(ObjectId(999))), None, "one object is gone");
        let mut conditional = list(second);
        slot(&mut conditional).condition = Some(AbilityCondition::IsYourTurn);
        assert_eq!(joined(&conditional), None, "a condition on the second slot");
        let mut unequal = list(second);
        slot(&mut unequal).effect = Effect::Destroy {
            target: TargetFilter::Any,
            cant_regenerate: true,
        };
        assert_eq!(joined(&unequal), None, "only one slot can't be regenerated");
        let mut rest = list(second);
        rest.instruction_join = Some(InstructionJoin::ListSlot);
        assert_eq!(joined(&rest), None, "the rest of a list already begun");
        let mut own = list(second);
        slot(&mut own).instruction_join = Some(InstructionJoin::Own);
        assert_eq!(joined(&own), None, "two separate instructions");
    }
}
