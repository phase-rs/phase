use crate::game::game_object::{ObjectIdentityBindingExt, ObjectIncarnationRefExt};
use crate::game::keywords::ProtectionSourceRef;
use crate::game::static_abilities::{
    cant_be_targeted_grants, transient_cant_be_targeted_prohibits, CantBeTargetedGrant,
};
use crate::types::ability::AttackRelationReading;
use crate::types::ability::{
    AbilityKind, ChosenGroupId, ControllerRef, FilterProp, ResolvedAbility, StackAbilityKind,
    TargetChoiceTiming, TargetFilter, TargetRef, TriggerCondition, TypeFilter, TypedFilter,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    DepartedStackSpell, GameState, StackEntry, StackEntryKind, StackObjectClass,
    TriggerSourceContext,
};
use crate::types::identifiers::{
    ObjectId, ObjectIncarnationRef, TrackedSetId, TriggeringObjectRef,
};
use crate::types::keywords::{Keyword, ProtectionTarget};
use crate::types::object_map::ObjectMap;
use crate::types::player::PlayerId;
use crate::types::resolution::CapturedDeclarationPayload;
use crate::types::statics::{targeting_source_quality, ProhibitedTargeter};
use crate::types::zones::Zone;
use std::collections::HashSet;

/// CR 115.5 + CR 603.2 + CR 400.7: the stack object and its event provenance
/// while its targets are re-evaluated. This is deliberately borrowed and call-scoped:
/// retargeting must read the selected entry's event rather than temporarily
/// replacing `GameState::current_trigger_event` with ambient state.
#[derive(Debug, Clone, Copy)]
pub struct StackTriggerContext<'a> {
    entry_id: ObjectId,
    class: StackObjectClass,
    pub(crate) event: Option<&'a GameEvent>,
    pub(crate) events: &'a [GameEvent],
}

impl<'a> StackTriggerContext<'a> {
    /// CR 603.2: a non-empty per-entry batch is authoritative for both the
    /// singular representative event and the full batched event slice. A
    /// non-batched triggered entry falls back to its own stored event.
    pub(crate) fn for_entry(state: &'a GameState, entry: &'a StackEntry) -> Self {
        if let Some(events) = state
            .stack_trigger_event_batches
            .get(&entry.id)
            .filter(|events| !events.is_empty())
        {
            return Self {
                entry_id: entry.id,
                class: entry.kind.class(),
                event: events.first(),
                events,
            };
        }
        match &entry.kind {
            StackEntryKind::TriggeredAbility {
                trigger_event: Some(event),
                ..
            } => Self {
                entry_id: entry.id,
                class: entry.kind.class(),
                event: Some(event),
                events: std::slice::from_ref(event),
            },
            StackEntryKind::Spell { .. }
            | StackEntryKind::ActivatedAbility { .. }
            | StackEntryKind::TriggeredAbility { .. }
            | StackEntryKind::KeywordAction { .. }
            | StackEntryKind::CombatDamage { .. } => Self {
                entry_id: entry.id,
                class: entry.kind.class(),
                event: None,
                events: &[],
            },
        }
    }
}

/// CR 603.2 + CR 115.7d: the trigger event a trigger-relative read answers
/// from. A bound stack entry answers with its own event (none when it has
/// none), so changing its targets judges them against the event that put it
/// on the stack; with no bound entry, the resolving trigger's
/// `current_trigger_event`.
pub(crate) fn bound_or_current_trigger_event<'x>(
    state: &'x GameState,
    stack_trigger_context: Option<StackTriggerContext<'x>>,
) -> Option<&'x GameEvent> {
    match stack_trigger_context {
        Some(context) => context.event,
        None => state.current_trigger_event.as_ref(),
    }
}

/// CR 115.1d + CR 400.7: bind the event object while enumerating targets for a
/// triggered ability. Target filters use the existing
/// `FilterProp::OtherThanTriggerObject` marker for trigger-relative "another";
/// this context bridge makes its identity predicate answer the event object
/// during both initial target selection and resolution-time rechecks, while
/// preserving the ability source as the separate `source_id` authority.
fn ability_target_filter_context<'a>(
    state: &GameState,
    ability: &'a ResolvedAbility,
) -> super::filter::FilterContext<'a> {
    ability_target_filter_context_with_controller(state, ability, ability.controller)
}

fn ability_target_filter_context_with_controller<'a>(
    state: &GameState,
    ability: &'a ResolvedAbility,
    controller: PlayerId,
) -> super::filter::FilterContext<'a> {
    let context = super::filter::FilterContext::from_ability_with_controller(ability, controller);
    let Some(event) = state.current_trigger_event.as_ref() else {
        return context;
    };
    let Some(object_id) = extract_source_from_event(event) else {
        return context;
    };
    // CR 400.7: a departing zone-change subject is represented by the same
    // storage object in its destination zone, but its incarnation is advanced
    // by the move. The event proves identity by its object id for this
    // exclusion; only a battlefield entrant has a live incarnation that can be
    // compared directly during target enumeration.
    let incarnation = zone_change_parent_target_pin(event)
        .filter(|reference| reference.object_id == object_id)
        .or_else(|| event_context_incarnation(&TargetFilter::TriggeringSource, event, object_id))
        .map(|reference| reference.incarnation);
    context.with_triggering_object(TriggeringObjectRef {
        object_id,
        incarnation,
    })
}

fn ability_target_filter_context_with_trigger_context<'a>(
    _state: &GameState,
    ability: &'a ResolvedAbility,
    controller: PlayerId,
    trigger_context: Option<StackTriggerContext<'a>>,
) -> super::filter::FilterContext<'a> {
    let context = super::filter::FilterContext::from_ability_with_controller(ability, controller);
    let Some(trigger_context) = trigger_context else {
        return context;
    };
    let context = context.with_stack_trigger_context(trigger_context);
    let Some(event) = trigger_context.event else {
        return context;
    };
    let Some(object_id) = extract_source_from_event(event) else {
        return context;
    };
    let incarnation = zone_change_parent_target_pin(event)
        .filter(|reference| reference.object_id == object_id)
        .or_else(|| event_context_incarnation(&TargetFilter::TriggeringSource, event, object_id))
        .map(|reference| reference.incarnation);
    context.with_triggering_object(TriggeringObjectRef {
        object_id,
        incarnation,
    })
}

/// CR 400.7 + CR 608.2h: return the exact destination incarnation named by a
/// zone-change event. A battlefield entry records its arrival incarnation;
/// every other destination advances the event's source incarnation. This is
/// the same authority used when a zone-change trigger pins its parent target,
/// and is required by target-relative "another" checks as well.
pub(crate) fn zone_change_parent_target_pin(event: &GameEvent) -> Option<ObjectIncarnationRef> {
    let (object_id, from, to, record) = match event {
        GameEvent::ZoneChanged {
            object_id,
            from,
            to,
            record,
        } => (object_id, from, to, record),
        // CR 603.10a + CR 400.7e: a destroy or sacrifice trigger is a zone-change
        // trigger, so it finds the object the departed incarnation became.
        GameEvent::CreatureDestroyed {
            object_id,
            incarnation: Some(departed),
            ..
        }
        | GameEvent::PermanentSacrificed {
            object_id,
            incarnation: Some(departed),
            ..
        } => {
            return departed
                .checked_add(1)
                .map(|arrived| ObjectIncarnationRef::of(*object_id, arrived));
        }
        _ => return None,
    };
    if record.object_id != *object_id || record.from_zone != *from || record.to_zone != *to {
        return None;
    }

    let incarnation = if *to == Zone::Battlefield {
        record.entered_incarnation?
    } else {
        let source = record.trigger_source_context()?;
        if source.identity.reference.object_id != *object_id
            || from.is_some_and(|zone| source.identity.expected_zone != zone)
        {
            return None;
        }
        if from.is_some_and(|zone| zone != *to) {
            source.identity.reference.incarnation.checked_add(1)?
        } else {
            source.identity.reference.incarnation
        }
    };
    Some(ObjectIncarnationRef::of(*object_id, incarnation))
}

/// Find legal targets using a typed TargetFilter (CR 115.2 + CR 702.16b).
///
/// Evaluates battlefield objects against the filter using the typed filter system,
/// and includes players/stack spells where appropriate.
pub fn find_legal_targets(
    state: &GameState,
    filter: &TargetFilter,
    source_controller: PlayerId,
    source_id: ObjectId,
) -> Vec<TargetRef> {
    let target_ctx =
        super::filter::FilterContext::from_source_with_controller(source_id, source_controller);
    find_legal_targets_with_context(state, filter, source_controller, source_id, &target_ctx)
}

pub fn has_legal_target(
    state: &GameState,
    filter: &TargetFilter,
    source_controller: PlayerId,
    source_id: ObjectId,
) -> bool {
    let target_ctx =
        super::filter::FilterContext::from_source_with_controller(source_id, source_controller);
    has_legal_target_with_context(state, filter, source_controller, source_id, &target_ctx)
}

pub fn find_legal_targets_for_ability(
    state: &GameState,
    filter: &TargetFilter,
    ability: &ResolvedAbility,
) -> Vec<TargetRef> {
    let target_ctx = ability_target_filter_context(state, ability);
    let filter = super::ability_utils::per_object_target_filter(ability, filter);
    find_legal_targets_with_context(
        state,
        &filter,
        ability.controller,
        ability.source_id,
        &target_ctx,
    )
}

pub(crate) fn has_legal_target_for_ability(
    state: &GameState,
    filter: &TargetFilter,
    ability: &ResolvedAbility,
) -> bool {
    let target_ctx = ability_target_filter_context(state, ability);
    let filter = super::ability_utils::per_object_target_filter(ability, filter);
    has_legal_target_with_context(
        state,
        &filter,
        ability.controller,
        ability.source_id,
        &target_ctx,
    )
}

pub(crate) fn find_legal_targets_for_ability_with_controller(
    state: &GameState,
    filter: &TargetFilter,
    ability: &ResolvedAbility,
    source_controller: PlayerId,
) -> Vec<TargetRef> {
    let target_ctx =
        ability_target_filter_context_with_controller(state, ability, source_controller);
    let filter = super::ability_utils::per_object_target_filter(ability, filter);
    find_legal_targets_with_context(
        state,
        &filter,
        source_controller,
        ability.source_id,
        &target_ctx,
    )
}

/// CR 115.7 + CR 603.2: enumerate a stack entry's legal targets against its
/// own trigger event. Unlike the ambient-compatible wrapper, `None` here means
/// that no entry-owned event exists and therefore no ambient event is consulted.
pub(crate) fn find_legal_targets_for_ability_with_controller_and_trigger_context(
    state: &GameState,
    filter: &TargetFilter,
    ability: &ResolvedAbility,
    source_controller: PlayerId,
    trigger_context: Option<StackTriggerContext<'_>>,
) -> Vec<TargetRef> {
    let target_ctx = ability_target_filter_context_with_trigger_context(
        state,
        ability,
        source_controller,
        trigger_context,
    );
    let filter = super::ability_utils::per_object_target_filter(ability, filter);
    find_legal_targets_with_context(
        state,
        &filter,
        source_controller,
        ability.source_id,
        &target_ctx,
    )
}

/// CR 601.2c + CR 115.7: legal targets for a slot whose filter reads another
/// declared target slot (`FilterProp::AttachedTo { to: DeclaredTarget }`),
/// evaluated against `view` — the selected-slot prefix during announcement, or
/// the edited selection during retargeting. Mirrors
/// [`find_legal_targets_for_ability_with_controller`] with the view bound.
pub(crate) fn find_legal_targets_for_ability_with_view(
    state: &GameState,
    filter: &TargetFilter,
    ability: &ResolvedAbility,
    source_controller: PlayerId,
    view: &[Option<DeclaredSlotBinding>],
) -> Vec<TargetRef> {
    let target_ctx =
        ability_target_filter_context_with_controller(state, ability, source_controller)
            .with_declared_slot_view(view);
    let filter = super::ability_utils::per_object_target_filter(ability, filter);
    find_legal_targets_with_context(
        state,
        &filter,
        source_controller,
        ability.source_id,
        &target_ctx,
    )
}

/// CR 115.7 + CR 603.2: the declared-slot view variant of the explicit stack
/// trigger-context target enumerator.
pub(crate) fn find_legal_targets_for_ability_with_view_and_trigger_context(
    state: &GameState,
    filter: &TargetFilter,
    ability: &ResolvedAbility,
    source_controller: PlayerId,
    view: &[Option<DeclaredSlotBinding>],
    trigger_context: Option<StackTriggerContext<'_>>,
) -> Vec<TargetRef> {
    let target_ctx = ability_target_filter_context_with_trigger_context(
        state,
        ability,
        source_controller,
        trigger_context,
    )
    .with_declared_slot_view(view);
    let filter = super::ability_utils::per_object_target_filter(ability, filter);
    find_legal_targets_with_context(
        state,
        &filter,
        source_controller,
        ability.source_id,
        &target_ctx,
    )
}

/// Enumerate object targets for per-opponent fanout where filter membership is
/// bound to the opponent named by the effect (for example, "that player
/// controls"), while CR 115.1 + CR 702.11b targeting restrictions are still
/// checked against the actual spell or ability controller and source.
///
/// This intentionally does not solve player-filter controller binding:
/// player-filter enumeration still uses `source_controller`. It is only for
/// object/permanent fanout helpers.
pub(crate) fn find_legal_object_targets_for_ability_with_filter_controller(
    state: &GameState,
    filter: &TargetFilter,
    ability: &ResolvedAbility,
    filter_controller: PlayerId,
) -> Vec<TargetRef> {
    let target_ctx =
        super::filter::FilterContext::from_ability_with_controller(ability, filter_controller);
    find_legal_targets_with_context(
        state,
        filter,
        ability.controller,
        ability.source_id,
        &target_ctx,
    )
    .into_iter()
    .filter(|target| matches!(target, TargetRef::Object(_)))
    .collect()
}

/// CR 115.1: may this seat be chosen as a TARGET of this source?
///
/// Existence ([`crate::game::players::player_exists_for_choice`], which owns
/// CR 800.4 + CR 102.1 plus the CR 702.26b phasing MIRROR) PLUS the targeting-only
/// exclusions — CR 702.11c hexproof (opponent-scoped), CR 702.18a shroud
/// (source-agnostic), CR 702.16b protection. Every player-target legal-set producer calls
/// THIS, so the enumerating sides cannot drift.
///
/// NOT the predicate for a non-targeted choice. CR 115.10a draws that boundary — "unless
/// that object or player is identified by the word 'target' ... it's not a target" — so a
/// merely *chosen* seat is judged by [`crate::game::players::player_exists_for_choice`]
/// alone, and its consumers must NOT call this function. Doing so would refuse legal
/// choices.
///
/// Parameter order deliberately matches `static_abilities::player_cannot_be_targeted_by`
/// so a silent transposition of `source_id` and `source_controller` is unrepresentable.
pub fn player_is_legal_target(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    source_controller: PlayerId,
) -> bool {
    player_is_legal_target_with_source_name(state, player, source_id, source_controller, None)
}

fn player_is_legal_target_from(
    state: &GameState,
    player: PlayerId,
    controller: PlayerId,
    source: TargetingProtectionSource<'_>,
) -> bool {
    crate::game::players::player_exists_for_choice(state, player)
        && !super::static_abilities::player_cannot_be_targeted_from(
            state,
            player,
            controller,
            source.characteristics,
            source.name,
            source.stack_ability_controller,
        )
}

/// CR 702.16b + CR 608.2h: Player target legality with an optional source name
/// projection (from captured LKI for departed sources, or live object).
pub fn player_is_legal_target_with_source_name(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    source_controller: PlayerId,
    source_name: Option<&str>,
) -> bool {
    crate::game::players::player_exists_for_choice(state, player)
        && !super::static_abilities::player_cannot_be_targeted_by_with_source_name(
            state,
            player,
            source_id,
            source_controller,
            source_name,
        )
}

/// CR 102.1 + CR 115.1: True when `filter`'s legal set is a set of PLAYERS
/// narrowed by a [`PlayerFilter`] predicate, rather than an object population.
///
/// A bare `TargetFilter::Player` is deliberately NOT included: it is already
/// enumerated by the `add_players` branch, and routing it here would change
/// nothing while widening this predicate's contract. Only the predicate-bearing
/// shapes need the new door.
///
/// The `And` arm is what makes a multi-conjunct printed restriction expressible
/// without a new enum variant — "target player who controls more creatures than
/// they do AND is their opponent" is one `PlayerMatching` leg per conjunct. It
/// requires EVERY leg to be player-scoped (`TargetFilter::is_player_scope`, the
/// existing single authority for that question) so a mixed object/player `And`
/// keeps its object enumeration, and at least one leg to carry a predicate so a
/// conjunction of bare player nouns is not diverted here. Legs are flat by
/// construction; a nested `And`/`Or` leg fails `is_player_scope` and therefore
/// fails CLOSED (no legal targets, CR 603.3d) rather than being enumerated with
/// half its restriction dropped.
fn denotes_player_predicate_target(filter: &TargetFilter) -> bool {
    match filter {
        // CR 115.1: when an instruction declares this filter as a slot,
        // its opponent is a player target governed by the shared seat matcher.
        TargetFilter::Opponent | TargetFilter::PlayerMatching { .. } => true,
        TargetFilter::And { filters } => {
            filters.iter().all(TargetFilter::is_player_scope)
                && filters
                    .iter()
                    .any(|leg| matches!(leg, TargetFilter::PlayerMatching { .. }))
        }
        _ => false,
    }
}

fn find_legal_targets_with_context(
    state: &GameState,
    filter: &TargetFilter,
    source_controller: PlayerId,
    source_id: ObjectId,
    target_ctx: &super::filter::FilterContext,
) -> Vec<TargetRef> {
    let mut targets = Vec::new();

    // SpecificObject is runtime-bound (not used for target selection)
    if matches!(filter, TargetFilter::SpecificObject { .. }) {
        return targets;
    }

    // ParentTarget inherits targets from the parent ability at resolution time.
    // No new targeting needed — the sub_ability chain copies parent targets automatically.
    if matches!(filter, TargetFilter::ParentTarget) {
        return targets;
    }

    if let TargetFilter::Or { filters } = filter {
        let mut seen = HashSet::new();
        for branch in filters {
            // CR 115.1c: SelfRef is a context reference, never a declared
            // target. An Or that includes it for the resolution move set must
            // not expose the source as a legal target candidate.
            if matches!(branch, TargetFilter::SelfRef) {
                continue;
            }
            for target in find_legal_targets_with_context(
                state,
                branch,
                source_controller,
                source_id,
                target_ctx,
            ) {
                if seen.insert(target.clone()) {
                    targets.push(target);
                }
            }
        }
        return targets;
    }

    // StackAbility: only match non-mana activated/triggered abilities on the stack.
    if filter_targets_stack_abilities(filter) {
        add_stack_abilities(
            state,
            filter,
            source_controller,
            source_id,
            target_ctx,
            &mut targets,
        );
        return targets;
    }

    if matches!(filter, TargetFilter::AttachedTo) {
        if let Some(target) = resolve_event_context_target(state, filter, source_id) {
            targets.push(target);
        }
        return targets;
    }

    let protection_source =
        TargetingProtectionSource::from_context(state, source_controller, source_id, target_ctx);

    // CR 102.1 + CR 115.1 + CR 601.2c: a player-PREDICATE target filter denotes a
    // PLAYER population, so its legal set is enumerated over seats — never over
    // objects. Without this door a `TargetFilter::PlayerMatching` used as an
    // ability's target (rather than as a trigger-event matcher) falls through to
    // the object loops below, enumerates ZERO candidates, and CR 603.3d silently
    // removes the ability from the stack for every board state — the mirror of
    // the "no arm ⇒ every seat is legal" failure `player_matches_target_filter_in_state`
    // documents on the legality side.
    //
    // Membership is delegated to that same single authority
    // (`filter::player_matches_target_filter_in_state`), which already answers
    // `PlayerMatching` and recurses through `And`/`Or`, so the enumerating side
    // and the CR 608.2b re-check side cannot drift. Seat eligibility stays with
    // `player_is_legal_target` (CR 800.4 existence + CR 702.11c/702.18a/702.16b
    // targeting exclusions), exactly as the `Typed` player branch below.
    if denotes_player_predicate_target(filter) {
        for player in &state.players {
            if !player_is_legal_target_from(state, player.id, source_controller, protection_source)
            {
                continue;
            }
            // CR 115.7d + CR 603.2: a trigger-relative predicate reads the
            // bound stack entry's own event while its targets are changed.
            if super::filter::player_matches_target_filter_in_trigger_context(
                state,
                filter,
                player.id,
                Some(source_controller),
                Some(source_id),
                target_ctx.stack_trigger_context,
            ) {
                targets.push(TargetRef::Player(player.id));
            }
        }
        return targets;
    }

    // The "any other target" shape: `Typed { type_filters: [], controller: None,
    // properties: [Another] }`. Per CR 115.4 ("any target"/"another target" may
    // be a creature, player, planeswalker, or battle), this is an any-target
    // filter with the source object excluded — NOT the player-only shape the
    // empty-`type_filters` branch below handles. Enumerate it like
    // `TargetFilter::Any` (players + battlefield objects, matching the engine's
    // existing `Any` breadth) but exclude the source; the object loop's
    // `matches_target_filter` honors `FilterProp::Another` (CR 109.1) to drop the
    // source. This is what lets Screaming Nemesis redirect "to any other target"
    // hit a creature, not just a player.
    let is_any_other_target = matches!(
        filter,
        TargetFilter::Typed(tf)
            if tf.type_filters.is_empty()
                && tf.controller.is_none()
                && matches!(
                    tf.properties.as_slice(),
                    [FilterProp::Another | FilterProp::OtherThanEarlierTargets]
                )
    );

    // Check if filter could match players
    if matches!(filter, TargetFilter::Any | TargetFilter::Player) || is_any_other_target {
        add_players(state, &mut targets, source_controller, protection_source);
    }

    if let TargetFilter::SpecificPlayer { id } = filter {
        if player_is_legal_target_from(state, *id, source_controller, protection_source) {
            targets.push(TargetRef::Player(*id));
        }
        return targets;
    }

    // Typed filter with no type_filters AND no properties targets players, not
    // permanents. e.g. "target opponent" → Typed { type_filters: [], controller:
    // Opponent }. A non-empty `properties` list (e.g. `FilterProp::Token` for
    // "target token you control") describes an object characteristic that has
    // no meaning for a player, so it must fall through to the object
    // enumeration below instead of collapsing to players-only here (issue #2004
    // — "target token you control" was wrongly resolving to the controller
    // player instead of enumerating tokens). The "any other target" shape
    // (handled above as `is_any_other_target`) is the sole property-bearing
    // exception: it adds players above and falls through to the object
    // enumeration below instead of collapsing to players-only here.
    //
    // The players-only shape test itself lives on `TargetFilter` as
    // `denotes_player_target`, so the Aura-token host resolver reads the same
    // authority rather than re-deriving it (CR 115.1a).
    if let TargetFilter::Typed(ref tf) = filter {
        if filter.denotes_player_target() && !is_any_other_target {
            let controller = &tf.controller;
            for player in &state.players {
                // CR 115.1: one authority for player-target legality — existence
                // (CR 800.4 + CR 102.1, phasing per the CR 702.26b MIRROR) plus the
                // targeting-only exclusions (CR 702.11c / CR 702.18a / CR 702.16b).
                if !player_is_legal_target_from(
                    state,
                    player.id,
                    source_controller,
                    protection_source,
                ) {
                    continue;
                }
                let include = match controller {
                    Some(ControllerRef::Opponent) => {
                        super::players::is_opponent(state, source_controller, player.id)
                    }
                    Some(ControllerRef::You) => player.id == source_controller,
                    // CR 109.4: TargetPlayer is nonsensical when enumerating target
                    // candidates (the "target player" is what's being chosen here).
                    // Fail closed.
                    Some(ControllerRef::ScopedPlayer) => false,
                    // CR 109.4: TargetOpponent, like TargetPlayer, is what's being
                    // chosen here — fail closed as a candidate-enumeration scope.
                    Some(
                        ControllerRef::TargetPlayer
                        | ControllerRef::TargetOpponent
                        | ControllerRef::DeclaredPlayer { .. },
                    ) => false,
                    Some(ControllerRef::ParentTargetController) => false,
                    // Engine constraint: resolving this reference needs a trigger event
                    // window, which target-candidate matching does not have.
                    // Fail closed, mirroring the parent-target refs above.
                    Some(ControllerRef::EventTargetController) => false,
                    Some(ControllerRef::ParentTargetOwner) => false,
                    Some(ControllerRef::DefendingPlayer { .. }) => false,
                    // CR 613.1: a persisted chosen player isn't a target
                    // candidate here. Fail closed.
                    Some(ControllerRef::SourceChosenPlayer) => false,
                    // CR 109.4: A chosen player is fixed during resolution, not
                    // enumerated as a target candidate. Fail closed.
                    Some(ControllerRef::ChosenPlayer { .. }) => false,
                    // CR 603.2 + CR 109.4: The triggering player is fixed by
                    // the event, not enumerated as a target candidate. Fail closed.
                    Some(ControllerRef::TriggeringPlayer) => false,
                    // CR 303.4b: Enchanted-player scope is not enumerated as a target candidate. Fail closed.
                    Some(ControllerRef::EnchantedPlayer) => false,
                    // CR 102.1: the active player is a single, well-defined
                    // player and is a valid candidate for an active-player-scoped
                    // target filter (read live).
                    Some(ControllerRef::ActivePlayer) => player.id == state.active_player,
                    // CR 109.4 + CR 611.2: a snapshotted id, compared directly.
                    Some(ControllerRef::SpecificPlayer { id }) => player.id == *id,
                    None => true,
                };
                if include {
                    targets.push(TargetRef::Player(player.id));
                }
            }
            return targets;
        }
    }

    // Target-invariant player-scoped hexproof bypass (CR 702.11b, Detection Tower):
    // hoisted ONCE per enumeration and threaded into every `can_target` call below, so the
    // O(battlefield) player-scoped scan runs once rather than once per candidate target.
    let source = BattlefieldTargetingSource::new(state, source_controller, protection_source);

    let explicit_zones = extract_explicit_zones(filter);

    if !explicit_zones.is_empty() {
        // Explicit zone search: ONLY search the specified zones
        for zone in &explicit_zones {
            match zone {
                Zone::Battlefield => {
                    for &obj_id in &state.battlefield {
                        if battlefield_target_is_legal(state, obj_id, filter, target_ctx, &source) {
                            targets.push(TargetRef::Object(obj_id));
                        }
                    }
                }
                // CR 108.2 + CR 109.1: an exile-zone target is a card in
                // exile; the CR 723.3c retained prepare copy is not one.
                // CR 607.2a: a pile filter's direct `ExiledBySource` membership
                // reads the link store once for the exile scan, not once per exile
                // card.
                Zone::Exile => {
                    super::filter::with_scan_linked_pile(state, filter, target_ctx, |scan_ctx| {
                        add_zone_targets(
                            state,
                            Zone::Exile,
                            zone_card_ids(state, Zone::Exile),
                            filter,
                            &source,
                            scan_ctx,
                            &mut targets,
                        )
                    })
                }
                Zone::Graveyard => {
                    for player in &state.players {
                        add_zone_targets(
                            state,
                            Zone::Graveyard,
                            player.graveyard.iter().copied(),
                            filter,
                            &source,
                            target_ctx,
                            &mut targets,
                        );
                    }
                }
                Zone::Hand => {
                    for player in &state.players {
                        add_zone_targets(
                            state,
                            Zone::Hand,
                            player.hand.iter().copied(),
                            filter,
                            &source,
                            target_ctx,
                            &mut targets,
                        );
                    }
                }
                Zone::Library => {
                    for player in &state.players {
                        add_zone_targets(
                            state,
                            Zone::Library,
                            player.library.iter().copied(),
                            filter,
                            &source,
                            target_ctx,
                            &mut targets,
                        );
                    }
                }
                Zone::Stack => {
                    for entry in stack_spell_target_candidates(state, source_id, target_ctx) {
                        let obj_id = entry.id;
                        if stack_entry_matches_filter_with_context(
                            state,
                            entry,
                            filter,
                            source_controller,
                            source_id,
                            target_ctx,
                        ) {
                            let obj = match state.objects.get(&obj_id) {
                                Some(o) => o,
                                None => continue,
                            };
                            if can_target_off_battlefield(obj, &source, state) {
                                targets.push(TargetRef::Object(obj_id));
                            }
                        }
                    }
                }
                Zone::Command => {}
            }
        }
    } else {
        // No explicit zone: default behavior (battlefield + stack for Card type)
        if filter_targets_stack_spells(filter) {
            add_stack_spells(state, filter, source_id, &source, target_ctx, &mut targets);
        }

        for &obj_id in &state.battlefield {
            if battlefield_target_is_legal(state, obj_id, filter, target_ctx, &source) {
                targets.push(TargetRef::Object(obj_id));
            }
        }
    }

    targets
}

fn has_legal_target_with_context(
    state: &GameState,
    filter: &TargetFilter,
    source_controller: PlayerId,
    source_id: ObjectId,
    target_ctx: &super::filter::FilterContext,
) -> bool {
    if matches!(
        filter,
        TargetFilter::SpecificObject { .. } | TargetFilter::ParentTarget
    ) {
        return false;
    }

    if let TargetFilter::Or { filters } = filter {
        return filters.iter().any(|branch| {
            !matches!(branch, TargetFilter::SelfRef)
                && has_legal_target_with_context(
                    state,
                    branch,
                    source_controller,
                    source_id,
                    target_ctx,
                )
        });
    }

    // Target-invariant player-scoped hexproof bypass (CR 702.11b) hoisted ONCE per
    // enumeration and threaded into every `can_target` below (mirrors
    // `find_legal_targets_with_context`).
    let protection_source =
        TargetingProtectionSource::from_context(state, source_controller, source_id, target_ctx);
    let source = BattlefieldTargetingSource::new(state, source_controller, protection_source);

    let explicit_zones = extract_explicit_zones(filter);
    if !explicit_zones.is_empty() {
        if explicit_zones.contains(&Zone::Battlefield) {
            for &obj_id in &state.battlefield {
                if battlefield_target_is_legal(state, obj_id, filter, target_ctx, &source) {
                    return true;
                }
            }
        }
        return !find_legal_targets_with_context(
            state,
            filter,
            source_controller,
            source_id,
            target_ctx,
        )
        .is_empty();
    }

    for &obj_id in &state.battlefield {
        if battlefield_target_is_legal(state, obj_id, filter, target_ctx, &source) {
            return true;
        }
    }

    !find_legal_targets_with_context(state, filter, source_controller, source_id, target_ctx)
        .is_empty()
}

/// Recheck targets on resolution using typed filter, returns only still-legal targets.
pub fn validate_targets(
    state: &GameState,
    targets: &[TargetRef],
    filter: &TargetFilter,
    source_controller: PlayerId,
    source_id: ObjectId,
) -> Vec<TargetRef> {
    let legal = find_legal_targets(state, filter, source_controller, source_id);
    validate_targets_against_legal(targets, legal)
}

pub(crate) fn validate_targets_for_ability(
    state: &GameState,
    targets: &[TargetRef],
    filter: &TargetFilter,
    ability: &ResolvedAbility,
) -> Vec<TargetRef> {
    let legal = find_legal_targets_for_ability(state, filter, ability);
    validate_targets_against_legal(targets, legal)
}

fn validate_targets_against_legal(targets: &[TargetRef], legal: Vec<TargetRef>) -> Vec<TargetRef> {
    if legal.len() <= 8 {
        targets
            .iter()
            .filter(|t| legal.contains(t))
            .cloned()
            .collect()
    } else {
        let legal_set: HashSet<TargetRef> = legal.into_iter().collect();
        targets
            .iter()
            .filter(|t| legal_set.contains(*t))
            .cloned()
            .collect()
    }
}

/// Returns true if ALL original targets are now illegal (spell fizzles per CR 608.2b).
pub fn check_fizzle(original_targets: &[TargetRef], legal_targets: &[TargetRef]) -> bool {
    if original_targets.is_empty() {
        return false; // Spells with no targets never fizzle
    }
    legal_targets.is_empty()
}

/// CR 608.2h + CR 400.7: Give the departed spell its own id in the view.
/// The card at its old id may now be a legal target or a different spell.
fn departed_spell_view(state: &GameState, record: &DepartedStackSpell) -> Box<GameState> {
    let mut view = Box::new(state.clone());
    install_departed_spell(&mut view, record.clone());
    view
}

fn install_departed_spell(view: &mut GameState, record: DepartedStackSpell) {
    let id = ObjectId(view.next_object_id);
    view.next_object_id += 1;
    let mut object = *record.object;
    object.id = id;
    let mut entry = record.entry;
    if entry.source_id == entry.id {
        entry.source_id = id;
    }
    entry.id = id;
    if let Some(ability) = entry.ability_mut() {
        super::effects::copy_spell::set_resolved_source_recursive(ability, id);
    }
    // Let the whole scan find this entry on the stack. Otherwise each
    // candidate finds the departed record and clones the state again.
    if let Some(GameEvent::SpellCast {
        object_id,
        cast_incarnation,
        ..
    }) = &mut view.current_trigger_event
    {
        *object_id = id;
        *cast_incarnation = Some(object.incarnation);
    }
    view.objects.insert(id, object);
    view.stack.push_back(entry);
}

/// CR 608.2h + CR 707.10d: One view of a departed original for a whole population scan.
pub(crate) fn original_spell_view(
    state: &GameState,
    filter: &TargetFilter,
) -> Option<Box<GameState>> {
    let TriggeringSpell::Departed(record) = triggering_spell(state)? else {
        return None;
    };
    crate::types::ability::filter_contains_filter_prop(filter, &|prop| {
        matches!(prop, FilterProp::CouldBeTargetedByTriggeringSpell)
    })
    .then(|| departed_spell_view(state, record))
}

/// CR 608.2h + CR 707.10d: Read the original spell's entry, a departed one
/// from a private view. `None` when no spell-cast trigger's spell remains.
pub(crate) fn with_triggering_spell_entry<T>(
    state: &GameState,
    read: impl FnOnce(&GameState, &StackEntry) -> T,
) -> Option<T> {
    match triggering_spell(state)? {
        TriggeringSpell::OnStack(entry) => Some(read(state, entry)),
        TriggeringSpell::Departed(record) => {
            let view = departed_spell_view(state, record);
            Some(read(&view, view.stack.back()?))
        }
        TriggeringSpell::Gone => None,
    }
}

/// Puts back everything `install_departed_spell` changes when it goes out of
/// scope, on every exit. The saved collections are the persistent originals,
/// so their sharing and order come back too.
struct SpellViewGuard<'a> {
    state: &'a mut GameState,
    /// `Some` until `drop` hands the saved values back by assignment.
    saved: Option<SavedSpellView>,
}

/// What `install_departed_spell` replaces on the state.
struct SavedSpellView {
    objects: ObjectMap,
    stack: im::Vector<StackEntry>,
    event: Option<GameEvent>,
    next_object_id: u64,
}

impl Drop for SpellViewGuard<'_> {
    fn drop(&mut self) {
        if let Some(saved) = self.saved.take() {
            self.state.objects = saved.objects;
            self.state.stack = saved.stack;
            self.state.current_trigger_event = saved.event;
            self.state.next_object_id = saved.next_object_id;
        }
    }
}

/// CR 608.2h + CR 707.10d: Borrow the state for one assignment without
/// cloning the whole game for each copy.
pub(crate) fn with_triggering_spell_entry_in_place<T>(
    state: &mut GameState,
    read: impl FnOnce(&GameState, &StackEntry) -> T,
) -> Option<T> {
    let record = match triggering_spell(state)? {
        TriggeringSpell::OnStack(entry) => return Some(read(state, entry)),
        TriggeringSpell::Gone => return None,
        TriggeringSpell::Departed(record) => record.clone(),
    };
    let guard = SpellViewGuard {
        saved: Some(SavedSpellView {
            objects: state.objects.clone(),
            stack: state.stack.clone(),
            event: state.current_trigger_event.clone(),
            next_object_id: state.next_object_id,
        }),
        state,
    };
    install_departed_spell(guard.state, record);
    guard
        .state
        .stack
        .back()
        .map(|entry| read(guard.state, entry))
}

/// CR 707.10d: True when the triggering spell could take `candidate_id` at
/// every declared target.
pub(crate) fn object_could_be_targeted_by_triggering_spell(
    state: &GameState,
    candidate_id: ObjectId,
) -> bool {
    with_triggering_spell_entry(state, |state, entry| {
        super::engine::mandatory_object_assignment(state, entry, candidate_id).is_ok()
    })
    .unwrap_or(false)
}

/// CR 608.2h + CR 400.7: What a spell-cast trigger's "that spell" / self-cast
/// "this spell" currently names, per [`triggering_spell`]. `Gone` is distinct
/// from "no spell-cast event at all" (that case is `None` on the function's
/// own return type) — it means the event names a spell with neither a live
/// stack entry nor a departed-spell record.
pub(crate) enum TriggeringSpell<'a> {
    OnStack(&'a StackEntry),
    Departed(&'a DepartedStackSpell),
    Gone,
}

/// CR 601.2i + CR 400.7: the spell occurrence captured when the current cast
/// trigger went on the stack. Read the resolving carrier, not a possibly fresh
/// executing branch. Never manufacture a pin from a later same-id object.
pub(crate) fn triggering_spell_identity(state: &GameState) -> Option<ObjectIncarnationRef> {
    triggering_spell_identity_for_event(state, state.current_trigger_event.as_ref()?)
}

pub(crate) fn triggering_spell_identity_for_event(
    state: &GameState,
    event: &GameEvent,
) -> Option<ObjectIncarnationRef> {
    let GameEvent::SpellCast {
        object_id,
        cast_incarnation,
        ..
    } = event
    else {
        return None;
    };
    if let Some(incarnation) = cast_incarnation {
        return Some(ObjectIncarnationRef::of(*object_id, *incarnation));
    }
    if state.current_trigger_event.as_ref() != Some(event) {
        return None;
    }
    state
        .resolving_stack_entry
        .as_ref()
        .and_then(|entry| entry.ability())
        .and_then(|ability| ability.context.triggering_spell)
        .filter(|pin| pin.object_id == *object_id)
}

/// CR 608.2h + CR 400.7 + CR 601.2i: What a spell-cast trigger's "that spell"
/// / self-cast "this spell" now names. `None` unless
/// `state.current_trigger_event` is `GameEvent::SpellCast`; every consumer
/// falls back to its own non-spell-cast path in that case. Prefer the live entry at
/// the pinned incarnation, then its departed record. Without a pin, use
/// the live entry or the newest departed record.
pub(crate) fn triggering_spell(state: &GameState) -> Option<TriggeringSpell<'_>> {
    triggering_spell_for_event(state, state.current_trigger_event.as_ref()?)
}

/// CR 400.7: Use the event's own incarnation even before resolution installs it.
pub(crate) fn triggering_spell_for_event<'a>(
    state: &'a GameState,
    event: &GameEvent,
) -> Option<TriggeringSpell<'a>> {
    let GameEvent::SpellCast { object_id, .. } = event else {
        return None;
    };
    let object_id = *object_id;
    let pin = triggering_spell_identity_for_event(state, event);

    let on_stack = state.objects.get(&object_id).is_some_and(|obj| {
        obj.zone == Zone::Stack && pin.is_none_or(|pin| pin.incarnation == obj.incarnation)
    });
    if on_stack {
        if let Some(entry) = state.stack.iter().rev().find(|entry| {
            entry.id == object_id && matches!(entry.kind, StackEntryKind::Spell { .. })
        }) {
            return Some(TriggeringSpell::OnStack(entry));
        }
    }

    let records = state.departed_stack_spells.get(&object_id);
    let key = match pin {
        Some(pin) => Some(pin.incarnation),
        #[expect(clippy::disallowed_methods, reason = "latest incarnation")]
        None => records.and_then(|records| records.keys().max().copied()),
    };
    match key.and_then(|key| records.and_then(|records| records.get(&key))) {
        Some(record) => Some(TriggeringSpell::Departed(record)),
        None => Some(TriggeringSpell::Gone),
    }
}

/// CR 602.2a + CR 113.7a + CR 608.2h: what an activation trigger's "that ability" /
/// "it" currently names, per [`triggering_activation`]. `Departed` is the activated
/// ability as it last existed on the stack once it was removed without resolving
/// (countered, CR 701.6a). `Gone` is distinct from "no stack-using activation event at
/// all" (that case is `None` on the function's own return type): the event names a
/// stack object with neither a live entry nor a departed record (it resolved, or the
/// record ended with its step).
pub(crate) enum TriggeringActivation<'a> {
    OnStack(&'a StackEntry),
    Departed(&'a StackEntry),
    Gone,
}

/// CR 602.2a + CR 113.7a + CR 605.3b: an activation trigger's "that ability" /
/// "it" is the stack object the activation created, which the event names.
/// Authoritative whenever the event names one: once that object has left the
/// stack without resolving (countered, CR 701.6a) the answer is its departed record
/// (CR 113.7a + CR 608.2h), and `Gone` only when no record exists — never another
/// object of the same source, which may be another activation of it, a copy of one
/// (CR 707.10b), or a triggered ability the activation caused. `None` when the
/// trigger event is not an activation that used the stack (a mana ability's
/// activation names no stack object, CR 605.3b). The single lookup of the
/// named activation, beside its spell analog [`triggering_spell`].
pub(crate) fn triggering_activation(state: &GameState) -> Option<TriggeringActivation<'_>> {
    let Some(GameEvent::AbilityActivated {
        stack_entry: Some(entry_id),
        ..
    }) = state.current_trigger_event.as_ref()
    else {
        return None;
    };
    if let Some(entry) = state.stack.iter().find(|entry| entry.id == *entry_id) {
        return Some(TriggeringActivation::OnStack(entry));
    }
    Some(
        state
            .departed_activated_abilities
            .get(entry_id)
            .map_or(TriggeringActivation::Gone, TriggeringActivation::Departed),
    )
}

/// CR 113.1c + CR 608.2h: what an observer trigger's "that ability" currently
/// names, per [`triggering_observed_ability`]. `Departed` is the observed
/// triggered ability as it last existed on the stack once it was removed
/// without resolving (countered, CR 701.6a). `Gone` is distinct from "no
/// observed stack entry at all" (that case is `None` on the function's own
/// return type): the event names a stack object with neither a live entry nor
/// a departed record (it resolved, or the record ended with its step).
pub(crate) enum TriggeringObservedAbility<'a> {
    OnStack(&'a StackEntry),
    Departed(&'a StackEntry),
    Gone,
}

/// CR 608.2h + CR 707.10: an observer trigger's "that ability" is the stack
/// object its trigger event names. Authoritative whenever the event names one:
/// once that object has left the stack without resolving (countered,
/// CR 701.6a) the answer is its departed record (CR 113.1c + CR 608.2h), and
/// `Gone` only when no record exists — never another object that merely shares
/// its source. `None` when the trigger event is not an observed ability that
/// reached the stack (an occurrence removed during placement names no stack
/// object, CR 603.3d). The single lookup of the named observed entry, beside
/// its activation analog [`triggering_activation`].
pub(crate) fn triggering_observed_ability(
    state: &GameState,
) -> Option<TriggeringObservedAbility<'_>> {
    let Some(GameEvent::AbilityTriggered {
        stack_entry: Some(entry_id),
        ..
    }) = state.current_trigger_event.as_ref()
    else {
        return None;
    };
    if let Some(entry) = state.stack.iter().find(|entry| entry.id == *entry_id) {
        return Some(TriggeringObservedAbility::OnStack(entry));
    }
    Some(state.departed_triggered_abilities.get(entry_id).map_or(
        TriggeringObservedAbility::Gone,
        TriggeringObservedAbility::Departed,
    ))
}

/// Resolve event-context TargetFilter variants using the current trigger event.
/// These variants auto-resolve at effect resolution time from `state.current_trigger_event`
/// without requiring player selection (CR 603.2).
///
/// Returns `Some(TargetRef)` if the event context can provide a target,
/// `None` if the filter is not an event-context variant or no event is available.
pub fn resolve_event_context_target(
    state: &GameState,
    filter: &TargetFilter,
    source_id: ObjectId,
) -> Option<TargetRef> {
    match filter {
        // CR 608.2c: Resolution-scoped anaphors — not derived from the trigger
        // event. `Attach::resolve` already falls back to these lists; counter
        // and other effect handlers route through `resolve_event_context_targets`
        // and must see the same referent (Fractal Harness ETB chain).
        TargetFilter::LastCreated => state
            .last_created_token_ids
            .first()
            .copied()
            .map(TargetRef::Object),
        TargetFilter::LastRevealed => state
            .last_revealed_ids
            .first()
            .copied()
            .map(TargetRef::Object),
        TargetFilter::LastZoneChanged => state
            .last_zone_changed_ids
            .first()
            .copied()
            .map(TargetRef::Object),
        // CR 115.10a: a bound object id is affected, never a declared target; it
        // names its object directly, independent of any trigger event.
        TargetFilter::SpecificObject { id } => Some(TargetRef::Object(*id)),
        TargetFilter::AttachedTo
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner => {
            resolve_event_context_target_for_event_or_state(state, filter, source_id, None)
        }
        TargetFilter::DefendingPlayer {
            reading: AttackRelationReading::Current,
        }
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner => {
            let event = state.current_trigger_event.as_ref();
            resolve_event_context_target_for_event_or_state(state, filter, source_id, event)
        }
        _ => {
            let event = state.current_trigger_event.as_ref()?;
            resolve_event_context_target_for_event_or_state(state, filter, source_id, Some(event))
        }
    }
}

/// Resolve all targets supplied by the current trigger event batch.
///
/// Singular event-context callers should use `resolve_event_context_target`; this
/// plural form is for filters whose semantics can compare against any object in
/// a simultaneous trigger batch, such as `SharesQuality`.
pub fn resolve_event_context_targets(
    state: &GameState,
    filter: &TargetFilter,
    source_id: ObjectId,
) -> Vec<TargetRef> {
    match filter {
        TargetFilter::LastCreated => {
            return state
                .last_created_token_ids
                .iter()
                .map(|id| TargetRef::Object(*id))
                .collect();
        }
        TargetFilter::LastRevealed => {
            return state
                .last_revealed_ids
                .iter()
                .map(|id| TargetRef::Object(*id))
                .collect();
        }
        TargetFilter::LastZoneChanged => {
            return state
                .last_zone_changed_ids
                .iter()
                .map(|id| TargetRef::Object(*id))
                .collect();
        }
        // CR 115.10a: a bound object id is affected, never a declared target; it
        // is one object, not one per batched event.
        TargetFilter::SpecificObject { id } => return vec![TargetRef::Object(*id)],
        _ => {}
    }

    if state.current_trigger_events.is_empty() {
        return resolve_event_context_target(state, filter, source_id)
            .into_iter()
            .collect();
    }

    let mut seen = HashSet::new();
    state
        .current_trigger_events
        .iter()
        .filter_map(|event| {
            resolve_event_context_target_for_event_or_state(state, filter, source_id, Some(event))
        })
        .filter(|target| seen.insert(target.clone()))
        .collect()
}

/// CR 400.7 + CR 608.2k: whether the live permanent `obj` is the very object the
/// trigger `event` named, as opposed to a later incarnation that came back under
/// the same `ObjectId` (a blink). An event that recorded the incarnation it
/// concerns is the authority; an event that did not (legacy or non-object
/// events) cannot discriminate and so names the live object.
///
/// - `PermanentTapped` records the incarnation that became tapped;
///   `DamageDealt` the incarnation that dealt the damage; `AttackersDeclared`
///   stamps each attacker's incarnation on its declaration record.
/// - `ZoneChanged` into the battlefield records the entrant's incarnation; a
///   `ZoneChanged` out of the battlefield (or to any other zone) names an object
///   that no longer exists as such — any permanent now at that id is a new one.
pub(crate) fn event_source_is_live_incarnation(
    event: &GameEvent,
    obj: &crate::game::game_object::GameObject,
) -> bool {
    match event {
        GameEvent::PermanentTapped {
            incarnation: Some(incarnation),
            ..
        }
        | GameEvent::DamageDealt {
            source_incarnation: Some(incarnation),
            ..
        }
        // CR 509.3c + CR 509.3e: the attacker-side becomes-blocked occurrence
        // stamps the attacker's incarnation.
        | GameEvent::AttackerBecameBlocked {
            attacker_incarnation: Some(incarnation),
            ..
        } => obj.incarnation == *incarnation,
        GameEvent::ZoneChanged {
            to: Zone::Battlefield,
            record,
            ..
        } => record
            .entered_incarnation
            .is_none_or(|incarnation| obj.incarnation == incarnation),
        GameEvent::ZoneChanged { .. } => false,
        // CR 508.1a: the attack declaration stamps each attacker's incarnation.
        GameEvent::AttackersDeclared {
            declaration_records,
            ..
        } => declaration_records
            .iter()
            .find(|record| record.object_id == obj.id)
            .and_then(|record| record.incarnation)
            .is_none_or(|incarnation| obj.incarnation == incarnation),
        // Events that record no incarnation cannot discriminate.
        _ => true,
    }
}

/// CR 400.7 + CR 608.2h: the incarnation the CURRENT event proves for an
/// event-context role. The event is the authority — an attack declaration stamps
/// the attacker's incarnation, a zone change stamps the entrant's or the
/// departing object's, a tap/damage stamps its subject. `None` when the event
/// records nothing for this role: a legacy or synthetic event cannot
/// discriminate, and the caller must fall back to live-by-id.
///
/// Deliberately NOT a scan of `zone_changes_this_turn`: a storage id can carry
/// several exits in one turn (blink, die, re-enter), and only the firing event
/// names the one this ability is about.
pub(crate) fn event_context_incarnation(
    filter: &TargetFilter,
    event: &GameEvent,
    id: ObjectId,
) -> Option<ObjectIncarnationRef> {
    match filter {
        TargetFilter::TriggeringSource | TargetFilter::AttachedTo => match event {
            GameEvent::AttackersDeclared {
                declaration_records,
                ..
            } => declaration_records
                .iter()
                .find(|record| record.object_id == id)
                .and_then(|record| record.incarnation)
                .map(|incarnation| ObjectIncarnationRef::of(id, incarnation)),
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Battlefield,
                record,
                ..
            } if *object_id == id => record
                .entered_incarnation
                .map(|incarnation| ObjectIncarnationRef::of(id, incarnation)),
            GameEvent::ZoneChanged { record, .. } => record
                .trigger_source_context
                .as_ref()
                .map(|context| context.identity.reference)
                .filter(|pin| pin.object_id == id),
            GameEvent::PermanentTapped {
                object_id,
                incarnation: Some(incarnation),
                ..
            } if *object_id == id => Some(ObjectIncarnationRef::of(id, *incarnation)),
            // CR 400.7 + CR 608.2h: the incarnation that left the battlefield when it
            // was destroyed or sacrificed (Ashling, the Limitless).
            GameEvent::CreatureDestroyed {
                object_id,
                incarnation: Some(incarnation),
                ..
            }
            | GameEvent::PermanentSacrificed {
                object_id,
                incarnation: Some(incarnation),
                ..
            } if *object_id == id => Some(ObjectIncarnationRef::of(id, *incarnation)),
            // CR 400.7 + CR 608.2h: a turn-face-up trigger stamps the permanent's
            // battlefield incarnation so departed/blinked LKI resolves its turned-up
            // characteristics (Pyrotechnic Performer).
            GameEvent::TurnedFaceUp {
                object_id,
                incarnation: Some(incarnation),
                ..
            } if *object_id == id => Some(ObjectIncarnationRef::of(id, *incarnation)),
            // CR 400.7 + CR 701.3d: the former host as it was when the attachment came off it,
            // so a blinked host is not "that permanent" (Captain's Hook, Grafted Wargear).
            GameEvent::Unattached {
                old_target: TargetRef::Object(host),
                old_target_incarnation: Some(incarnation),
                ..
            } if *host == id => Some(ObjectIncarnationRef::of(id, *incarnation)),
            // CR 400.7 + CR 608.2h: a cast-spell trigger stamps the spell's stack incarnation so
            // countered-spell LKI resolves its stack characteristics (Sorcerer Class Level 3).
            GameEvent::SpellCast {
                object_id,
                cast_incarnation: Some(incarnation),
                ..
            } if *object_id == id => Some(ObjectIncarnationRef::of(id, *incarnation)),
            GameEvent::DamageDealt {
                source_id,
                source_incarnation: Some(incarnation),
                ..
            } if *source_id == id => Some(ObjectIncarnationRef::of(id, *incarnation)),
            // CR 509.3c + CR 509.3e: the blocked attacker's stamped incarnation.
            GameEvent::AttackerBecameBlocked {
                attacker,
                attacker_incarnation: Some(incarnation),
            } if *attacker == id => Some(ObjectIncarnationRef::of(id, *incarnation)),
            // CR 400.7 + CR 701.50b: a completion event's recorded subject is the
            // exact incarnation the effect happened to (for connive, its last known
            // information if it had already left); a card that has since changed
            // zones at the same id is a new object and receives nothing.
            GameEvent::EffectResolved { .. } => effect_subject_pin(event, id),
            _ => None,
        },
        TargetFilter::EventTarget => match event {
            GameEvent::ZoneChanged { record, .. } => record
                .trigger_source_context
                .as_ref()
                .map(|context| context.identity.reference)
                .filter(|pin| pin.object_id == id),
            // CR 400.7 + CR 608.2h: the recipient's stamped incarnation on the
            // firing damage event distinguishes an earlier damaged incarnation
            // from a later blinked incarnation dealt an identical hit.
            GameEvent::DamageDealt {
                target: TargetRef::Object(target_id),
                target_incarnation: Some(incarnation),
                ..
            } if *target_id == id => Some(ObjectIncarnationRef::of(id, *incarnation)),
            _ => None,
        },
        _ => None,
    }
}

/// The exact incarnation an effect-completion event recorded as its subject
/// (for connive, the conniver's last known information if it had already
/// left), when that subject is `id`.
fn effect_subject_pin(event: &GameEvent, id: ObjectId) -> Option<ObjectIncarnationRef> {
    match event {
        GameEvent::EffectResolved {
            subject: Some(subject),
            ..
        } if subject.identity.object_id == id => Some(subject.identity),
        _ => None,
    }
}

/// CR 400.7 + CR 120.1 + CR 608.2h: State-aware incarnation pin for
/// `TargetFilter::EventTarget` / `DamageSource::EventTarget`. Prefers the
/// `target_incarnation` stamped directly on `GameEvent::DamageDealt` via
/// `event_context_incarnation`, falling back to `damage_dealt_this_turn` only
/// for legacy events where `target_incarnation` is `None`.
pub(crate) fn event_target_incarnation_for_state(
    state: &GameState,
    event: &GameEvent,
    id: ObjectId,
) -> Option<ObjectIncarnationRef> {
    if let Some(pin) = event_context_incarnation(&TargetFilter::EventTarget, event, id) {
        return Some(pin);
    }
    if let GameEvent::DamageDealt {
        target: TargetRef::Object(target_id),
        ..
    } = event
    {
        if *target_id == id {
            return state
                .damage_dealt_this_turn
                .iter()
                .rev()
                .find(|record| record.matches_damage_event(event))
                .and_then(|record| record.target_incarnation)
                .map(|incarnation| ObjectIncarnationRef::of(id, incarnation));
        }
    }
    None
}

/// CR 400.7 + CR 120.1: whether the live permanent `obj` is the very object a
/// damage event dealt damage to (the recipient role, `EventTarget`), as opposed
/// to a later incarnation at the same `ObjectId`. Prefers the recipient's
/// stamped `target_incarnation` on `GameEvent::DamageDealt` directly; when that
/// stamp is absent (legacy state or synthetic event), falls back to the damage
/// ledger entry for this instance (`DamageRecord::target_incarnation`). When no
/// record exists or none stamped a recipient, identity cannot be established
/// and the live object is accepted, exactly as for any event that records no
/// incarnation. A recipient that left and returned matches no stamped record
/// and is rejected.
fn event_recipient_is_live_incarnation(
    state: &GameState,
    event: &GameEvent,
    obj: &crate::game::game_object::GameObject,
) -> bool {
    let GameEvent::DamageDealt {
        target: TargetRef::Object(target_id),
        target_incarnation,
        ..
    } = event
    else {
        return true;
    };
    if *target_id != obj.id {
        return true;
    }
    if let Some(incarnation) = *target_incarnation {
        return incarnation == obj.incarnation;
    }
    let mut stamped = state
        .damage_dealt_this_turn
        .iter()
        .filter(|record| record.matches_damage_event(event))
        .filter_map(|record| record.target_incarnation)
        .peekable();
    stamped.peek().is_none() || stamped.any(|incarnation| incarnation == obj.incarnation)
}

/// CR 400.7 + CR 603.7c + CR 608.2k: how a resolving ability binds an
/// event-context object referent (`TriggeringSource`, `EventTarget`, or an
/// untargeted `ParentTarget` read from the trigger event).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EventReferentBinding {
    /// The event names this object and the ability can still find it.
    Found(ObjectId),
    /// The event names an object that has since become a new object (or is phased out).
    Unfindable,
    /// The event names no object for this filter; the caller keeps its own fallbacks.
    NotNamed,
}

/// Whether a binding mutates its referent or only reads information from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReferentRead {
    /// The instruction acts on the referent: it must be the object the event named.
    Affect,
    /// CR 608.2h: the instruction only reads the referent's information, so the
    /// raw event referent is read unchanged (compatibility read, not last known
    /// information).
    Inform,
}

/// The incarnation a trigger `event` itself records for object `id`: the
/// zone-change authority's arrival, a Crew or Saddle source, a damage dealer's or tapped object's stamp.
/// `None` when the event records nothing for `id`.
pub(crate) fn event_recorded_pin(event: &GameEvent, id: ObjectId) -> Option<ObjectIncarnationRef> {
    if let Some(pin) = event.crew_or_saddle_source() {
        return (pin.object_id == id).then_some(pin);
    }
    match super::triggers::zone_change_parent_target_pin(event) {
        Some(arrival) if arrival.object_id == id => Some(arrival),
        Some(_) | None => event_context_incarnation(&TargetFilter::TriggeringSource, event, id),
    }
}

/// CR 603.2c + CR 400.7: every object one event of a batched trigger names, in
/// event order, each with the incarnation the event recorded (`None` when it
/// records none). `subject` is the creature a block trigger is about.
pub(crate) fn event_batch_members(
    event: &GameEvent,
    subject: ObjectId,
) -> Vec<(ObjectId, Option<ObjectIncarnationRef>)> {
    match event {
        GameEvent::ZoneChanged { object_id, .. } => {
            vec![(*object_id, zone_change_parent_target_pin(event))]
        }
        GameEvent::Discarded { object_id, .. } => vec![(*object_id, None)],
        GameEvent::CombatDamageDealtToPlayer {
            source_amounts,
            source_incarnations,
            ..
        } => source_amounts
            .iter()
            .map(|(id, _)| {
                let pin = source_incarnations.iter().find(|pin| pin.object_id == *id);
                (*id, pin.copied())
            })
            .collect(),
        // CR 509.3a + CR 509.3c: only the creatures `subject` blocks or is
        // blocked by, never the rest of the declaration.
        GameEvent::BlockersDeclared {
            assignments,
            blocker_incarnations,
        } => assignments
            .iter()
            .enumerate()
            .filter_map(|(index, (blocker, attacker))| {
                if *attacker == subject {
                    let recorded = blocker_incarnations.get(index).copied().flatten();
                    let pin = recorded.map(|at| ObjectIncarnationRef::of(*blocker, at));
                    Some((*blocker, pin))
                } else {
                    (*blocker == subject).then_some((*attacker, None))
                }
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// CR 400.7 + CR 400.7e + CR 400.7j + CR 701.50b + CR 702.26b + CR 110.1: whether object
/// `id`, named by the trigger `event` through `filter`, is still the object the
/// ability may affect.
///
/// Every affecting binder delegates here: [`resolve_event_referent`],
/// [`event_referent_objects`], and `effects::perpetual::bound_parent_object`
/// (`ParentTarget`).
///
/// - A phased-out permanent can't be affected (CR 702.26b).
/// - The same resolution's own moved object, forwarded as its result, is found (CR 400.7j).
///   Then an effect-completion event's recorded subject decides by its own incarnation
///   (CR 400.7 + CR 701.50b). Then the ability's own source is found while the
///   self-reference authority finds it.
/// - Otherwise the occurrence-exact pin captured when the trigger was collected
///   (`triggers::seed_event_referent_pins`) decides.
/// - Unpinned abilities (released saves, abilities never placed on the stack) use the event's
///   own record: the zone-change arrival (CR 400.7e), the dealer/tapped stamp, or for a damage
///   recipient the ledger stamp. This compatibility path cannot tell equal hits apart.
pub(crate) fn event_referent_is_findable(
    state: &GameState,
    ability: Option<&ResolvedAbility>,
    filter: &TargetFilter,
    event: &GameEvent,
    id: ObjectId,
) -> bool {
    // CR 400.7 + CR 608.2k: no later seed or implicit self binding can
    // supersede the Vehicle or Mount named by the payment.
    if event
        .crew_or_saddle_source()
        .is_some_and(|pin| pin.object_id == id)
    {
        return event.crew_or_saddle_recipient(state) == Some(id);
    }
    // An id with no object is no new incarnation either; the caller's own
    // existence check decides it, as before.
    let Some(obj) = state.objects.get(&id) else {
        return true;
    };
    if obj.zone == Zone::Battlefield && !obj.is_phased_in() {
        return false;
    }
    if let Some(ability) = ability {
        if ability
            .context
            .forwarded_result_context
            .as_ref()
            .is_some_and(|ctx| {
                ctx.targets.contains(&TargetRef::Object(id)) && ctx.object_pin_is_current(id, state)
            })
        {
            return true;
        }
        // CR 400.7 + CR 701.50b: an effect completion that recorded its subject names
        // that exact incarnation (a departed conniver's last known information). When
        // the id has since become a new object — even this ability's own returned
        // source — the event's object no longer exists, so the subject pin decides
        // before the own-source binding. Zone-change events keep the own-source
        // successor (CR 400.7e), so this reads only `EffectResolved` subjects.
        if let Some(pin) = effect_subject_pin(event, id) {
            return pin.is_current(state);
        }
        if id == ability.source_id && ability.self_ref_binding(state) == Some(id) {
            return true;
        }
        if let Some(pin) = ability.target_incarnations.iter().find(|pin| {
            pin.object_id == id && pin.incarnation != crate::types::identifiers::LEGACY_INCARNATION
        }) {
            return pin.is_current(state);
        }
    }
    // CR 120.1: a damage recipient's identity is in the damage ledger; every other
    // event-named object is judged by the event's own record.
    if !matches!(filter, TargetFilter::TriggeringSource)
        && extract_target_object_from_event(event) == Some(id)
    {
        return event_recipient_is_live_incarnation(state, event, obj);
    }
    event_recorded_pin(event, id).is_none_or(|pin| pin.is_current(state))
}

/// CR 400.7 + CR 608.2k: the single authority binding an event-context object
/// referent for an instruction that affects it. Reads the referent from the
/// current trigger event and judges it with [`event_referent_is_findable`].
pub(crate) fn resolve_event_referent(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> EventReferentBinding {
    resolve_event_referent_for(state, ability, filter, state.current_trigger_event.as_ref())
}

/// CR 400.7 + CR 608.2k + CR 702.26b: whether every trigger event published for
/// the resolving ability names, for an untargeted `ParentTarget`, an object the
/// ability can no longer affect. The caller has checked that no object target was
/// propagated. False when an event names no object, the ability's own findable
/// source, or an object it recorded no incarnation for, so the caller's own
/// fallbacks stand. A batch with one findable member is not unfindable.
pub(crate) fn untargeted_parent_referent_is_unfindable(
    state: &GameState,
    ability: &ResolvedAbility,
) -> bool {
    let events = if state.current_trigger_events.is_empty() {
        state.current_trigger_event.as_slice()
    } else {
        state.current_trigger_events.as_slice()
    };
    !events.is_empty()
        && events.iter().all(|event| {
            resolve_event_referent_for(state, ability, &TargetFilter::ParentTarget, Some(event))
                == EventReferentBinding::Unfindable
        })
}

fn resolve_event_referent_for(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
    event: Option<&GameEvent>,
) -> EventReferentBinding {
    let Some(event) = event else {
        return EventReferentBinding::NotNamed;
    };
    if !matches!(
        filter,
        TargetFilter::TriggeringSource | TargetFilter::EventTarget | TargetFilter::ParentTarget
    ) {
        return EventReferentBinding::NotNamed;
    }
    // CR 400.7 + CR 608.2k: a missing Vehicle or Mount cannot be replaced
    // by the paying creature or an attached host.
    if matches!(
        filter,
        TargetFilter::ParentTarget | TargetFilter::TriggeringSource
    ) && matches!(
        event,
        GameEvent::VehicleCrewed { .. } | GameEvent::Saddled { .. }
    ) && event.crew_or_saddle_recipient(state).is_none()
    {
        return EventReferentBinding::Unfindable;
    }
    match resolve_event_context_target_for_event_or_state(
        state,
        filter,
        ability.source_id,
        Some(event),
    ) {
        Some(TargetRef::Object(id)) => {
            if event_referent_is_findable(state, Some(ability), filter, event, id) {
                EventReferentBinding::Found(id)
            } else {
                EventReferentBinding::Unfindable
            }
        }
        None | Some(TargetRef::Player(_)) => EventReferentBinding::NotNamed,
    }
}

/// [`resolve_event_referent`] as a target list for callers that fall back on
/// `NotNamed`: `Some(vec)` is authoritative (`Unfindable` is the empty list).
pub(crate) fn bound_event_referent(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> Option<Vec<ObjectId>> {
    bound_event_referent_for(state, ability, filter, state.current_trigger_event.as_ref())
}

fn bound_event_referent_for(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
    event: Option<&GameEvent>,
) -> Option<Vec<ObjectId>> {
    match resolve_event_referent_for(state, ability, filter, event) {
        EventReferentBinding::Found(id) => Some(vec![id]),
        EventReferentBinding::Unfindable => Some(Vec::new()),
        EventReferentBinding::NotNamed => None,
    }
}

/// [`resolve_event_context_target`] for a binder that affects the referent: an
/// event-context object binds only through [`resolve_event_referent`] (an
/// unfindable one binds nothing); every other referent resolves unchanged.
pub(crate) fn affected_event_context_target(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> Option<TargetRef> {
    // CR 508.7a + CR 508.5: the as-declared attacked player, and inside a
    // triggered ability the current defending player, need the ability's
    // trigger source, so they are read here (where the ability is in hand)
    // through the single context-ref player door.
    if crate::game::effects::defending_player_reads_attack_authority(ability, filter) {
        return crate::game::effects::resolve_player_for_context_ref(state, ability, filter)
            .map(TargetRef::Player);
    }
    match resolve_event_referent(state, ability, filter) {
        EventReferentBinding::Found(id) => Some(TargetRef::Object(id)),
        EventReferentBinding::Unfindable => None,
        EventReferentBinding::NotNamed => {
            resolve_event_context_target(state, filter, ability.source_id)
        }
    }
}

/// CR 608.2k + CR 400.7: the objects a pure event-context reference ("that
/// creature", "it") names, resolved from the published trigger event(s) and
/// kept only while each is still the incarnation the event recorded. A referent
/// that left and returned before the trigger resolved is a new object with no
/// relation to the one the event concerned (CR 400.7), so it is dropped.
/// Callers that mutate the referent (rather than read its characteristics, which
/// CR 608.2k lets follow the same object) use this instead of
/// [`resolve_event_context_targets`].
#[cfg(test)]
pub(crate) fn resolve_event_referent_objects(
    state: &GameState,
    filter: &TargetFilter,
    source_id: ObjectId,
) -> Vec<ObjectId> {
    event_referent_objects(state, None, filter, source_id)
}

/// [`resolve_event_referent_objects`], judged against `ability`'s own captured
/// event pins and forwarded result as well (the resolver-facing form).
fn event_referent_objects(
    state: &GameState,
    ability: Option<&ResolvedAbility>,
    filter: &TargetFilter,
    source_id: ObjectId,
) -> Vec<ObjectId> {
    // The two roles of a trigger event are validated against their own recorded
    // identity and never against each other's: `TriggeringSource` (the tapped /
    // entered / damaging / attacking object) against the event's source stamp,
    // `EventTarget` (the damaged object) against its own ledger stamp. Bound
    // references (`SpecificObject`, `LastCreated`, ...) and every other
    // pure-event filter keep the shared resolver unchanged.
    let recipient = matches!(filter, TargetFilter::EventTarget);
    if !recipient && !matches!(filter, TargetFilter::TriggeringSource) {
        return resolve_event_context_targets(state, filter, source_id)
            .into_iter()
            .filter_map(|target| match target {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            })
            .collect();
    }
    let batch: Vec<&GameEvent> = if state.current_trigger_events.is_empty() {
        state.current_trigger_event.iter().collect()
    } else {
        state.current_trigger_events.iter().collect()
    };
    if batch.is_empty() {
        return resolve_event_context_targets(state, filter, source_id)
            .into_iter()
            .filter_map(|target| match target {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            })
            .collect();
    }
    let mut seen = HashSet::new();
    batch
        .into_iter()
        .filter_map(|event| {
            let TargetRef::Object(id) = resolve_event_context_target_for_event_or_state(
                state,
                filter,
                source_id,
                Some(event),
            )?
            else {
                return None;
            };
            event_referent_is_findable(state, ability, filter, event, id).then_some(id)
        })
        .filter(|id| seen.insert(*id))
        .collect()
}

/// CR 400.7 + CR 702.26b: an effect can act on its original permanent
/// only while that same incarnation is phased in on the battlefield.
pub(crate) fn phased_in_permanent_for_pin(
    state: &GameState,
    pin: ObjectIncarnationRef,
) -> Option<&crate::game::game_object::GameObject> {
    state.objects.get(&pin.object_id).filter(|object| {
        object.is_phased_in_permanent() && ObjectIncarnationRef::from_object(object) == pin
    })
}

/// CR 110.1 + CR 702.26b: only a phased-in permanent on the battlefield can be
/// affected as a permanent. An event referent (CR 608.2k) can have left the
/// battlefield (CR 400.7: it is then a new object) or phased out before the
/// trigger resolves; neither is a permanent that can be affected.
/// The object's own test is `GameObject::is_phased_in_permanent`; a missing
/// object is not a permanent.
pub(crate) fn is_phased_in_battlefield_permanent(state: &GameState, id: ObjectId) -> bool {
    state
        .objects
        .get(&id)
        .is_some_and(|obj| obj.is_phased_in_permanent())
}

/// CR 608.2k + CR 400.7 + CR 110.1 + CR 702.26b: the permanents a pure
/// event-subject anaphor (`TriggeringSource` / `EventTarget`) names — the
/// incarnation-checked referents of [`resolve_event_referent_objects`] that are
/// still phased-in battlefield permanents. Shared by every resolver that
/// mutates a permanent referent (tap/untap, prepare, transient grants).
#[cfg(test)]
pub(crate) fn resolve_event_referent_permanents(
    state: &GameState,
    filter: &TargetFilter,
    source_id: ObjectId,
) -> Vec<ObjectId> {
    resolve_event_referent_objects(state, filter, source_id)
        .into_iter()
        .filter(|&id| is_phased_in_battlefield_permanent(state, id))
        .collect()
}

/// [`resolve_event_referent_permanents`] for a resolving `ability`: its captured
/// occurrence pins and forwarded result decide identity (CR 400.7 + CR 603.7c).
pub(crate) fn resolve_event_referent_permanents_for(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> Vec<ObjectId> {
    event_referent_objects(state, Some(ability), filter, ability.source_id)
        .into_iter()
        .filter(|&id| is_phased_in_battlefield_permanent(state, id))
        .collect()
}

/// CR 400.7 + CR 608.2k: the event-subject objects (`TriggeringSource` /
/// `EventTarget`) of the current trigger event batch that `ability` may affect,
/// or `None` when the filter is not an event subject or the events name no
/// object. `Some(vec![])` is authoritative: every named object became new.
pub(crate) fn bound_event_referent_objects(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> Option<Vec<ObjectId>> {
    if !matches!(
        filter,
        TargetFilter::TriggeringSource | TargetFilter::EventTarget
    ) || state.current_trigger_event.is_none()
        || !resolve_event_context_targets(state, filter, ability.source_id)
            .iter()
            .any(|target| matches!(target, TargetRef::Object(_)))
    {
        return None;
    }
    Some(event_referent_objects(
        state,
        Some(ability),
        filter,
        ability.source_id,
    ))
}

/// CR 400.7 + CR 608.2k: the object a resolving ability may MUTATE through a
/// singular `TriggeringSource` reference ("that attacking creature gains
/// deathtouch", Dread Slaver's "That creature is a black Zombie"), bound through
/// [`resolve_event_referent`]. With no trigger event (an Aura's phase trigger)
/// the shared resolver's attached-host fallback stands.
pub(crate) fn triggering_source_mutation_referent(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<ObjectId> {
    match affected_event_context_target(state, ability, &TargetFilter::TriggeringSource)? {
        TargetRef::Object(id) => Some(id),
        TargetRef::Player(_) => None,
    }
}

/// CR 608.2c + CR 603.10a: Resolve the effective targets for a resolving
/// ability across the three Oracle-text target sources, in priority order:
///
/// 1. **Self-reference**: `TargetFilter::SelfRef` always resolves to the
///    source object itself, regardless of `ability.targets`. This is the
///    parser's `~` anaphor — "Exile Treasured Find", "Sacrifice Arc Blade",
///    "When ~ enters, ..." — and it is semantically distinct from the
///    parent's chosen target. When a chained sub-ability's filter is
///    `SelfRef`, the chain target propagation in `effects::mod.rs` may have
///    injected the parent's targets into `ability.targets`; the `SelfRef`
///    semantic must override that injection (issue #323 — Treasured Find's
///    "Exile ~" was self-exiling whichever object the parent bounce had
///    targeted instead of the spell itself).
/// 2. **None / ParentTarget fallback**: when these filters appear and
///    `ability.targets` is empty, the subject is inferred: the attack batch,
///    the triggering spell's targets, or the event referent, else the source
///    object (the "it" anaphor on top-level LTB triggers — Rancor, Spirit
///    Loop). The source is named only through the self-reference authority
///    (CR 400.7): one that has since changed zones is a new object and names
///    nothing. When `ability.targets` is non-empty, `ParentTarget`
///    semantically inherits the parent's chosen targets, so fall through to
///    tier 3.
/// 3. **Pre-selected targets that satisfy this filter**: the ability's chosen
///    targets from CR 601.2c casting / CR 603.3d trigger placement. Matching
///    chosen targets override event-context fallbacks so player-chosen stack
///    targets are not replaced by the ETB trigger's `ZoneChanged` source
///    (issue #2351).
/// 4. **Event context**: filters like `TriggeringSource`, `DefendingPlayer`,
///    `StackSpell` on spell-cast triggers, `AttachedTo` resolve from
///    `state.current_trigger_event` without requiring player selection (CR 603.7c).
///
/// Returns the targets from the first non-empty tier, owning the result so
/// callers don't need to branch over which tier resolved.
pub fn resolved_targets(
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    state: &GameState,
) -> Vec<TargetRef> {
    resolved_targets_with(ability, target_filter, state, ReferentRead::Affect)
}

/// [`resolved_targets`] with an explicit [`ReferentRead`]: `Affect` binds an
/// event-context object referent through [`resolve_event_referent`]; `Inform`
/// (CR 608.2h information readers) reads the raw event referent.
pub(crate) fn resolved_targets_with(
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    state: &GameState,
    read: ReferentRead,
) -> Vec<TargetRef> {
    // CR 608.2b: an unavailable announcement is bound to the empty set,
    // not an invitation to substitute an event, attached host, or source.
    if matches!(
        target_filter,
        TargetFilter::ParentTarget
            | TargetFilter::ParentTargetController
            | TargetFilter::ParentTargetOwner
    ) && ability.has_authoritative_empty_binding()
    {
        return Vec::new();
    }
    // CR 201.5a + CR 400.7: the stamped granter incarnation, and nothing once it has left.
    if let TargetFilter::GrantingObject { bound } = target_filter {
        if let Some(granter) = bound.or(ability.context.granting_object) {
            return granter
                .is_current(state)
                .then_some(TargetRef::Object(granter.object_id))
                .into_iter()
                .collect();
        }
    }
    // CR 608.2c: SelfRef is the printed-name anaphor (`~`) — its referent is
    // the source object itself, never a chosen target. Must short-circuit
    // before the `ability.targets` fallback so chained "Exile ~" sub-abilities
    // don't accidentally inherit the parent's targets via the chain target
    // propagation in `effects::mod.rs::resolve_chain`.
    // CR 201.5: an unstamped `GrantingObject` resolves to the exact current
    // ability source.
    if matches!(
        target_filter,
        TargetFilter::SelfRef | TargetFilter::GrantingObject { .. }
    ) {
        // CR 400.7: A self-reference resolves to the exact source, except that
        // a departure trigger may follow its own immediate recorded event
        // successor ("it" in the graveyard). A later same-id return remains a
        // new object and finds nothing.
        let source_is_current = match target_filter {
            TargetFilter::SelfRef => ability.self_ref_is_current(state),
            TargetFilter::GrantingObject { .. } => ability.source_is_current(state),
            _ => unreachable!("self-reference branch only handles SelfRef or GrantingObject"),
        };
        return if source_is_current {
            vec![TargetRef::Object(ability.source_id)]
        } else {
            Vec::new()
        };
    }
    // CR 506.3 + CR 115.10a + CR 608.2h: the attacked player-or-planeswalker is read from
    // combat at resolution by the single combat authority. An absent referent (a battle,
    // a creature that is not attacking, a planeswalker that is gone) is the empty set; it
    // must not fall through to `ability.targets`, the source, or a controller.
    if matches!(target_filter, TargetFilter::AttackedPlayerOrPlaneswalker) {
        return crate::game::combat::resolve_attacked_player_or_planeswalker(
            state,
            ability.source_id,
            ability.trigger_source.as_ref(),
        )
        .into_iter()
        .collect();
    }
    // CR 508.7a + CR 508.5: the player the triggering attack declared, or inside
    // a triggered ability the current defending player, read by the single
    // context-ref player door. An absent referent is the empty set; it must not
    // fall through to `ability.targets`, the source, or a controller.
    if crate::game::effects::defending_player_reads_attack_authority(ability, target_filter) {
        return crate::game::effects::resolve_player_for_context_ref(state, ability, target_filter)
            .map(TargetRef::Player)
            .into_iter()
            .collect();
    }
    if matches!(target_filter, TargetFilter::SourceOrPaired) {
        return state
            .objects
            .get(&ability.source_id)
            .and_then(|source| source.paired_with)
            .map(|partner| {
                vec![
                    TargetRef::Object(ability.source_id),
                    TargetRef::Object(partner),
                ]
            })
            .unwrap_or_default();
    }
    // CR 608.2k: "the exiled/sacrificed/discarded <noun>" — an untargeted
    // reference to the object referred to by this ability's cost. Resolved
    // from the recursively-stamped `cost_paid_object`. This is the general
    // chokepoint for every effect that targets a cost-paid object.
    if matches!(target_filter, TargetFilter::CostPaidObject) {
        // CR 608.2k: resolve through the documented `cost_paid_object →
        // effect_context_object` ladder — slot 1 is the cost-paid referent
        // (sacrifice/exile-as-cost), slot 2 is an object a *Sacrifice effect*
        // moved earlier in the same resolution (captured into
        // `effect_context_object`, never `cost_paid_object`). Mirrors the
        // filter-layer `TargetFilter::CostPaidObject` arm in `game/filter.rs`.
        // The `ObjectScope::CostPaidObject` P/T ladder in `game/quantity.rs`
        // reads `sacrificed_object` first; this one does not.
        // CR 400.7 + CR 608.2k: CR 608.2k keeps this untargeted back-reference
        // alive across *characteristic* changes, but an object that changed
        // zones became a NEW object (CR 400.7) that the reference no longer
        // names. The engine reuses `ObjectId` as storage identity, so the id
        // alone cannot tell those apart — gate on the incarnation captured at
        // binding time. A stale referent yields no target here rather than
        // falling through to the live object at the same id.
        //
        // Scope of this guard, stated exactly: it prevents acting on a
        // different incarnation at the same id. It does not assert the
        // referent is still on the battlefield or otherwise legal; effects
        // with zone requirements (CR 701.21a sacrifice) enforce those
        // themselves.
        // CR 608.2k: try each slot INDEPENDENTLY. `Option::or` would short-circuit
        // on a present-but-stale slot 1 and never reach a live slot 2, so a
        // departed cost referent would mask an effect-context referent that is
        // still current. Resolving each in turn keeps the documented slot order
        // while letting a stale slot fall through.
        return ability
            .cost_paid_object
            .as_ref()
            .and_then(|snap| snap.live_object_id(state))
            .or_else(|| {
                ability
                    .effect_context_object
                    .as_ref()
                    .and_then(|snap| snap.live_object_id(state))
            })
            .into_iter()
            .map(TargetRef::Object)
            .collect();
    }
    // CR 701.47c: "the amassed Army" / "the Army you amassed" — resolves to
    // the Army creature the current amass instruction chose, threaded via
    // `ability.amassed_army_object` (stamped by the sub-ability chain walker
    // in `game/effects/mod.rs` from the `Amass` effect's own resolution).
    // Mirrors the `CostPaidObject` ladder immediately above: a resolution-local
    // referent read out of ability state, not the targeting pipeline.
    // CR 400.7: the amassed Army is a captured live referent, so it takes the
    // same shared identity guard as `CostPaidObject` above — an Army that
    // changed zones and returned is a new object.
    if matches!(target_filter, TargetFilter::AmassedArmy) {
        return ability
            .amassed_army_object
            .as_ref()
            .and_then(|snap| snap.live_object_id(state))
            .into_iter()
            .map(TargetRef::Object)
            .collect();
    }
    // CR 701.20e: "it" / "that card" after a look-at or reveal instruction.
    if matches!(target_filter, TargetFilter::LastRevealed) {
        return state
            .last_revealed_ids
            .iter()
            .copied()
            .map(TargetRef::Object)
            .collect();
    }
    if matches!(target_filter, TargetFilter::LastZoneChanged) {
        return state
            .last_zone_changed_ids
            .iter()
            .copied()
            .map(TargetRef::Object)
            .collect();
    }
    // CR 400.7 + CR 608.2c: an untargeted `ParentTarget` / `None` with no
    // propagated targets names the referent inferred below; the ability's own
    // source is admitted only through the self-reference authority.
    if let Some(refs) = inferred_anaphor_referents(state, ability, target_filter, read) {
        return admit_inferred_source_referents(state, ability, refs);
    }
    // CR 603.7c: Pure event-context filters always resolve from the trigger
    // event / combat state, even when parent chain propagation populated
    // `ability.targets` with unrelated chosen targets (DefendingPlayer, etc.).
    if is_pure_event_context_filter(target_filter) {
        // CR 400.7 + CR 608.2k: an affected event referent binds only while the
        // ability can still find the object the event named.
        if read == ReferentRead::Affect {
            if let Some(ids) = bound_event_referent(state, ability, target_filter) {
                return ids.into_iter().map(TargetRef::Object).collect();
            }
        }
        if let Some(target) = resolve_event_context_target(state, target_filter, ability.source_id)
        {
            return vec![target];
        }
    }
    // CR 608.2c: ParentTarget / ParentTargetSlot inherit propagated targets;
    // StackSpell uses player-chosen stack targets at ETB (issue #2351).
    // Slot indexing for ParentTargetSlot happens in `effect_object_targets`;
    // `effects::resolved_effect_object_ids` binds the slot through the live
    // slot authority instead.
    //
    // CR 400.7 + CR 603.7c: delayed-reference riders use their keyed creation
    // pins. Announcement pins govern independent declarations, not inherited
    // riders: CR 400.7j lets a later instruction find a card the same effect
    // moved to a public zone. Such a rider must not be rejected merely because
    // the original announcement pin names its pre-move incarnation.
    //
    // ORDERING IS LOAD-BEARING: at this line `ability.targets` is non-empty, so
    // the `is_empty()` fallbacks above have ALREADY been passed and returning an
    // empty vec here cannot re-bind the referent to `ability.source_id`. Do not
    // hoist this guard above them. The `matches!` admits only
    // `ParentTarget | StackSpell`, never `ParentTargetSlot` (that is the
    // separate branch below), so the returned vector is never consumed
    // positionally from here and the slot renumbering hazard does not arise.
    if !ability.targets.is_empty()
        && matches!(
            target_filter,
            TargetFilter::ParentTarget | TargetFilter::StackSpell
        )
    {
        return ability.live_object_targets(state);
    }
    // CR 608.2c: ParentTargetSlot needs the accumulated targets from the slot
    // base (`parent_slot_base`), not just the current ability's targets. During
    // normal resolution the root stack entry has already been popped and is
    // exposed through `resolving_stack_entry`; the live stack lookup covers
    // target resolution before the entry is popped.
    if matches!(target_filter, TargetFilter::ParentTargetSlot { .. }) {
        return super::ability_utils::declared_targets_in_chain(parent_slot_base(state, ability));
    }
    // CR 601.2c + CR 608.2b: Pre-selected targets take precedence over
    // event-context resolution when the player chose targets at activation/
    // trigger placement. Per-opponent fanout stores `[Player, Object, …]`
    // pairs — only the object slots must satisfy the resolving filter
    // (Haytham Kenway exile). Without this ordering, a StackSpell filter on
    // an ETB trigger would bind to the ZoneChanged source (issue #2351).
    if !ability.targets.is_empty() && chosen_targets_satisfy_filter(state, ability, target_filter) {
        return ability.targets.clone();
    }
    if let Some(target) = resolve_event_context_target(state, target_filter, ability.source_id) {
        return vec![target];
    }
    ability.targets.clone()
}

/// CR 608.2c + CR 601.2c + CR 115.6: the referent(s) the parent's resolution chain SELECTED,
/// for an ability that can no longer rely on `resolve_ability_chain`'s parent-target
/// propagation (`ability_utils::build_resolved_from_def_with_targets` gives only the ROOT its
/// targets; sub-abilities start empty on purpose).
///
/// Tiers, in order:
///   1. `context.forwarded_result_context` — a forward-result producer is the most recent
///      antecedent. `Some([])` there is a real zero-result and must not fall through.
///   2. CR 608.2b: an illegally emptied announcement remains authoritative;
///      otherwise this node's propagated binding at a coin boundary applies.
///      Independently declared outcomes cannot publish into siblings.
///   3. The ordinary resolving-root lexical chain, excluding coin outcomes.
///   4. The node's OWN propagated `targets` when no declaration supplied a referent.
///      Optional empty declarations remain `Some([])` (CR 115.6).
///
/// Returns `None` when the chain names NO referent at all. That is a distinct fact from
/// tier 4's `Some(vec![])`, and the two callers answer it differently:
///   * `effects::delayed_trigger::parent_target_snapshot` falls back to the creation event's
///     `TriggeringSource` (CR 603.7c — "exile it at end of turn" on a slotless dies trigger).
///   * `effects::bind_detached_continuation_to_parent` does NOT: a `ParentTarget` anaphor in a
///     prevention rider names the parent's CHOSEN target, and if nothing was chosen the anaphor
///     has no referent (CR 608.2b — "if part of the effect requires information about an
///     illegal target, it fails to determine any such information"). Binding the creation
///     event's source there would apply a different rule to a clause that does not invoke it.
pub(crate) fn parent_chain_referents(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<Vec<TargetRef>> {
    if let Some(context) = &ability.context.forwarded_result_context {
        return Some(context.targets.clone());
    }
    // CR 608.2b: carried absence precedes lexical/root fallback. Forwarded
    // results above remain the newer antecedent, including a completed empty one.
    if ability.has_authoritative_empty_binding() {
        return Some(Vec::new());
    }
    let root = resolving_root_ability(state, ability);
    if super::triggers::any_reachable_link(root, &|node| node.coin_branches.is_some())
        && (!ability.targets.is_empty()
            || ability.multi_target.is_some()
            || ability.optional_targeting)
    {
        return Some(ability.targets.clone());
    }
    let root_chain = parent_chain_targets_from_root(state, ability);
    if !root_chain.is_empty() {
        return Some(root_chain);
    }
    if !ability.targets.is_empty() {
        return Some(ability.targets.clone());
    }
    if super::ability_utils::lexical_parent_chain_referents(root).is_some()
        && chain_declares_chooseable_target_slots(root)
    {
        return Some(Vec::new());
    }
    None
}

/// True when any link of the chain declares a target slot whose selection may
/// legally be empty: a `multi_target` bound ("any number of target ...") or
/// `optional_targeting` ("up to one target ..."). CR 115.6 permits zero
/// targets; CR 603.3d governs the target choice for triggered abilities. Used
/// by [`parent_chain_referents`] to distinguish "slots were declared but zero
/// were chosen" (referent = empty set) from "no slots exist at all".
fn chain_declares_chooseable_target_slots(ability: &ResolvedAbility) -> bool {
    ability.multi_target.is_some()
        || ability.optional_targeting
        || ability
            .child_links()
            .any(|(_, child)| chain_declares_chooseable_target_slots(child))
}

/// CR 608.2c: Every declared target of the resolving chain, in slot order, for chain-wide readers.
pub(crate) fn parent_chain_targets_from_root(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Vec<TargetRef> {
    super::ability_utils::lexical_parent_chain_referents(resolving_root_ability(state, ability))
        .unwrap_or_default()
}

/// CR 608.2c: The root `ResolvedAbility` of the currently-resolving stack
/// entry that `ability` belongs to (falling back to `ability` itself when no
/// matching entry is found — e.g. hand-built test abilities resolved outside
/// the stack). Single authority for the root-entry lookup shared by
/// [`parent_chain_targets_from_root`] and the delayed-trigger creation
/// snapshot (`effects::delayed_trigger`).
pub(crate) fn resolving_root_ability<'a>(
    state: &'a GameState,
    ability: &'a ResolvedAbility,
) -> &'a ResolvedAbility {
    resolution_carrier_entry(state, ability)
        .or_else(|| {
            state
                .stack
                .iter()
                .find(|entry| entry_carries_ability(entry, ability))
        })
        .and_then(StackEntry::ability)
        .unwrap_or(ability)
}

/// CR 700.2 + CR 700.2c + CR 608.2c: the node a `ParentTargetSlot` index counts from — the root of
/// the mode now resolving (the parser numbers slots within one mode's text), else the chain root.
fn parent_slot_base<'a>(state: &'a GameState, ability: &'a ResolvedAbility) -> &'a ResolvedAbility {
    let root = resolving_root_ability(state, ability);
    // CR 608.2c: a selected outcome carries its lexical base explicitly.
    // The carrier remains unpruned, preserving the outer CR 608.2b offset.
    if let Some(base) = ability
        .context
        .coin_branch_slot_base
        .as_deref()
        .and_then(|path| super::ability_utils::node_at(root, path))
    {
        return base;
    }
    // `resolving_modal_instruction` outlives its resolution, so it names a mode only of the carrier's chain.
    let Some(ordinal) = state
        .resolving_modal_instruction
        .filter(|_| resolution_carrier_entry(state, ability).is_some())
    else {
        return root;
    };
    std::iter::successors(Some(root), |node| node.sub_ability.as_deref())
        .find(|node| node.modal_instruction_ordinal == Some(ordinal))
        .unwrap_or(root)
}

/// Whether `entry` is the stack entry `ability` (a node of its chain) belongs to.
fn entry_carries_ability(entry: &StackEntry, ability: &ResolvedAbility) -> bool {
    entry.id == ability.source_id || entry.source_id == ability.source_id
}

/// The resolution carrier (`resolving_stack_entry`) when `ability` belongs to it.
pub(crate) fn resolution_carrier_entry<'a>(
    state: &'a GameState,
    ability: &ResolvedAbility,
) -> Option<&'a StackEntry> {
    state
        .resolving_stack_entry
        .as_ref()
        .filter(|entry| entry_carries_ability(entry, ability))
}

/// CR 608.2c: the root of the resolution that is reading `set_id` through its own chain rung —
/// `Some` only while `set_id` is this resolution's `chain_tracked_set_id` and `reader` belongs to
/// the resolution carrier. Strict: no stack search, no fallback to `reader` (unlike
/// `resolving_root_ability`).
///
/// Chain ids are allocated fresh from the monotone `next_tracked_set_id` during the current
/// resolution, and the chain is reset at depth 0, at each mode boundary and at each repeat
/// iteration. An id carried into the resolution (a delayed bound id, a cost-exile id, a concrete
/// id a writer stamped into a filter) was allocated earlier, so it never equals the chain id.
/// `chain_tracked_set_id` is stale after a resolution ends; the carrier conjunct excludes every
/// reader outside that resolution.
pub(crate) fn chain_rung_root<'a>(
    state: &'a GameState,
    set_id: TrackedSetId,
    reader: &ResolvedAbility,
) -> Option<&'a ResolvedAbility> {
    (state.chain_tracked_set_id == Some(set_id))
        .then(|| resolution_carrier_entry(state, reader))
        .flatten()
        .and_then(StackEntry::ability)
}

/// CR 608.2b: the declared-slot illegality stamp for `ability`'s resolution,
/// read from the resolution carrier's root. Empty when no carrier carries
/// the ability — mirroring the live slot authority's fail-open read — so
/// suspension capture and live resolution can never disagree on the stamp.
pub(crate) fn carrier_illegal_slots(state: &GameState, ability: &ResolvedAbility) -> Vec<usize> {
    resolution_carrier_entry(state, ability)
        .and_then(StackEntry::ability)
        .map(|root| root.illegal_target_slots.clone())
        .unwrap_or_default()
}

/// CR 608.2c + CR 608.2b + CR 400.7: the slot context a suspension frame
/// parks for a node that leaves the stack. The ONLY capture authority — every
/// die-roll suspension captures through here, so capture and resume can never
/// disagree on numbering:
///
/// - `declared_targets` / `declared_pins`: the (target, pin) entries counted
///   from the slot base ([`parent_slot_base`]), via
///   [`super::ability_utils::declared_target_entries_in_chain`]. Each entry
///   carries its OWN occurrence pin, so repeated IDs keep distinct pins
///   (first-match lookup would collapse them), and mixed player/object slots
///   stay aligned (players pin `None`).
/// - `declared_ahead`: the base's offset in root numbering
///   ([`super::ability_utils::declared_slots_ahead_of`]), so resume judges
///   the root-numbered illegality stamp at `ahead + index`, exactly like
///   [`resolve_live_parent_slot_from_root`].
/// - `local_pins`: the node's own positional pins, aligned with its announced
///   targets, for the local fallback and for occurrence-aware parked reads.
/// - `keyed_target_incarnations`: the node's keyed delayed-referent pins
///   (`ResolvedAbility::target_incarnations`), so resume applies the same
///   eligibility guard the live slot authority would.
/// - `declared_player`: the live [`super::filter::declared_target_player`]
///   verdict, captured separately from the indexed-slot context. The slot
///   list above is mode-relative by construction (the parser numbers slots
///   within one mode), but the declared-player fallback searches the whole
///   resolving root — an earlier mode's player is invisible to the captured
///   list, so resume must not re-derive the verdict from it.
pub(crate) struct ParkedSlotCapture {
    pub declared_targets: Vec<TargetRef>,
    pub declared_pins: Vec<Option<ObjectIncarnationRef>>,
    pub declared_ahead: usize,
    pub local_pins: Vec<Option<ObjectIncarnationRef>>,
    pub keyed_target_incarnations: Vec<ObjectIncarnationRef>,
    pub declared_player: super::filter::DeclaredPlayerTarget,
    pub declared_players: Vec<(ChosenGroupId, PlayerId)>,
}

/// Capture the slot context for `ability` suspending mid-resolution. With no
/// carrier (an already-detached node) the base is the node itself and the
/// offset is zero — the same degenerate shape the live authority reads.
pub(crate) fn capture_parked_slot_context(
    state: &GameState,
    ability: &ResolvedAbility,
) -> ParkedSlotCapture {
    let root = resolving_root_ability(state, ability);
    let base = parent_slot_base(state, ability);
    let (declared_targets, declared_pins): (Vec<_>, Vec<_>) =
        super::ability_utils::declared_target_entries_in_chain(base)
            .into_iter()
            .map(|entry| (entry.target, entry.pin))
            .unzip();
    ParkedSlotCapture {
        declared_targets,
        declared_pins,
        declared_ahead: super::ability_utils::declared_slots_ahead_of(root, base),
        local_pins: ability.aligned_target_pins(),
        keyed_target_incarnations: ability.target_incarnations.clone(),
        // CR 608.2c: a resumed instruction reads the same player it would
        // have read without the pause — capture the live verdict itself,
        // not the inputs to re-derive it from a mode-relative list.
        declared_player: super::filter::declared_target_player(state, Some(ability)),
        declared_players: live_declared_players(state, ability),
    }
}

/// CR 608.2c: the declared triple of a slot capture, as the parked frames
/// carry it. Only the declared list needs the payload's presence bit — the
/// local pins, keyed incarnations, and player verdict travel as independent
/// frame fields with their own empty-meaningful semantics.
impl From<&ParkedSlotCapture> for CapturedDeclarationPayload {
    fn from(captured: &ParkedSlotCapture) -> Self {
        CapturedDeclarationPayload {
            targets: captured.declared_targets.clone(),
            target_pins: captured.declared_pins.clone(),
            ahead: captured.declared_ahead,
            declared_players: captured.declared_players.clone(),
        }
    }
}

/// CR 608.2c: The DECLARED target of slot `index`, counted from `parent_slot_base`,
/// with no legality or pin check. `None` when the index is out of range. Only
/// for reading the chain's declared shape (the dual-fighter recovery in
/// `effects::fight`); a consumer that AFFECTS or MATCHES the referent must use
/// [`resolve_live_parent_slot_from_root`].
pub(crate) fn resolve_parent_slot_from_root(
    state: &GameState,
    ability: &ResolvedAbility,
    index: usize,
) -> Option<TargetRef> {
    super::ability_utils::declared_targets_in_chain(parent_slot_base(state, ability))
        .into_iter()
        .nth(index)
}

/// CR 608.2c + CR 608.2b + CR 400.7 + CR 603.7c: Resolve the declared slot
/// `index`, counted from `parent_slot_base`, then drop it when
/// - its target failed the legality check made as the chain began to resolve
///   (CR 608.2b: "Illegal targets, if any, won't be affected by parts of a
///   resolving spell's effect for which they're illegal"), read from the
///   resolution carrier's `illegal_target_slots` stamp; or
/// - it names an object whose captured pin has gone stale (the referent left
///   its zone and returned as a new object).
///
/// The stamp is read only from the resolution carrier: a stack entry cloned
/// from a stamped carrier (a spell copying itself, CR 707.10) has made no
/// legality check of its own yet. Indexing happens BEFORE either check, so
/// dropping a referent never renumbers a later slot. A legal player slot
/// passes through unchanged.
///
/// This is the single authority every consumer that AFFECTS or MATCHES a slot
/// referent routes through: transient grants, damage recipients, counter
/// recipients, required defenders, prevention sources, attach operands and
/// token hosts, gained-control objects, fighters, player slots (including
/// `effects::resolve_player_for_context_ref`), slot conditions, filter
/// matching, and every effect subject resolved by
/// `effects::resolved_effect_object_ids`. Callers that still read
/// `resolved_targets`' return for a `ParentTargetSlot` filter
/// (first object or whole list) bypass it: destroy, bounce, sacrifice, counter,
/// put-on-top-or-bottom, exchange control, pair with, change targets, the
/// damage-replacement filters, gain control's give, and the
/// `ObjectsShareQuality` / `TargetSharesNameWithOtherExiledThisWay`
/// conditions; so does `put_on_top`'s positional read, whose declared list
/// also feeds its stale-source guard.
pub(crate) fn resolve_live_parent_slot_from_root(
    state: &GameState,
    ability: &ResolvedAbility,
    index: usize,
) -> Option<TargetRef> {
    resolve_live_parent_slot_entry_from_root(state, ability, index).map(|entry| entry.target)
}

/// CR 608.2c + CR 608.2b + CR 400.7: [`resolve_live_parent_slot_from_root`]
/// with the selected occurrence's announced pin — the entry carries the
/// declaring node's `target_pin_at` pin, so repeated identifiers keep their
/// own pins. Same legality and staleness checks; the target-only sibling
/// delegates here so the authority stays single.
pub(crate) fn resolve_live_parent_slot_entry_from_root(
    state: &GameState,
    ability: &ResolvedAbility,
    index: usize,
) -> Option<super::ability_utils::DeclaredTargetEntry> {
    let illegal_at_resolution = resolution_carrier_entry(state, ability)
        .and_then(StackEntry::ability)
        .is_some_and(|root| {
            let base = parent_slot_base(state, ability);
            // CR 608.2b: illegal targets won't be affected by parts of the effect for which they're illegal.
            // The stamp, this offset and the slot reader all count declared
            // slots (`declared_targets_in_chain` numbering), so an inheriting
            // rider's carried snapshot never shifts a later slot.
            let ahead = super::ability_utils::declared_slots_ahead_of(root, base);
            root.illegal_target_slots.contains(&(ahead + index))
        });
    if illegal_at_resolution {
        return None;
    }
    super::ability_utils::declared_target_entries_in_chain(parent_slot_base(state, ability))
        .into_iter()
        .nth(index)
        .filter(|entry| match &entry.target {
            TargetRef::Object(id) => ability.target_pin_is_current(*id, state),
            TargetRef::Player(_) => true,
        })
}

/// CR 608.2c + CR 608.2b: the instruction-time read of the player announced by the clause
/// tagged `declares_chosen_group == Some(group)`, else the player the creating chain carried
/// (`carried_declared_player`). `None` when no player was announced,
/// when that target was illegal as the chain began to resolve (`illegal_target_slots`), or when
/// the player has left the game (CR 800.4a): an illegal target is not affected and "any part of
/// the effect that requires that information won't happen". An independently announced object
/// ("target land that player controls") is checked before the stamp exists (CR 608.2 runs
/// 608.2a/b first) and so still reads the announced player.
pub(crate) fn resolve_live_declared_player(
    state: &GameState,
    ability: &ResolvedAbility,
    group: crate::types::ability::ChosenGroupId,
) -> Option<PlayerId> {
    let root = resolving_root_ability(state, ability);
    // A group the root declares is local even when it announced no player.
    let Some(local) = super::ability_utils::declared_group_player_slot(root, group) else {
        return carried_declared_player(state, root, group);
    };
    let (slot, player) = local?;
    let illegal = resolution_carrier_entry(state, ability)
        .and_then(StackEntry::ability)
        .is_some_and(|root| root.illegal_target_slots.contains(&slot));
    (!illegal && super::players::is_alive(state, player)).then_some(player)
}

/// CR 608.2b: whether the announced target that named `ability`'s `scoped_player`
/// (`scoped_player_target_slot`) was illegal as the resolution began. Reads the
/// verdict the resolution carrier already holds for that declared slot.
pub(crate) fn scoped_player_target_is_illegal(
    state: &GameState,
    ability: &ResolvedAbility,
) -> bool {
    ability.scoped_player_target_slot.is_some_and(|slot| {
        resolution_carrier_entry(state, ability)
            .and_then(StackEntry::ability)
            .is_some_and(|root| root.illegal_target_slots.contains(&slot))
    })
}

/// CR 608.2c + CR 608.2b + CR 800.4a: read the local group's announced players
/// from the resolving root, omitting illegal targets and players who left the game.
pub(crate) fn live_declared_group_players(
    state: &GameState,
    ability: &ResolvedAbility,
    group: crate::types::ability::ChosenGroupId,
) -> Vec<PlayerId> {
    let root = resolving_root_ability(state, ability);
    let illegal_slots = resolution_carrier_entry(state, ability)
        .and_then(StackEntry::ability)
        .map_or(&[][..], |root| root.illegal_target_slots.as_slice());
    super::ability_utils::declared_group_player_slots(root, group)
        .into_iter()
        .flatten()
        .filter_map(|(slot, player)| {
            (!illegal_slots.contains(&slot) && super::players::is_alive(state, player))
                .then_some(player)
        })
        .collect()
}

/// CR 603.7a + CR 800.4: the player the creating chain announced for `group`, carried on the
/// delayed payload `root`, while that player is in the game. Takes the root itself because a
/// payload that is not yet on the stack has no stack root to find by source.
pub(crate) fn carried_declared_player(
    state: &GameState,
    root: &ResolvedAbility,
    group: crate::types::ability::ChosenGroupId,
) -> Option<PlayerId> {
    root.context
        .outer_declared_players
        .iter()
        .find_map(|&(carried, player)| (carried == group).then_some(player))
        .filter(|&player| super::players::is_alive(state, player))
}

/// CR 603.7a + CR 608.2c: every declared group the creating `ability` can name, with its player
/// as `resolve_live_declared_player` reads it now: the groups its root declares and the groups
/// it carries from an earlier delayed creation. A group that names no one is omitted.
pub(crate) fn live_declared_players(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Vec<(crate::types::ability::ChosenGroupId, PlayerId)> {
    let root = resolving_root_ability(state, ability);
    let mut groups = super::ability_utils::declared_groups_in_chain(root);
    for &(group, _) in &root.context.outer_declared_players {
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    groups
        .into_iter()
        .filter_map(|group| Some((group, resolve_live_declared_player(state, ability, group)?)))
        .collect()
}

/// CR 608.2b: whether `ability` is the resolving stack entry or a node of it.
pub(crate) fn resolves_on_stack(state: &GameState, ability: &ResolvedAbility) -> bool {
    resolution_carrier_entry(state, ability).is_some()
}

/// CR 601.2c + CR 608.2b: one position of a declared-target view supplied to a
/// legality evaluation (target announcement, CR 608.2b validation, CR 115.7 /
/// CR 707.10c retargeting). The two shapes keep an elected choice distinct from
/// an announced target, so an unchanged announced reference is never rebound to
/// a later object that reuses its storage id (CR 400.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclaredSlotBinding {
    /// A target already announced for this slot, with the pin its declaring
    /// node recorded. A missing pin answers nothing.
    Announced {
        target: TargetRef,
        pin: Option<crate::types::identifiers::ObjectIncarnationRef>,
    },
    /// A target being chosen in this very choice — the live object, by
    /// definition current (CR 601.2c).
    Elected(TargetRef),
}

/// CR 601.2c + CR 400.7: the object a declared-slot referent names on the
/// resolution path, with the announcement pin that identifies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SlotReferent {
    pub(crate) id: ObjectId,
    pub(crate) pin: crate::types::identifiers::ObjectIncarnationRef,
}

/// CR 608.2c + CR 608.2b + CR 400.7: the object declared for slot `slot`
/// (counted from `parent_slot_base`, the `declared_targets_in_chain`
/// numbering) of the resolving chain `ability` belongs to, with the pin its
/// DECLARING node recorded.
///
/// `None` when:
/// - no stack entry carries `ability` — there is no chain to count from, and
///   the node's own slots must never stand in for the chain's;
/// - the slot failed the CR 608.2b legality check made as the chain began to
///   resolve (an illegal target supplies no information), or that check did
///   not judge it (an unjudged `PassThrough` occurrence supplies none either);
/// - the slot holds a player, or is out of range;
/// - the declaring node recorded no pin (a missing pin is never recovered from
///   the live row).
pub(crate) fn declared_slot_referent(
    state: &GameState,
    ability: &ResolvedAbility,
    slot: usize,
) -> Option<SlotReferent> {
    let carried = resolution_carrier_entry(state, ability).is_some()
        || state
            .stack
            .iter()
            .any(|entry| entry_carries_ability(entry, ability));
    if !carried {
        return None;
    }
    let illegal_at_resolution = resolution_carrier_entry(state, ability)
        .and_then(StackEntry::ability)
        .is_some_and(|root| {
            let base = parent_slot_base(state, ability);
            let ahead = super::ability_utils::declared_slots_ahead_of(root, base);
            // CR 608.2b: an illegal slot, or one the check did not judge
            // (`PassThrough`), supplies no information.
            root.illegal_target_slots.contains(&(ahead + slot))
                || root.unjudged_target_slots.contains(&(ahead + slot))
        });
    if illegal_at_resolution {
        return None;
    }
    let entry =
        super::ability_utils::declared_target_entries_in_chain(parent_slot_base(state, ability))
            .into_iter()
            .nth(slot)?;
    let TargetRef::Object(id) = entry.target else {
        return None;
    };
    Some(SlotReferent {
        id,
        pin: entry.pin?,
    })
}

pub(crate) fn is_pure_event_context_filter(target_filter: &TargetFilter) -> bool {
    matches!(
        target_filter,
        TargetFilter::TriggeringSpellController
            | TargetFilter::TriggeringSpellOwner
            | TargetFilter::TriggeringPlayer
            | TargetFilter::TriggeringSource
            | TargetFilter::EventTarget
            | TargetFilter::DefendingPlayer { .. }
            | TargetFilter::AttachedTo
            | TargetFilter::ParentTargetController
            | TargetFilter::ParentTargetOwner
            | TargetFilter::PostReplacementSourceController
            | TargetFilter::PostReplacementDamageTarget
            | TargetFilter::PostReplacementDamageTargetOwner
            // CR 201.5a + CR 115.10a: resolved from its bound id, never chosen.
            | TargetFilter::SpecificObject { .. }
            // CR 201.5a + CR 115.10a: resolved from the granter stamp, never chosen.
            | TargetFilter::GrantingObject { .. }
    )
}

/// True when every object target (or every target if there are no object
/// targets) satisfies the resolving filter. Player targets in per-opponent
/// fanout pairs are ignored for Typed filters.
fn chosen_targets_satisfy_filter(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
) -> bool {
    let object_targets: Vec<&TargetRef> = ability
        .targets
        .iter()
        .filter(|t| matches!(t, TargetRef::Object(_)))
        .collect();
    let candidates = if object_targets.is_empty() {
        ability.targets.iter().collect::<Vec<_>>()
    } else {
        object_targets
    };
    !candidates.is_empty()
        && candidates
            .iter()
            .all(|target| target_ref_matches_resolved_filter(state, ability, target_filter, target))
}

fn target_ref_matches_resolved_filter(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    target: &TargetRef,
) -> bool {
    let ctx = super::filter::FilterContext::from_ability(ability);
    let target_filter = super::ability_utils::per_object_target_filter(ability, target_filter);
    target_ref_matches_resolved_filter_with_context(state, &target_filter, target, &ctx)
}

fn target_ref_matches_resolved_filter_with_context(
    state: &GameState,
    target_filter: &TargetFilter,
    target: &TargetRef,
    ctx: &super::filter::FilterContext<'_>,
) -> bool {
    match target {
        TargetRef::Object(id) if state.stack.iter().any(|entry| entry.id == *id) => {
            super::filter::matches_stack_target_filter(state, *id, target_filter, ctx)
        }
        // CR 109.5 + CR 108.4 + CR 108.4a + CR 400.3: RE-VALIDATION must use the same
        // ownership semantics as enumeration, or a target that was legal when chosen
        // becomes illegal when the spell resolves. Unlike the battlefield scans in
        // this file, an explicit target can live in ANY zone, so the zone is read off
        // the object rather than assumed — `matches_target_filter_for_zone` then
        // owner-scopes hand/library/graveyard and leaves battlefield and exile on
        // controller matching, exactly as `add_zone_targets` does at selection time.
        // Keeping the two seams on one authority is the point: while enumeration was
        // owner-scoped and this check was not, a card in its owner's graveyard with a
        // stale controller could be selected and then fizzle on resolution.
        TargetRef::Object(id) => match state.objects.get(id) {
            Some(obj) => super::filter::matches_target_filter_for_zone(
                state,
                *id,
                obj.zone,
                target_filter,
                ctx,
            ),
            None => false,
        },
        TargetRef::Player(player) => super::filter::player_matches_target_filter_in_context(
            state,
            target_filter,
            *player,
            ctx,
        ),
    }
}

/// Resolve a `TargetFilter` to object ids for effects that operate over every
/// object in the resolved set rather than a single target slot.
pub(crate) fn resolved_object_ids_for_filter(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> Vec<ObjectId> {
    let ctx = super::filter::FilterContext::from_ability(ability);
    resolved_object_ids_for_filter_with_context(state, ability, filter, &ctx)
}

/// CR 400.7 + CR 113.7a: the exact incarnation of the ability's source it was
/// created from — the trigger's observed source, else the incarnation an
/// activated ability captured, else (a spell) the current object.
fn captured_source_ref(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<ObjectIncarnationRef> {
    match &ability.trigger_source {
        Some(source) => Some(source.identity.reference),
        None => ability.source_ref(state),
    }
}

/// What the source's attachment relationship provably says about the object
/// its "enchanted/equipped X" names ([`source_attachment_host_provenance`]).
pub(crate) enum HostProvenance {
    /// The host, live on the battlefield as the very object the source is, or
    /// was as it left, attached to.
    Live(ObjectIncarnationRef),
    /// CR 608.2h: the source has left the battlefield, and so has the host it
    /// was last attached to; `record` indexes that host's departure in
    /// `zone_changes_this_turn`, its last known information.
    Departed { host: ObjectId, record: usize },
    /// No provable host.
    Unknown,
}

impl HostProvenance {
    fn live(self) -> Option<ObjectIncarnationRef> {
        match self {
            HostProvenance::Live(host) => Some(host),
            HostProvenance::Departed { .. } | HostProvenance::Unknown => None,
        }
    }
}

/// CR 303.4b + CR 303.4m + CR 301.5a + CR 301.5f + CR 400.7 + CR 608.2h: the
/// single authority for which object the source's "enchanted/equipped X"
/// names. The host is admitted only when it is provably the very object the
/// source is, or was, attached to; anything else is `Unknown` and the
/// instruction does nothing (fail closed).
///
/// - The captured source incarnation is on the battlefield: the battlefield
///   object its own live attachment edge points at. Either end leaving the
///   battlefield severs that edge (`zones::sever_battlefield_attachment_graph_on_exit`),
///   so an edge that still names a battlefield object was made to that object,
///   never to an earlier incarnation under the same storage id; transforming
///   or turning either object face up or down leaves it untouched. A live
///   source attached to nothing names nothing: CR 608.2h, its current
///   information governs.
/// - The captured source incarnation has left the battlefield: CR 608.2h, the
///   source's own information is its last known information, so its exact
///   departure record says what it was attached to. The named host is `Live`
///   while it has had no zone change since that departure — then its current
///   incarnation is the one the source was attached to. When the host left
///   later, its first departure after the source's is the host's last known
///   information (`Departed`). When an Aura left attached to nothing
///   because the host left first (CR 704.5m), the host is the latest
///   battlefield departure whose attachment snapshot lists this exact source
///   incarnation (CR 400.7: a record without an incarnation never matches).
///   Any other source that left attached to nothing names nothing: an
///   Equipment stays on the battlefield after its creature leaves
///   (CR 704.5n), so its last known information is "attached to nothing".
///   An explicit attachment to a player names no object.
pub(crate) fn source_attachment_host_provenance(
    state: &GameState,
    ability: &ResolvedAbility,
) -> HostProvenance {
    let Some(source) = captured_source_ref(state, ability) else {
        return HostProvenance::Unknown;
    };
    let live_source = state.objects.get(&source.object_id).filter(|object| {
        object.zone == Zone::Battlefield && ObjectIncarnationRef::from_object(object) == source
    });
    if let Some(object) = live_source {
        return object
            .attached_to
            .and_then(|target| target.as_object())
            .and_then(|host| live_battlefield_object(state, host))
            .map_or(HostProvenance::Unknown, HostProvenance::Live);
    }
    let records = &state.zone_changes_this_turn;
    let Some(departure) = records.iter().rposition(|record| {
        record.object_id == source.object_id
            && record.from_zone == Some(Zone::Battlefield)
            && record
                .trigger_source_context()
                .is_some_and(|context| context.identity.reference == source)
    }) else {
        return HostProvenance::Unknown;
    };
    let source_departure = &records[departure];
    if let Some(attached) = source_departure.attached_to {
        let Some(host) = attached.as_object() else {
            return HostProvenance::Unknown;
        };
        match records
            .iter()
            .enumerate()
            .skip(departure + 1)
            .find(|(_, record)| record.object_id == host)
        {
            None => {
                if let Some(live) = live_battlefield_object(state, host) {
                    return HostProvenance::Live(live);
                }
            }
            Some((record, change)) if change.from_zone == Some(Zone::Battlefield) => {
                return HostProvenance::Departed { host, record };
            }
            Some(_) => return HostProvenance::Unknown,
        }
    } else if !source_departure
        .subtypes
        .iter()
        .any(|subtype| subtype == "Aura")
    {
        // CR 301.5c + CR 704.5n + CR 608.2h: an Equipment whose creature left
        // stays on the battlefield unattached, so when it leaves attached to
        // nothing its last known information names no host. Only an Aura
        // (CR 704.5m) leaves because its host left first; a bestowed Aura that
        // became unattached stopped being an Aura (CR 702.103f).
        return HostProvenance::Unknown;
    }
    // The host left first (or in the same event) with the source still
    // attached: its departure snapshot lists the exact source incarnation.
    records
        .iter()
        .rposition(|record| {
            record.from_zone == Some(Zone::Battlefield)
                && record
                    .attachments
                    .iter()
                    .any(|attachment| attachment.identity == Some(source))
        })
        .map_or(HostProvenance::Unknown, |record| HostProvenance::Departed {
            host: records[record].object_id,
            record,
        })
}

fn live_battlefield_object(state: &GameState, id: ObjectId) -> Option<ObjectIncarnationRef> {
    state
        .objects
        .get(&id)
        .filter(|object| object.zone == Zone::Battlefield)
        .map(ObjectIncarnationRef::from_object)
}

/// The live host [`source_attachment_host_provenance`] proves, if any.
pub(crate) fn source_attachment_host(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<ObjectIncarnationRef> {
    source_attachment_host_provenance(state, ability).live()
}

/// CR 301.5a + CR 301.5f + CR 303.4b + CR 115.10a: an untargeted "equipped
/// creature" / "enchanted creature" recipient of a resolution-timed instruction
/// is whatever the source is attached to as that instruction resolves. No target
/// slot was announced for it (`ability.targets` is empty), so the host is read
/// from the attachment relationship ([`source_attachment_host`]). Used by
/// [`bind_resolution_attachment_hosts`], by `counters::resolve_defined_or_targets`
/// and by `evaluate_condition`'s `TargetMatchesFilter`, so they can never
/// disagree about which object "it" is. `None` when this node does not name
/// such a recipient.
///
/// The object an instruction can act on: the provably live host, phased in
/// (CR 702.26b) and still meeting the recipient's other constraints
/// ("enchanted *creature*"). No provable host yields no object.
pub(crate) fn resolution_bound_attachment_hosts(
    state: &GameState,
    ability: &ResolvedAbility,
    recipient: &TargetFilter,
) -> Option<Vec<ObjectId>> {
    names_resolution_bound_host(ability, recipient).then(|| {
        source_attachment_host(state, ability)
            .filter(|host| live_host_meets_recipient(state, ability, recipient, host.object_id))
            .map(|host| vec![host.object_id])
            .unwrap_or_default()
    })
}

fn names_resolution_bound_host(ability: &ResolvedAbility, recipient: &TargetFilter) -> bool {
    ability.target_choice_timing == TargetChoiceTiming::Resolution
        && ability.targets.is_empty()
        && recipient.contains_source_attachment_host()
}

fn live_host_meets_recipient(
    state: &GameState,
    ability: &ResolvedAbility,
    recipient: &TargetFilter,
    host: ObjectId,
) -> bool {
    let ctx = super::filter::FilterContext::from_ability(ability);
    state
        .objects
        .get(&host)
        .is_some_and(|object| object.is_phased_in())
        && super::filter::matches_target_filter(
            state,
            host,
            &recipient.without_source_attachment_host(),
            &ctx,
        )
}

/// What [`bind_resolution_attachment_hosts`] found for a node as it begins to
/// resolve.
pub(crate) enum ResolutionHostBinding {
    /// The node names no resolution-bound "enchanted/equipped X" recipient.
    NotApplicable,
    /// The live host, bound (pinned to its incarnation) into the node's targets.
    Bound(Box<ResolvedAbility>),
    /// CR 115.10a + CR 303.4b + CR 301.5f + CR 400.7: the node names its
    /// source's host, but there is no host it can act on and no information to
    /// read — the source is attached to nothing, the phased-in host no longer
    /// meets the description, or nothing records what the source was attached
    /// to. The instruction does nothing, and neither does any instruction after it that
    /// reads the host, its controller or its owner; none may fall back to a
    /// filter scan ("any creature with an Aura attached") or to an object
    /// reusing a departed host's storage id.
    Absent,
    /// The node names its source's host and the game knows which object that
    /// is, but the instruction cannot act on it, so it does nothing, exactly as
    /// `Absent`. The snapshot is the host's information for the instructions
    /// after it that read only its controller or owner ("that land's
    /// controller", "its owner's library"):
    ///
    /// - CR 608.2h + CR 400.7: the source and the host it was last attached to
    ///   have both left the battlefield — the host's last known information,
    ///   pinned to the incarnation that left, so it names no current object.
    /// - CR 702.26b + CR 702.26d: the host is still on the battlefield but
    ///   phased out (treated as though it does not exist) — the live host's
    ///   current information, pinned to its current incarnation.
    ///
    /// CR 701.24c: a kept "shuffle ... into its owner's library" still shuffles
    /// that library although the head moved nothing.
    Unaffectable(Box<crate::types::ability::CostPaidObjectSnapshot>),
}

/// CR 115.10a + CR 608.2c: binds the host of a resolution-timed "enchanted /
/// equipped X" instruction ([`source_attachment_host`]) into the node's targets
/// as it begins to resolve, pinned to its exact incarnation, so its effect
/// handler, its conditions and the anaphors of the instructions after it ("It
/// deals damage to you equal to its power") all read the same object. The host
/// is affected, not targeted: it is bound after target legality was checked
/// (CR 608.2b) and raises no targeting event.
pub(crate) fn bind_resolution_attachment_hosts(
    state: &GameState,
    ability: &ResolvedAbility,
) -> ResolutionHostBinding {
    let Some(recipient) = ability
        .effect
        .target_filter()
        .filter(|recipient| names_resolution_bound_host(ability, recipient))
    else {
        return ResolutionHostBinding::NotApplicable;
    };
    match source_attachment_host_provenance(state, ability) {
        HostProvenance::Live(host)
            if live_host_meets_recipient(state, ability, recipient, host.object_id) =>
        {
            let mut bound = ability.clone();
            bound.replace_target_occurrences(vec![(TargetRef::Object(host.object_id), Some(host))]);
            ResolutionHostBinding::Bound(Box::new(bound))
        }
        // CR 702.26b + CR 702.26d + CR 608.2h: a phased-out host is still the
        // known host; phasing changes neither its zone nor its control, so its
        // current controller and owner are its last known ones.
        HostProvenance::Live(host) => state
            .objects
            .get(&host.object_id)
            .filter(|object| !object.is_phased_in())
            .map_or(ResolutionHostBinding::Absent, |object| {
                ResolutionHostBinding::Unaffectable(Box::new(
                    crate::types::ability::CostPaidObjectSnapshot::capture(
                        object,
                        object.snapshot_public_characteristics(),
                    ),
                ))
            }),
        HostProvenance::Unknown => ResolutionHostBinding::Absent,
        HostProvenance::Departed { host, record } => {
            let record = &state.zone_changes_this_turn[record];
            debug_assert_eq!(record.object_id, host, "a host departure names the host");
            ResolutionHostBinding::Unaffectable(Box::new(
                crate::types::ability::CostPaidObjectSnapshot::from_departure_record(record),
            ))
        }
    }
}

/// Resolve a filter with a caller-supplied semantic context. This preserves the
/// usual explicit-target-first behavior while allowing effects whose later text
/// is relative to an earlier chosen object to bind `recipient_id`.
pub(crate) fn resolved_object_ids_for_filter_with_context(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
    ctx: &super::filter::FilterContext<'_>,
) -> Vec<ObjectId> {
    match filter {
        // CR 400.7: self-reference resolves only to the exact source or its own
        // immediate recorded event successor; a blinked-and-returned source
        // (higher incarnation) finds nothing.
        // CR 201.5: an unstamped `GrantingObject` resolves to the exact current
        // ability source.
        TargetFilter::SelfRef => ability
            .self_ref_is_current(state)
            .then_some(ability.source_id)
            .into_iter()
            .collect(),
        TargetFilter::GrantingObject { bound } => match bound.or(ability.context.granting_object) {
            Some(granter) => granter.is_current(state).then_some(granter.object_id),
            None => ability
                .source_is_current(state)
                .then_some(ability.source_id),
        }
        .into_iter()
        .collect(),
        // CR 400.7 + CR 603.7c: mirror the `resolved_targets` pin check on the
        // untargeted-pool path (the second SelfRef chokepoint).
        TargetFilter::ParentTarget => object_targets(&ability.live_object_targets(state)).collect(),
        // CR 400.7 + CR 603.7c: `ParentTargetSlot`'s slot LIST is deliberately
        // NOT pin-filtered. Slot numbering is declared, not live:
        // `effects::effect_object_targets` indexes `ParentTargetSlot { index }`
        // straight into whatever slice it is handed (the single slot-indexing
        // authority, 22 call sites), so dropping a stale element anywhere
        // upstream would renumber every later slot. Only the SELECTED referent
        // is legality- and pin-checked, after indexing, by
        // `resolve_live_parent_slot_from_root`.
        //
        // THE STANDING CONSTRAINT FOR ALL 22 CALL SITES: never hand
        // `effect_object_targets` a pin-filtered slice when the filter may be
        // `ParentTargetSlot`. `sacrifice.rs` is the one guarded read that can
        // see one, and it passes the raw `ability.targets` for exactly that
        // reason.
        TargetFilter::ParentTargetSlot { index } => {
            resolve_live_parent_slot_from_root(state, ability, *index)
                .and_then(|target| target_ref_object(&target))
                .into_iter()
                .collect()
        }
        TargetFilter::LastCreated => state.last_created_token_ids.clone(),
        TargetFilter::LastRevealed => state.last_revealed_ids.clone(),
        TargetFilter::LastZoneChanged => state.last_zone_changed_ids.clone(),
        TargetFilter::TriggeringSource | TargetFilter::EventTarget | TargetFilter::AttachedTo => {
            // CR 400.7 + CR 608.2k: an event subject binds through the identity gate.
            if let Some(ids) = bound_event_referent(state, ability, filter) {
                return ids;
            }
            resolve_event_context_target(state, filter, ability.source_id)
                .and_then(|target| target_ref_object(&target))
                .into_iter()
                .collect()
        }
        TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. } => {
            let effective_filter = resolve_tracked_set_sentinel(state, filter.clone());
            // CR 731.3c (D2 enumeration form): the members, then the components
            // the reader finds under its D7 gate; the retain below is the same
            // predicate (`filter.rs`), read with the same reader.
            let target_ids: Vec<ObjectId> = match &effective_filter {
                TargetFilter::TrackedSet { id } => {
                    super::merge::tracked_set_found_objects(state, *id, ctx.ability, None)
                }
                TargetFilter::TrackedSetFiltered { id, caused_by, .. } => {
                    super::merge::tracked_set_found_objects(
                        state,
                        *id,
                        ctx.ability,
                        caused_by.as_ref(),
                    )
                }
                _ => state.battlefield.iter().copied().collect(),
            };
            // CR 607.2a: a tracked set can hold exile cards; a pile filter over it reads
            // direct `ExiledBySource` membership from the link store once for the scan, not
            // per candidate.
            super::filter::with_scan_linked_pile(state, &effective_filter, ctx, |scan_ctx| {
                target_ids
                    .into_iter()
                    .filter(|id| {
                        super::filter::matches_target_filter(
                            state,
                            *id,
                            &effective_filter,
                            scan_ctx,
                        )
                    })
                    .collect()
            })
        }
        TargetFilter::Any | TargetFilter::None | TargetFilter::Player => {
            object_targets(&ability.targets).collect()
        }
        _ => {
            let explicit_targets: Vec<ObjectId> = object_targets(&ability.targets)
                .filter(|id| {
                    target_ref_matches_resolved_filter_with_context(
                        state,
                        filter,
                        &TargetRef::Object(*id),
                        ctx,
                    )
                })
                .collect();
            if !explicit_targets.is_empty() {
                return explicit_targets;
            }

            state
                .battlefield
                .iter()
                .copied()
                .filter(|id| super::filter::matches_target_filter(state, *id, filter, ctx))
                .collect()
        }
    }
}

fn target_ref_object(target: &TargetRef) -> Option<ObjectId> {
    match target {
        TargetRef::Object(id) => Some(*id),
        TargetRef::Player(_) => None,
    }
}

pub(crate) fn object_targets(targets: &[TargetRef]) -> impl Iterator<Item = ObjectId> + '_ {
    targets.iter().filter_map(target_ref_object)
}

fn resolve_source_attached_to(
    state: &GameState,
    source_id: ObjectId,
) -> Option<crate::game::game_object::AttachTarget> {
    // CR 301.5c + CR 301.5f + CR 400.7: a source live on the battlefield answers
    // only from its current attachment, which may be none. Its history — its own
    // earlier departure (a blinked Equipment is a new object that returns
    // unattached) or a departed host's record (Equipment whose host left
    // "becomes unattached from that permanent but remains on the battlefield",
    // CR 704.5n) — never names what it's attached to now.
    if let Some(obj) = state
        .objects
        .get(&source_id)
        .filter(|obj| obj.zone == Zone::Battlefield)
    {
        return obj.attached_to;
    }
    if let Some(host) = state.objects.get(&source_id).and_then(|o| o.attached_to) {
        return Some(host);
    }
    // CR 113.7a + CR 608.2k: Last-known information when the source permanent has left the battlefield.
    if let Some(host) = state
        .zone_changes_this_turn
        .iter()
        .rev()
        .find(|r| r.object_id == source_id && r.from_zone == Some(Zone::Battlefield))
        .and_then(|r| r.attached_to)
    {
        return Some(host);
    }
    // CR 303.4c + CR 608.2h: when the host left first, the Aura's last-known
    // host is the departed object: it stays attached to "the object it was
    // attached to [that] no longer exists" until state-based actions put it into
    // the graveyard (CR 704.5m), and the host's departure record lists it. Only
    // a source that has itself left the battlefield (above) reads that history.
    state
        .zone_changes_this_turn
        .iter()
        .rev()
        .filter(|r| r.from_zone == Some(Zone::Battlefield))
        .find(|r| {
            r.attachments
                .iter()
                .any(|snapshot| snapshot.object_id == source_id)
        })
        .map(|r| crate::game::game_object::AttachTarget::Object(r.object_id))
}

/// CR 608.2h + CR 109.4 + CR 113.8: the controller of an event's referent —
/// "that permanent's controller" or "that spell or ability's controller".
///
/// - `BecomesTarget` names the stack object that targeted, recorded at
///   announcement ([`Targeter`]): an ability answers with the controller the
///   event recorded (CR 113.8); a spell answers with its current controller
///   while it is on the stack, else its controller as it last existed there
///   (CR 608.2h), else the recorded controller. A legacy event without a
///   targeter falls through to the object authority below.
/// - Every other event names an object, read through
///   `last_known_permanent_controller` (live on the battlefield, else as it
///   last existed there).
pub(crate) fn event_referent_controller(state: &GameState, event: &GameEvent) -> Option<PlayerId> {
    use crate::types::events::Targeter;
    if let GameEvent::BecomesTarget {
        source_id,
        source_controller,
        targeter: Some(targeter),
        ..
    } = event
    {
        return Some(match targeter {
            Targeter::Ability(_) => *source_controller,
            Targeter::Spell(announcement) => {
                announced_spell_controller(state, *source_id, *announcement)
                    .unwrap_or(*source_controller)
            }
        });
    }
    if let Some(player) = shared_event_source_controller(state, event) {
        return Some(player);
    }
    let id = extract_source_from_event(event)?;
    // CR 400.7 + CR 509.3a: a narrowed block firing carries the blocker
    // incarnation alongside its object id. Resolve only that exact object, so
    // a blink between the declaration and resolution cannot substitute the
    // returned object. Legacy events without metadata take the fallback below.
    if let Some((blocker_id, incarnation)) = blocker_incarnation_from_event(event) {
        return crate::game::ability_utils::incarnation_controller(state, blocker_id, incarnation);
    }
    // CR 400.7 + CR 608.2h: a tap event names the incarnation that became
    // tapped. If that permanent left and returned (a blink), the returned
    // permanent is a new object; "that permanent's controller" is the departed
    // one's controller as it last existed on the battlefield.
    //
    // CR 400.7 + CR 608.2h: a damage event names the incarnation that dealt
    // the damage, the same way (Curse of Hospitality: "that creature's
    // controller" after the damage dealer was blinked).
    if let GameEvent::PermanentTapped {
        incarnation: Some(incarnation),
        ..
    }
    | GameEvent::DamageDealt {
        source_incarnation: Some(incarnation),
        ..
    } = event
    {
        return crate::game::ability_utils::incarnation_controller(state, id, *incarnation)
            .or_else(|| crate::game::ability_utils::last_known_permanent_controller(state, id));
    }
    crate::game::ability_utils::last_known_permanent_controller(state, id)
}

/// CR 120.1 + CR 510.2: the referent controller of one simultaneous combat
/// damage event is the one player controlling every creature that dealt it
/// ("that opponent"). Mixed or empty batches have none. Every other event
/// returns `None` here and keeps the single-source path in
/// `event_referent_controller`, which has no arm for this event.
fn shared_event_source_controller(state: &GameState, event: &GameEvent) -> Option<PlayerId> {
    let GameEvent::CombatDamageDealtToPlayer {
        player_id,
        source_amounts,
        source_incarnations,
        ..
    } = event
    else {
        return None;
    };
    let controllers: Vec<Option<PlayerId>> = source_amounts
        .iter()
        .map(|&(source_id, amount)| {
            combat_damage_source_controller(
                state,
                *player_id,
                source_incarnations,
                source_id,
                amount,
            )
        })
        .collect();
    let first = (*controllers.first()?)?;
    controllers
        .iter()
        .all(|controller| *controller == Some(first))
        .then_some(first)
}

/// CR 510.2 + CR 603.10: the controller of a combat damage source as of the
/// damage event, read from the damage record snapshotted when the damage was
/// dealt; a later control change (Ray of Command) does not move "that
/// opponent". One source's legs to one player in one step (a redirected
/// blocker share plus trample excess) converge into one damage event once
/// their replacements settle (CR 510.2 + CR 120.4b), so the batch entry and
/// the record carry the same summed `amount`. The record is found through
/// `filter::damage_record_for_event`, the join the trigger matcher uses.
/// Without a record (a legacy event), the incarnation read, else last-known
/// information (CR 608.2h).
pub(crate) fn combat_damage_source_controller(
    state: &GameState,
    player_id: PlayerId,
    source_incarnations: &[crate::types::identifiers::ObjectIncarnationRef],
    source_id: ObjectId,
    amount: u32,
) -> Option<PlayerId> {
    let incarnation =
        crate::game::trigger_matchers::combat_source_incarnation(source_incarnations, source_id);
    crate::game::filter::damage_record_for_event(
        state,
        source_id,
        incarnation,
        &TargetRef::Player(player_id),
        amount,
        true,
    )
    .map(|record| record.source_controller)
    .or_else(|| {
        incarnation.and_then(|incarnation| {
            crate::game::ability_utils::incarnation_controller(state, source_id, incarnation)
        })
    })
    .or_else(|| crate::game::ability_utils::last_known_permanent_controller(state, source_id))
}

/// CR 509.1 + CR 603.2c: return the exact blocker referent when a narrowed
/// `BlockersDeclared` event contains one blocker identity and its declaration
/// incarnation. Legacy and synthetic events intentionally return `None`.
fn blocker_incarnation_from_event(event: &GameEvent) -> Option<(ObjectId, u64)> {
    let GameEvent::BlockersDeclared {
        assignments,
        blocker_incarnations,
    } = event
    else {
        return None;
    };
    let (first_index, (first_blocker, _)) = assignments.iter().enumerate().next()?;
    if assignments
        .iter()
        .all(|(blocker, _)| blocker == first_blocker)
    {
        blocker_incarnations
            .get(first_index)
            .copied()
            .flatten()
            .map(|incarnation| (*first_blocker, incarnation))
    } else {
        None
    }
}

/// CR 601.2c + CR 113.7a: whether `entry` can be the stack object a
/// `BecomesTarget` event names by `source_id` and `targeter`. A spell is exactly
/// the entry carrying that announcement; an ability is exactly the recorded
/// entry, or, while its activation is still being announced, an ability of that
/// source. An ability targeter is never a spell, even when its source is a spell
/// on the stack (Elder Deep-Fiend's cast trigger). A legacy event without a
/// targeter matches by id or source.
pub(crate) fn is_targeting_entry(
    state: &GameState,
    entry: &StackEntry,
    source_id: ObjectId,
    targeter: Option<crate::types::events::Targeter>,
) -> bool {
    use crate::types::events::Targeter;
    let id_matches = entry.id == source_id || entry.source_id == source_id;
    let is_spell = matches!(entry.kind, StackEntryKind::Spell { .. });
    match targeter {
        None => id_matches,
        Some(Targeter::Ability(ability)) => {
            !is_spell
                && ability
                    .stack_entry
                    .map_or(id_matches, |placed| entry.id == placed)
        }
        Some(Targeter::Spell(announcement)) => {
            is_spell
                && entry.id == source_id
                && state
                    .objects
                    .get(&entry.id)
                    .is_some_and(|obj| obj.spell_announcement == Some(announcement))
        }
    }
}

/// CR 109.4 + CR 608.2h: the controller of the spell `announcement` names:
/// live on the stack (object `id` still carries that announcement), else its
/// departure record. `None` when neither exists (it resolved, or the cast was
/// undone).
fn announced_spell_controller(
    state: &GameState,
    id: ObjectId,
    announcement: crate::types::game_state::SpellAnnouncement,
) -> Option<PlayerId> {
    if let Some(obj) = state
        .objects
        .get(&id)
        .filter(|obj| obj.spell_announcement == Some(announcement))
    {
        return Some(obj.controller);
    }
    state.departed_stack_spells.get(&id).and_then(|records| {
        records
            .values()
            .find(|record| record.object.spell_announcement == Some(announcement))
            .map(|record| record.object.controller)
    })
}

/// CR 608.2h + CR 400.7: the exit record of the prevented event's damage source, once that
/// incarnation has left. `None` while it is still there, or when no record of it survives:
/// every reader then reads the current object.
pub(crate) fn departed_prevented_source(
    state: &GameState,
    source_id: ObjectId,
) -> Option<(u64, &crate::types::game_state::LKISnapshot)> {
    let incarnation = state.post_replacement_event_source_incarnation()?;
    if state
        .objects
        .get(&source_id)
        .is_some_and(|object| object.incarnation == incarnation)
    {
        return None;
    }
    crate::game::filter::exit_lki_for_incarnation(state, source_id, incarnation)
        .map(|lki| (incarnation, lki))
}

pub(crate) fn resolve_event_context_target_for_event_or_state(
    state: &GameState,
    filter: &TargetFilter,
    source_id: ObjectId,
    event: Option<&GameEvent>,
) -> Option<TargetRef> {
    match filter {
        TargetFilter::TriggeringSpellController => {
            let event = event?;
            // CR 113.8 + CR 109.4: on a targeting event, "that spell's
            // controller" is the targeter's, through the same authority as
            // `ParentTargetController`.
            if let GameEvent::BecomesTarget {
                targeter: Some(_), ..
            } = event
            {
                return event_referent_controller(state, event).map(TargetRef::Player);
            }
            // CR 603.3a: on an ability-triggered event, "that ability's
            // controller" is the event's carried controller — the player who
            // controlled the source when it triggered. Ability stack entries
            // carry no GameObject, so this cannot go through
            // `extract_source_from_event` + a live-object read.
            if let GameEvent::AbilityTriggered { controller, .. } = event {
                return Some(TargetRef::Player(*controller));
            }
            let source_obj_id = extract_source_from_event(event)?;
            let controller = state.objects.get(&source_obj_id)?.controller;
            Some(TargetRef::Player(controller))
        }
        TargetFilter::TriggeringSpellOwner => {
            let event = event?;
            let source_obj_id = extract_source_from_event(event)?;
            let owner = state.objects.get(&source_obj_id)?.owner;
            Some(TargetRef::Player(owner))
        }
        TargetFilter::TriggeringPlayer => {
            let event = event?;
            let player = extract_player_from_event(event, state)?;
            Some(TargetRef::Player(player))
        }
        TargetFilter::TriggeringSource => {
            if let Some(event) = event {
                // CR 400.7: Un-card Gotcha reflexively returns the exact occurrence of
                // the named card. If that card left its expected zone, it is a new object
                // with no memory of, or relation to, its previous existence; do not resolve
                // it to a new object at the same storage id.
                if let GameEvent::GotchaSaid { returns, .. } = event {
                    return returns
                        .is_current(state)
                        .then_some(TargetRef::Object(returns.reference.object_id));
                }
                if let Some(obj_id) = extract_source_from_event(event) {
                    return Some(TargetRef::Object(obj_id));
                }
            }
            // CR 301.5a + CR 303.4b + CR 608.2k: Aura/Equipment fallback — when no
            // trigger event supplies a source object (e.g. an Aura/Equipment phase
            // trigger or static ability), fall back to the source's attached host.
            let host = state.objects.get(&source_id)?.attached_to?;
            match host {
                crate::game::game_object::AttachTarget::Object(id) => Some(TargetRef::Object(id)),
                crate::game::game_object::AttachTarget::Player(player) => {
                    Some(TargetRef::Player(player))
                }
            }
        }
        // Engine contract: "that creature" / "that permanent" resolves to the
        // object carried in the triggering event's target slot (the target
        // counterpart of `TriggeringSource`). Resolves via the same authority
        // `ObjectScope::EventTarget` uses so the antecedent is a specific event
        // object, never a generic type filter.
        TargetFilter::EventTarget => {
            let event = event?;
            let obj_id = extract_target_object_from_event(event)?;
            Some(TargetRef::Object(obj_id))
        }
        // CR 603.7c + CR 109.4 + CR 110.2: "the attacking player" / "its
        // controller" — the controller of the triggering event's source object
        // (the player-level counterpart of `TriggeringSource`, mirroring
        // `TriggeringSpellController`). Contested Game Ball's DamageReceived
        // trigger needs the controller of the creature that dealt combat
        // damage, not the damaged player.
        //
        // CR 608.2h: a source that has left the battlefield answers with its
        // last known controller — its row's live `controller` was reset to the
        // owner on exit, so the live-first read would name the owner.
        TargetFilter::TriggeringSourceController => {
            event_referent_controller(state, event?).map(TargetRef::Player)
        }
        // CR 120.1 + CR 109.4 + CR 608.2c: "that creature's controller" on an
        // ACTIVE-voice damage trigger — the controller of the damage RECIPIENT.
        // CR 120.1 puts the dealer in `DamageDealt.source_id` and the recipient
        // in `.target`, so this reads the target through the same authority
        // `EventTarget` uses, NOT `extract_source_from_event` (which is the
        // dealer, and is what `ParentTargetController` below falls back to).
        //
        // CR 608.2h LKI fallback is load-bearing here, not defensive: lethal
        // combat damage means the damaged creature is normally already in a
        // graveyard (CR 704.5g state-based action) by the time this trigger
        // resolves, at which point CR 109.4 says it no longer has a controller.
        // The LKI snapshot holds the at-departure controller. Mirrors
        // `TriggeringSourceController` directly above.
        TargetFilter::EventTargetController => {
            let event = event?;
            let target_obj_id = extract_target_object_from_event(event)?;
            // CR 400.7 + CR 608.2h: the incarnation the damage event names, not a
            // new object at the same id; after it left, its last known controller.
            let controller = match event_target_incarnation_for_state(state, event, target_obj_id) {
                Some(pin) => crate::game::ability_utils::incarnation_controller(
                    state,
                    pin.object_id,
                    pin.incarnation,
                )?,
                None => crate::game::ability_utils::last_known_permanent_controller(
                    state,
                    target_obj_id,
                )?,
            };
            Some(TargetRef::Player(controller))
        }
        TargetFilter::ParentTarget => {
            if let Some(event) = event {
                if let Some(id) = blocked_attacker_from_event(event, source_id) {
                    return Some(TargetRef::Object(id));
                }
                match event {
                    // CR 702.184a: "that creature" on a Stationed trigger is the
                    // creature that stationed the Spacecraft (Monoist Gravliner).
                    crate::types::events::GameEvent::Stationed { creature_id, .. } => {
                        return Some(TargetRef::Object(*creature_id));
                    }
                    // CR 608.2k: "that Vehicle" or "that Mount" names only the
                    // permanent the creature crewed or saddled.
                    GameEvent::VehicleCrewed { .. } | GameEvent::Saddled { .. } => {
                        return event.crew_or_saddle_recipient(state).map(TargetRef::Object);
                    }
                    // CR 603.2 + CR 608.2c: "that [creature/permanent]" on a zone-change
                    // trigger (Captain America, Team Leader's "that Hero") is the entering
                    // object when it is not the trigger source itself (Abigale's "that
                    // creature" anaphor must still inherit the chosen target).
                    crate::types::events::GameEvent::ZoneChanged { object_id, .. }
                        if *object_id != source_id =>
                    {
                        return Some(TargetRef::Object(*object_id));
                    }
                    // CR 701.17c + CR 603.2: "that card" on a mill trigger is the
                    // milled card, when it is not the trigger source itself (the
                    // source keeps its chosen target). CR 701.17c admits the reference
                    // only while the card's destination is a PUBLIC zone — "can find
                    // that card in the zone it moved to from the library, as long as
                    // that zone is a public zone". A replacement that diverts the card
                    // to hand or library leaves nothing this effect may find, so the
                    // reference resolves to no object rather than to a hidden one.
                    crate::types::events::GameEvent::Milled { object_id, to, .. }
                        if *object_id != source_id && to.is_public() =>
                    {
                        return Some(TargetRef::Object(*object_id));
                    }
                    // CR 701.3a + CR 603.2: An attachment trigger's antecedent is
                    // its target when the source is the attachment, or the attachment
                    // when the source is the target.
                    crate::types::events::GameEvent::Attached {
                        attachment_id,
                        target,
                    } => {
                        return if *attachment_id == source_id {
                            Some(target.clone())
                        } else {
                            Some(TargetRef::Object(*attachment_id))
                        };
                    }
                    // CR 400.7: Un-card Gotcha reflexively returns the exact occurrence of
                    // the named card.
                    crate::types::events::GameEvent::GotchaSaid { returns, .. } => {
                        return returns
                            .is_current(state)
                            .then_some(TargetRef::Object(returns.reference.object_id));
                    }
                    _ => {}
                }
            }
            // CR 301.5a + CR 303.4b + CR 608.2k: Aura/Equipment fallback — when no
            // trigger event supplies an antecedent object (e.g. an Aura/Equipment phase
            // trigger or static ability), fall back to the source's attached host.
            let host = resolve_source_attached_to(state, source_id)?;
            match host {
                crate::game::game_object::AttachTarget::Object(id) => Some(TargetRef::Object(id)),
                crate::game::game_object::AttachTarget::Player(player) => {
                    Some(TargetRef::Player(player))
                }
            }
        }
        TargetFilter::StackSpell => {
            let event = event?;
            // CR 601.2i + CR 603.2: On a spell-cast trigger, "that spell" /
            // "copy it" (Mendicant Core, Guidelight) is the spell that caused
            // the trigger, not an intervening triggered ability above it.
            extract_source_from_event(event).map(TargetRef::Object)
        }
        // CR 508.5 + CR 508.5a: The attack named by the firing determines its
        // defender, even when the ability's source attacked a different player.
        // Each named creature's current defending player answers before its
        // declared entry (CR 508.5: the reselected one, or the one recorded when
        // it was removed from combat). When no attack event is bound, live
        // combat (`resolve_defending_player`) answers, then the triggering
        // event's captured defender.
        TargetFilter::DefendingPlayer {
            reading: AttackRelationReading::Current,
        } => event
            .and_then(|event| {
                crate::game::combat::defending_player_in_attack_event(
                    state,
                    event,
                    source_id,
                    AttackRelationReading::Current,
                )
            })
            .or_else(|| crate::game::combat::resolve_defending_player(state, source_id))
            .or_else(|| match event? {
                GameEvent::AttackersDeclared {
                    defending_player, ..
                } => Some(*defending_player),
                _ => None,
            })
            .map(TargetRef::Player),
        // CR 506.3 + CR 115.10a: "the player or planeswalker it's attacking" is read by
        // `combat::resolve_attacked_player_or_planeswalker`, which needs the ability's
        // trigger source (the latch) as well as the bound event. This event-and-state
        // door carries neither the ability nor the latch, so it names no referent;
        // `resolved_targets` and the DealDamage recipient binding call the authority.
        TargetFilter::AttackedPlayerOrPlaneswalker => None,
        // CR 508.7a: the as-declared attacked player is read by
        // `combat::attack_defender_cr508`, which needs the ability's trigger
        // source; this door carries none, so it names no referent.
        // `affected_event_context_target`, `resolved_targets` and the DealDamage
        // recipient binding read it through `resolve_player_for_context_ref`.
        TargetFilter::DefendingPlayer {
            reading: AttackRelationReading::AsDeclared,
        } => None,
        TargetFilter::AttachedTo => {
            let host = resolve_source_attached_to(state, source_id)?;
            match host {
                crate::game::game_object::AttachTarget::Object(id) => Some(TargetRef::Object(id)),
                crate::game::game_object::AttachTarget::Player(player) => {
                    Some(TargetRef::Player(player))
                }
            }
        }
        // CR 608.2h + CR 109.4: "that permanent's controller" on an event
        // whose object may have left the battlefield before the trigger
        // resolves (Royal Decree: the tapped permanent was bounced) reads the
        // controller as it last existed there — the same authority
        // `parent_target_controller` uses for a chosen target.
        TargetFilter::ParentTargetController => {
            if let Some(controller) =
                event.and_then(|event| event_referent_controller(state, event))
            {
                return Some(TargetRef::Player(controller));
            }
            // CR 301.5 + CR 303.4 + CR 113.7a: Aura/Equipment fallback — the controller of the
            // source's attached host is the controller of "that creature/permanent".
            // CR 608.2h: a host that left the battlefield answers with its
            // controller as it last existed there, through the same authority.
            let host = resolve_source_attached_to(state, source_id)?;
            match host {
                crate::game::game_object::AttachTarget::Object(id) => {
                    crate::game::ability_utils::last_known_permanent_controller(state, id)
                        .or_else(|| {
                            state
                                .zone_changes_this_turn
                                .iter()
                                .rev()
                                .find(|r| {
                                    r.object_id == id && r.from_zone == Some(Zone::Battlefield)
                                })
                                .map(|r| r.controller)
                        })
                        .map(TargetRef::Player)
                }
                crate::game::game_object::AttachTarget::Player(player) => {
                    Some(TargetRef::Player(player))
                }
            }
        }
        // CR 108.3 + CR 603.10a + CR 608.2c + CR 608.2h: `ParentTargetOwner`
        // mirrors `ParentTargetController` but returns the *owner* of the
        // resolved object. Zone-change triggers prefer the record/LKI owner,
        // because the departing object may already be a new object by the time
        // the ability resolves. When no trigger event supplies a source object
        // (Enslave's phase trigger), fall back to the ability source's
        // AttachedTo host — the Aura/Equipment context where "its owner"
        // anaphorically refers to the equipped/enchanted permanent.
        TargetFilter::ParentTargetOwner => {
            if let Some(GameEvent::ZoneChanged { record, .. }) = event {
                return Some(TargetRef::Player(record.arrival.owner));
            }
            if let Some(event) = event {
                if let Some(source_obj_id) = extract_source_from_event(event) {
                    if let Some(owner) = state
                        .objects
                        .get(&source_obj_id)
                        .map(|o| o.owner)
                        .or_else(|| state.lki_cache.get(&source_obj_id).map(|lki| lki.owner))
                    {
                        return Some(TargetRef::Player(owner));
                    }
                }
            }
            // CR 301.5 + CR 303.4 + CR 113.7a: Aura/Equipment fallback — the source's
            // attached host is the implicit "it" subject of the sentence.
            let host = resolve_source_attached_to(state, source_id)?;
            match host {
                crate::game::game_object::AttachTarget::Object(id) => state
                    .objects
                    .get(&id)
                    .map(|obj| TargetRef::Player(obj.owner))
                    .or_else(|| {
                        state
                            .zone_changes_this_turn
                            .iter()
                            .rev()
                            .find(|r| r.object_id == id && r.from_zone == Some(Zone::Battlefield))
                            .map(|r| TargetRef::Player(r.owner))
                    }),
                crate::game::game_object::AttachTarget::Player(player) => {
                    Some(TargetRef::Player(player))
                }
            }
        }
        // CR 615.5 + CR 609.7: "the source's controller" / "that source's
        // controller" inside a prevention follow-up resolves to the controller
        // of the prevented event's damage source. Stashed by the prevention
        // applier at `replacement.rs:Prevented`; read here during follow-up
        // resolution. Returns `None` if invoked outside the post-replacement
        // window — caller should never reach this filter from elsewhere.
        TargetFilter::PostReplacementSourceController => {
            let source_obj_id = state.post_replacement_event_source()?;
            let controller = match departed_prevented_source(state, source_obj_id) {
                Some((_, lki)) => lki.controller,
                None => state.objects.get(&source_obj_id)?.controller,
            };
            Some(TargetRef::Player(controller))
        }
        // CR 615.5 + CR 120.1: "Comeuppance deals that much damage to that
        // creature" — the reflection target is the prevented event's damage
        // source object itself (the creature that would have dealt the damage).
        // Returns the source as an object ref; `None` outside the
        // post-replacement window. Sibling of `PostReplacementSourceController`
        // (which projects the same source to its controller player).
        TargetFilter::PostReplacementDamageSource => {
            state.post_replacement_event_source().map(TargetRef::Object)
        }
        TargetFilter::PostReplacementDamageTarget => state.post_replacement_event_target().cloned(),
        // CR 108.3 + CR 400.3 + CR 615.5: Owner of the prevented event's damage
        // recipient ("that creature's owner shuffles it into their library").
        // Mirrors `PostReplacementSourceController`'s player-projection but reads
        // the recipient slot and projects to OWNER (CR 108.3), not the source
        // slot / controller (CR 109.4). Routed here to the recipient's owner's
        // library by CR 400.3.
        TargetFilter::PostReplacementDamageTargetOwner => {
            match state.post_replacement_event_target() {
                Some(TargetRef::Object(id)) => {
                    state.objects.get(id).map(|o| TargetRef::Player(o.owner))
                }
                Some(TargetRef::Player(p)) => Some(TargetRef::Player(*p)),
                None => None,
            }
        }
        _ => None,
    }
}

/// CR 603.2c + CR 608.2c: For batched attack triggers, "those creatures"
/// anaphorically refers to every attacker that satisfied the trigger subject
/// in the contextual `AttackersDeclared` event (Champions from Beyond Full Party).
pub(crate) fn parent_target_refs_from_attack_trigger_context(
    state: &GameState,
) -> Option<Vec<TargetRef>> {
    attack_batch_target_refs(
        state.current_trigger_event.as_ref(),
        &state.current_trigger_events,
    )
}

fn attack_batch_target_refs(
    event: Option<&GameEvent>,
    batch: &[GameEvent],
) -> Option<Vec<TargetRef>> {
    let events: Vec<&GameEvent> = if batch.is_empty() {
        event.into_iter().collect()
    } else {
        batch.iter().collect()
    };
    let mut seen = HashSet::new();
    let targets: Vec<TargetRef> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::AttackersDeclared { attacker_ids, .. } => Some(attacker_ids.as_slice()),
            _ => None,
        })
        .flat_map(|attacker_ids| attacker_ids.iter())
        .filter(|id| seen.insert(**id))
        .map(|id| TargetRef::Object(*id))
        .collect();
    (!targets.is_empty()).then_some(targets)
}

/// CR 608.2c: "one of those permanents" on a spell-cast trigger (Orvar, the
/// All-Form) inherits the triggering spell's committed object targets while the
/// `SpellCast` event is still in scope. After "if it targets [filter]", "those"
/// are only the targets that fit the filter.
fn parent_target_refs_from_spell_cast_event(
    state: &GameState,
    ability: &ResolvedAbility,
    event: Option<&GameEvent>,
) -> Option<Vec<TargetRef>> {
    let spell_id = match event? {
        GameEvent::SpellCast { object_id, .. } => *object_id,
        _ => return None,
    };
    let mut targets = super::restrictions::triggering_spell_targets(state, spell_id)?;
    targets.retain(|target| matches!(target, TargetRef::Object(_)));
    if let Some(StackEntryKind::TriggeredAbility {
        ability: root,
        condition: Some(TriggerCondition::TriggeringSpellTargetsFilter { filter }),
        ..
    }) = state
        .resolving_stack_entry
        .as_ref()
        .filter(|entry| entry.source_id == ability.source_id)
        .map(|entry| &entry.kind)
    {
        let context = root.trigger_source.as_ref().map_or_else(
            || super::filter::FilterContext::from_source(state, spell_id),
            super::filter::FilterContext::from_trigger_source,
        );
        targets.retain(|target| {
            super::restrictions::target_ref_matches_spell_targets_filter(
                state, target, filter, &context,
            )
        });
    }
    (!targets.is_empty()).then_some(targets)
}

/// CR 608.2c: the referents an untargeted `ParentTarget` / `None` anaphor with
/// no propagated targets infers, before admission: for `ParentTarget` the
/// attack batch, then the triggering spell's object targets, then the event
/// referent; failing those (and always for `None`), the ability's own source.
/// `None` when `filter` is not such an anaphor.
fn inferred_anaphor_referents(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
    read: ReferentRead,
) -> Option<Vec<TargetRef>> {
    inferred_anaphor_referents_for(
        state,
        ability,
        filter,
        read,
        state.current_trigger_event.as_ref(),
        &state.current_trigger_events,
    )
}

/// [`inferred_anaphor_referents`] under the trigger `event` and `batch` the
/// ability resolves with, rather than the ones currently installed.
fn inferred_anaphor_referents_for(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
    read: ReferentRead,
    event: Option<&GameEvent>,
    batch: &[GameEvent],
) -> Option<Vec<TargetRef>> {
    if !matches!(filter, TargetFilter::ParentTarget | TargetFilter::None)
        || !ability.targets.is_empty()
    {
        return None;
    }
    if matches!(filter, TargetFilter::ParentTarget) {
        if let Some(targets) = attack_batch_target_refs(event, batch) {
            return Some(targets);
        }
        if let Some(targets) = parent_target_refs_from_spell_cast_event(state, ability, event) {
            return Some(targets);
        }
        // CR 400.7 + CR 608.2k: an affected event referent that became a new
        // object names nothing; it never falls back to the source tier.
        if read == ReferentRead::Affect {
            if let Some(ids) = bound_event_referent_for(state, ability, filter, event) {
                return Some(ids.into_iter().map(TargetRef::Object).collect());
            }
        }
        if let Some(target) =
            resolve_event_context_target_for_event_or_state(state, filter, ability.source_id, event)
        {
            return Some(vec![target]);
        }
    }
    Some(vec![TargetRef::Object(ability.source_id)])
}

/// CR 400.7 + CR 608.2c: an untargeted anaphor whose referent this resolver
/// infers to be the ability's own source names it only while the ability can
/// still find it (`ResolvedAbility::self_ref_binding`: the exact source, or a
/// CR 400.7e/f/j successor). A source that has since changed zones is a new
/// object, so the reference names nothing; other referents are unaffected.
pub(crate) fn admit_inferred_source_referents(
    state: &GameState,
    ability: &ResolvedAbility,
    mut refs: Vec<TargetRef>,
) -> Vec<TargetRef> {
    if ability.self_ref_binding(state).is_none() {
        let source = TargetRef::Object(ability.source_id);
        refs.retain(|r| *r != source);
    }
    refs
}

/// CR 608.2h + CR 707.2: whether the untargeted anaphor `filter`, resolving
/// under trigger `event` and `batch`, infers exactly the ability's own source,
/// so an information reader (a copy) can read the source's last known
/// information instead of losing the referent.
pub(crate) fn infers_own_source(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
    event: Option<&GameEvent>,
    batch: &[GameEvent],
) -> bool {
    inferred_anaphor_referents_for(state, ability, filter, ReferentRead::Inform, event, batch)
        .is_some_and(|refs| refs == [TargetRef::Object(ability.source_id)])
}

/// CR 400.7: whether the untargeted anaphor `filter` infers the ability's own
/// source, the ability can no longer find it, and no other inferred referent
/// remains, so the instruction has no referent at all. An inference that still
/// names other objects (a spell-cast or attack tier) is not unbound.
pub(crate) fn inferred_source_referent_is_unbound(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> bool {
    inferred_anaphor_referents(state, ability, filter, ReferentRead::Inform).is_some_and(|refs| {
        refs.contains(&TargetRef::Object(ability.source_id))
            && admit_inferred_source_referents(state, ability, refs).is_empty()
    })
}

pub(crate) fn blocked_attacker_from_event(
    event: &crate::types::events::GameEvent,
    source_id: ObjectId,
) -> Option<ObjectId> {
    // CR 509.3d: a per-blocker `BecomesBlocked`/`Blocks`/`BlocksOrBecomesBlocked`
    // firing carries an unambiguous (attacker, blocker) pair. The trigger source
    // is the attacker (the blocked creature), so "that creature"/"the other
    // creature" is the blocker — returned directly, with no orientation inference.
    if let crate::types::events::GameEvent::AttackerBecameBlockedByFilteredBlocker {
        blocker, ..
    } = event
    {
        return Some(*blocker);
    }
    // CR 509.3c: an attacker-side "becomes blocked" firing carries only the
    // attacker (the blocked creature); "that creature" resolves to that attacker.
    if let crate::types::events::GameEvent::AttackerBecameBlocked { attacker, .. } = event {
        return Some(*attacker);
    }
    let crate::types::events::GameEvent::BlockersDeclared { assignments, .. } = event else {
        return None;
    };
    // CR 509.1 + CR 608.2c: For a `Blocks` trigger ("Whenever ~ blocks a
    // creature, … that creature") the source is the BLOCKER, so "that creature"
    // is the attacker it was assigned to.
    let mut blocked = assignments
        .iter()
        .filter_map(|(blocker, attacker)| (*blocker == source_id).then_some(*attacker));
    if let Some(first) = blocked.next() {
        return blocked.all(|attacker| attacker == first).then_some(first);
    }
    // CR 509.1 + CR 608.2c: a saved game may hold a bare `BecomesBlocked` firing
    // in this older shape (current firings are `AttackerBecameBlocked`, above).
    // Its source is the attacker or an observer of it, never the blocker, so the
    // blocker-side filter above is empty and the single matched pair names the
    // attacker.
    let mut attackers = assignments.iter().map(|(_, attacker)| *attacker);
    let first = attackers.next()?;
    attackers.all(|attacker| attacker == first).then_some(first)
}

/// CR 608.2d + CR 601.2c: the player who makes this ability's object choices:
/// the printed chooser when there is one, otherwise the controller.
pub(crate) fn target_choosing_player(state: &GameState, ability: &ResolvedAbility) -> PlayerId {
    ability
        .target_chooser
        .as_ref()
        .and_then(|chooser| resolve_effect_player_ref(state, ability, chooser))
        .unwrap_or(ability.controller)
}

/// Resolve a player reference carried in an effect target slot.
///
/// `TargetFilter::ParentTargetController` first consults the resolving
/// ability's inherited targets, which is the spell-resolution path for
/// "target spell unless its controller pays". It then checks the stack by
/// target id/source id before falling back to event-context refs.
pub fn resolve_effect_player_ref(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> Option<PlayerId> {
    // CR 608.2b: an unavailable parent announcement names no player;
    // event/attached-host resolution cannot supply a replacement controller.
    if matches!(
        filter,
        TargetFilter::ParentTarget
            | TargetFilter::ParentTargetController
            | TargetFilter::ParentTargetOwner
    ) && ability.has_authoritative_empty_binding()
    {
        return None;
    }
    match filter {
        // CR 109.5: "you" in an ability is its controller, independent of any
        // resolution-scoped player. Player-scope iteration rebinds
        // `ability.controller` to the scoped player (effects/mod.rs), so reading
        // `controller` already yields the per-iteration player there. Reading
        // `scoped_player` here instead conflated the two whenever a path set
        // `scoped_player` WITHOUT rebinding `controller` — most visibly a
        // villainous choice (CR 701.55a), where the chooser is bound as
        // `scoped_player` but a "you …" branch's controller must stay the
        // source's controller. Mirror the sibling resolver
        // `effects::resolve_player_for_context_ref`, which resolves `Controller`
        // straight to `ability.controller`.
        TargetFilter::Controller => Some(ability.controller),
        // CR 108.3 + CR 608.2h: ownership is invariant across zone changes.
        // Unlike source controller, this reference does not require a live
        // matching incarnation, and an unknown owner names no player.
        TargetFilter::Owner => ability
            .trigger_source
            .as_ref()
            .map(|source| source.source_read(state).owner())
            .or_else(|| {
                state
                    .objects
                    .get(&ability.source_id)
                    .map(|source| source.owner)
            })
            .or_else(|| {
                ability.source_incarnation.and_then(|incarnation| {
                    crate::game::filter::exit_lki_for_incarnation(
                        state,
                        ability.source_id,
                        incarnation,
                    )
                    .map(|lki| lki.owner)
                })
            })
            .or_else(|| state.lki_cache.get(&ability.source_id).map(|lki| lki.owner)),
        // CR 608.2h + CR 113.7a: "~'s controller" follows the source's exact
        // incarnation. A triggered ability owns the richer TriggerSourceContext
        // authority; an activated ability carries its source incarnation from
        // the shared stack-push seam. Neither path may fall back to the latest
        // object with the same storage id.
        TargetFilter::SourceController => ability
            .trigger_source
            .as_ref()
            .map(|source| source.source_read(state).controller())
            .or_else(|| {
                let incarnation = ability.source_incarnation?;
                state
                    .objects
                    .get(&ability.source_id)
                    .filter(|source| source.incarnation == incarnation)
                    .map(|source| source.controller)
                    .or_else(|| {
                        state
                            .lki_by_incarnation
                            .get(&ability.source_id)
                            .and_then(|by_incarnation| by_incarnation.get(&incarnation))
                            .map(|lki| lki.controller)
                    })
            }),
        // CR 109.5: The ability's original controller — fixed even when
        // `player_scope` iteration has rebound `ability.controller`.
        TargetFilter::OriginalController => {
            Some(ability.original_controller.unwrap_or(ability.controller))
        }
        TargetFilter::ScopedPlayer => ability.scoped_player,
        TargetFilter::DeclaredPlayer { group } => {
            resolve_live_declared_player(state, ability, *group)
        }
        TargetFilter::SpecificPlayer { id } => super::players::is_alive(state, *id).then_some(*id),
        TargetFilter::Player => ability.targets.iter().find_map(|target| match target {
            TargetRef::Player(player) => Some(*player),
            _ => None,
        }),
        // CR 102.2 + CR 102.3 + CR 601.2c: "of an opponent's choice" — the slot's
        // announcing player is an opponent of the
        // controller. CR 601.2c normally makes the controller announce every
        // target; this card text overrides the announcer for this one slot.
        //
        // CR 601.2c + CR 115.1: in a multiplayer game the controller chooses
        // which opponent announces; that choice is recorded on the cast's
        // `SpellContext` (`announcing_opponent`) and takes precedence. Falling
        // back: an opponent already targeted by the resolving spell, otherwise
        // the first opponent in seat order (the single-opponent case, where
        // there is no decision to make).
        TargetFilter::Opponent => ability
            .context
            .announcing_opponent
            .filter(|&chosen| crate::game::players::is_opponent(state, ability.controller, chosen))
            .or_else(|| {
                ability.targets.iter().find_map(|target| match target {
                    TargetRef::Player(player) => {
                        crate::game::players::is_opponent(state, ability.controller, *player)
                            .then_some(*player)
                    }
                    _ => None,
                })
            })
            .or_else(|| {
                crate::game::players::opponents(state, ability.controller)
                    .first()
                    .copied()
            }),
        TargetFilter::ParentTargetController => {
            crate::game::ability_utils::parent_target_controller(ability, state).or_else(|| {
                resolve_event_context_target(state, filter, ability.source_id).and_then(|target| {
                    match target {
                        TargetRef::Player(player) => Some(player),
                        TargetRef::Object(id) => {
                            crate::game::ability_utils::last_known_permanent_controller(state, id)
                        }
                    }
                })
            })
        }
        // CR 120.1 + CR 109.4: The damage RECIPIENT's controller. Deliberately
        // does NOT consult `parent_target_controller` first, unlike the arm
        // above: this variant is emitted only where the trigger established the
        // event target as the antecedent, so a parent-target slot (if the chain
        // later acquired one) is a different referent, not a better source for
        // this one. Single authority — the event-context resolver.
        TargetFilter::EventTargetController => {
            resolve_event_context_target(state, filter, ability.source_id).and_then(|target| {
                match target {
                    TargetRef::Player(player) => Some(player),
                    TargetRef::Object(id) => state
                        .objects
                        .get(&id)
                        .map(|obj| obj.controller)
                        .or_else(|| state.lki_cache.get(&id).map(|lki| lki.controller)),
                }
            })
        }
        // CR 108.3 + CR 608.2c: Parent target's *owner* — mirrors the controller
        // path above, but resolves through `parent_target_owner` and falls back
        // to the event-context resolver (which itself may fall back to the
        // source's AttachedTo host for Aura phase triggers).
        TargetFilter::ParentTargetOwner => {
            crate::game::ability_utils::parent_target_owner(ability, state).or_else(|| {
                resolve_event_context_target(state, filter, ability.source_id).and_then(|target| {
                    match target {
                        TargetRef::Player(player) => Some(player),
                        TargetRef::Object(id) => state.objects.get(&id).map(|obj| obj.owner),
                    }
                })
            })
        }
        // CR 608.2c + CR 109.4: A player-only reference to the Nth chosen
        // player resolves from the resolution-scoped `chosen_players` list.
        TargetFilter::Typed(_) if filter.chosen_player_index().is_some() => {
            let index = filter.chosen_player_index().expect("checked by guard");
            ability.chosen_players.get(index as usize).copied()
        }
        // CR 115.1 + CR 118.12a: a payer DECLARED as a target inside an unless
        // clause ("unless target opponent/target player pays") resolves to the
        // player chosen at stack placement — read from `ability.targets`,
        // identically to the anaphoric `Player` arm above. Uses the shared
        // `payer_is_declared_target` authority (also gates slot creation in
        // `ability_utils` and the `resolve_unless_payer` arm) so the declared-
        // target shape has one definition. Ordered after the `ChosenPlayer` arm,
        // which it never overlaps (declared-target payers carry no chosen index).
        _ if crate::types::ability::payer_is_declared_target(filter) => {
            ability.targets.iter().find_map(|target| match target {
                TargetRef::Player(player) => Some(*player),
                _ => None,
            })
        }
        _ => resolve_event_context_target(state, filter, ability.source_id).and_then(|target| {
            match target {
                TargetRef::Player(player) => Some(player),
                TargetRef::Object(id) => state.objects.get(&id).map(|obj| obj.controller),
            }
        }),
    }
}

/// Extract the source object ID from a trigger event.
pub(crate) fn extract_source_from_event(
    event: &crate::types::events::GameEvent,
) -> Option<ObjectId> {
    use crate::types::events::GameEvent;
    match event {
        GameEvent::BecomesTarget { source_id, .. } => Some(*source_id),
        GameEvent::SpellCast { object_id, .. } => Some(*object_id),
        // CR 707.10: a copy of a spell is a spell on the stack but is not cast; "that spell"
        // in a "whenever you cast or copy" trigger (Prismari Apprentice, Deekah, Fractal
        // Theorist) names the copy, with its own characteristics and the value of X.
        GameEvent::SpellCopied {
            card_id: _,
            controller: _,
            object_id,
            original_id: _,
        } => Some(*object_id),
        GameEvent::DamageDealt { source_id, .. } => Some(*source_id),
        GameEvent::AbilityActivated { source_id, .. } => Some(*source_id),
        GameEvent::ZoneChanged { object_id, .. } => Some(*object_id),
        GameEvent::PermanentTapped { object_id, .. } => Some(*object_id),
        GameEvent::PermanentUntapped { object_id } => Some(*object_id),
        // CR 106.3 + CR 605.1a: For TapsForMana triggers, "that land" / "that permanent"
        // resolves to the mana source — the land/permanent being tapped for mana.
        GameEvent::ManaAdded { source_id, .. } => Some(*source_id),
        // CR 106.12a: `TappedForMana` is the per-resolution event a `TapsForMana`
        // trigger fires from; `source_id` is the permanent tapped for mana.
        GameEvent::TappedForMana { source_id, .. } => Some(*source_id),
        GameEvent::CounterAdded { object_id, .. } => Some(*object_id),
        // CR 608.2k + CR 715.2e: "that Saga" in "each opponent loses X life …
        // where X is that Saga's mana value" (Narci, Fable Singer) is an
        // untargeted back-reference to the object the trigger condition named —
        // the Saga whose chapter ability resolved. CR 400.7: this yields the id
        // of the EXACT incarnation; callers that read a characteristic off it
        // must prefer the event's own snapshot, because a re-entered Saga can
        // occupy this same id (see `event_source_mana_value_override`).
        GameEvent::SagaChapterAbilityResolved { saga, .. } => {
            Some(saga.identity.reference.object_id)
        }
        GameEvent::Evolved { object_id } => Some(*object_id),
        // Un-card Gotcha: "that card" is the card being returned.
        GameEvent::GotchaSaid { returns, .. } => Some(returns.reference.object_id),
        // Un-card touch: "it" is the object that was touched.
        GameEvent::ObjectTouched { object_id, .. } => Some(*object_id),
        GameEvent::CounterRemoved { object_id, .. } => Some(*object_id),
        GameEvent::TokenCreated { object_id, .. } => Some(*object_id),
        GameEvent::CreatureDestroyed { object_id, .. } => Some(*object_id),
        GameEvent::PermanentSacrificed { object_id, .. } => Some(*object_id),
        GameEvent::Attached { attachment_id, .. } => Some(*attachment_id),
        // CR 608.2k + CR 701.3d: for an Unattached trigger, "that permanent"
        // (CR 701.21a sacrifice) resolves to the permanent from which the attachment
        // became unattached (its former host).
        GameEvent::Unattached {
            old_target: TargetRef::Object(object_id),
            ..
        } => Some(*object_id),
        GameEvent::Discarded { object_id, .. } => Some(*object_id),
        // CR 701.17c: "that card" / "a milled card" is the milled card, and an
        // effect can find it in the zone it moved to from the library — "as long
        // as that zone is a public zone". A card diverted to hand or library is
        // not findable, so it is not projected as the event's subject.
        GameEvent::Milled { object_id, to, .. } if to.is_public() => Some(*object_id),
        GameEvent::Transformed { object_id } => Some(*object_id),
        // CR 710.4: the flipped permanent is the event's subject.
        GameEvent::Flipped { object_id } => Some(*object_id),
        GameEvent::TurnedFaceUp { object_id, .. } => Some(*object_id),
        GameEvent::TurnedFaceDown { object_id } => Some(*object_id),
        GameEvent::Cycled { object_id, .. } => Some(*object_id),
        GameEvent::CreatureSuspected { object_id } => Some(*object_id),
        GameEvent::CreatureNoLongerSuspected { object_id } => Some(*object_id),
        GameEvent::Detained { object_id } => Some(*object_id),
        GameEvent::CaseSolved { object_id } => Some(*object_id),
        // CR 904.9 + CR 701.32b: "that scheme" in a set-in-motion trigger
        // (My Laughter Echoes: "set that scheme in motion again") is the
        // scheme the event set in motion. Self-triggers are unaffected: their
        // ability source IS the event scheme, which is also what every
        // resolution-site fallback reads on `None`.
        GameEvent::SchemeSetInMotion { scheme_id, .. } => Some(*scheme_id),
        GameEvent::AttackersDeclared { attacker_ids, .. } if attacker_ids.len() == 1 => {
            attacker_ids.first().copied()
        }
        // CR 509.1: For a `Blocks` / `AttacksOrBlocks` trigger, "it" / the
        // triggering source is the creature that blocked. A single creature
        // blocking multiple attackers yields one `(blocker, attacker)` entry
        // per attacker, all sharing the same blocker — still an unambiguous
        // source. The source is only ambiguous when distinct blockers were
        // declared, in which case no single triggering object exists.
        GameEvent::BlockersDeclared { assignments, .. } => {
            let mut blockers = assignments.iter().map(|(blocker, _)| *blocker);
            let first = blockers.next()?;
            blockers.all(|blocker| blocker == first).then_some(first)
        }
        // CR 509.3c: an attacker-side "becomes blocked" firing's source is the
        // attacker that became blocked.
        GameEvent::AttackerBecameBlocked { attacker, .. } => Some(*attacker),
        // CR 509.3d: a per-blocker filtered `BecomesBlocked`/`Blocks` firing
        // resolves its `TriggeringSource`-routed "that creature"/"it" reference to
        // the single blocker carried by the narrowed event (mirrors what the
        // generic `BlockersDeclared` arm above returned before these firings were
        // re-typed to the dedicated per-blocker event).
        GameEvent::AttackerBecameBlockedByFilteredBlocker { blocker, .. } => Some(*blocker),
        // CR 608.2k: an effect completion that recorded the object it happened to
        // (`subject` — e.g. the conniving permanent, CR 701.50f) names that object as
        // the trigger event's object; "that creature" in "whenever a creature you
        // control connives, put a +1/+1 counter on that creature" is that object.
        GameEvent::EffectResolved {
            subject: Some(subject),
            ..
        } => Some(subject.identity.object_id),
        _ => None,
    }
}

/// CR 603.2c + CR 508.1: Extract EVERY object the trigger event names as a
/// subject — the set-valued widening of [`extract_source_from_event`].
///
/// A batched trigger's plural anaphor ("them", "those creatures", "their total
/// power") refers to the whole triggering batch, so an aggregate reduced over
/// that batch must see every member. `AttackersDeclared` is the only event that
/// carries a multi-object batch *within a single event* (CR 508.1: attackers are
/// declared together as one turn-based action), and the singleton extractor
/// deliberately collapses a >1 attacker batch to `None` — there is no single
/// "the" attacker to name. Reducing an aggregate over that `None` yields an
/// empty set, i.e. 0: a silent wrong answer on every multi-attacker board.
///
/// Every other event names exactly one subject, so this widening DELEGATES to
/// the singleton and lifts its answer into a 1-vec. That keeps the two
/// extractors from drifting apart and leaves every existing singleton caller
/// untouched.
///
/// CR 603.10a: batched *dies* triggers are unaffected — they emit one
/// `ZoneChanged` event PER creature, so their batch is reconstructed by
/// collecting ACROSS events, never within one. This function preserves that
/// (each `ZoneChanged` contributes its own 1-vec).
pub(crate) fn extract_sources_from_event(event: &crate::types::events::GameEvent) -> Vec<ObjectId> {
    use crate::types::events::GameEvent;
    match event {
        // CR 508.1: the full declared-attackers batch.
        GameEvent::AttackersDeclared { attacker_ids, .. } => attacker_ids.clone(),
        _ => extract_source_from_event(event).into_iter().collect(),
    }
}

/// Engine contract: extract the object targeted or receiving the current trigger
/// event — the target counterpart to [`extract_source_from_event`]. Resolves
/// `ObjectScope::EventTarget` and `TargetFilter::EventTarget` for event
/// families that carry an object target. Player targets deliberately yield no
/// object: generic object/filter/quantity consumers must not coerce a player
/// into an object reference.
pub(crate) fn extract_target_object_from_event(
    event: &crate::types::events::GameEvent,
) -> Option<ObjectId> {
    use crate::types::events::GameEvent;
    match event {
        GameEvent::DamageDealt {
            target: TargetRef::Object(id),
            ..
        } => Some(*id),
        GameEvent::BecomesTarget {
            target: TargetRef::Object(id),
            ..
        } => Some(*id),
        GameEvent::Attached {
            target: TargetRef::Object(id),
            ..
        } => Some(*id),
        GameEvent::Unattached {
            old_target: TargetRef::Object(id),
            ..
        } => Some(*id),
        GameEvent::DamageDealt {
            target: TargetRef::Player(_),
            ..
        }
        | GameEvent::BecomesTarget {
            target: TargetRef::Player(_),
            ..
        }
        | GameEvent::GameStarted
        | GameEvent::MulliganStarted
        | GameEvent::LibraryPileDisclosed(_)
        | GameEvent::HiddenSearchViewed { .. }
        | GameEvent::TurnStarted { .. }
        | GameEvent::PhaseChanged { .. }
        | GameEvent::PhaseChangedFor { .. }
        | GameEvent::PriorityPassed { .. }
        | GameEvent::SpellCast { .. }
        | GameEvent::Mutated { .. }
        | GameEvent::Augmented { .. }
        | GameEvent::Melded { .. }
        | GameEvent::SpellCopied { .. }
        | GameEvent::XValueChosen { .. }
        | GameEvent::AbilityActivated { .. }
        | GameEvent::ZoneChanged { .. }
        | GameEvent::LifeChanged { .. }
        | GameEvent::ManaAdded { .. }
        | GameEvent::TappedForMana { .. }
        | GameEvent::ManaAbilityProduced { .. }
        | GameEvent::ManaPoolEmptied { .. }
        | GameEvent::ManaBurn { .. }
        | GameEvent::ManaRecolored { .. }
        | GameEvent::PermanentTapped { .. }
        | GameEvent::CreatureExerted { .. }
        | GameEvent::CreatureEnlisted { .. }
        | GameEvent::ArmyAmassed { .. }
        | GameEvent::Explored { .. }
        | GameEvent::Foretold { .. }
        | GameEvent::BecameForetold { .. }
        | GameEvent::PlayerLost { .. }
        | GameEvent::CardsDrawn { .. }
        | GameEvent::CardDrawn { .. }
        | GameEvent::PermanentUntapped { .. }
        | GameEvent::PermanentPhasedOut { .. }
        | GameEvent::PermanentPhasedIn { .. }
        | GameEvent::PlayerPhasedOut { .. }
        | GameEvent::PlayerPhasedIn { .. }
        | GameEvent::LandPlayed { .. }
        | GameEvent::StackPushed { .. }
        | GameEvent::AbilityTriggered { .. }
        | GameEvent::StackResolved { .. }
        | GameEvent::Discarded { .. }
        | GameEvent::Milled { .. }
        | GameEvent::DamageCleared { .. }
        | GameEvent::GameOver { .. }
        | GameEvent::ResolutionHalted { .. }
        | GameEvent::ShortcutRepetition { .. }
        | GameEvent::DamagePrevented { .. }
        | GameEvent::SpellCountered { .. }
        | GameEvent::EmblemCreated { .. }
        // CR 734.1: the undone cast names no trigger-event subject object.
        | GameEvent::SpellCastCancelled { .. }
        | GameEvent::CounterAdded { .. }
        | GameEvent::SagaChapterAbilityResolved { .. }
        | GameEvent::ObjectIntensified { .. }
        | GameEvent::Evolved { .. }
        | GameEvent::UnTellPerformed { .. }
        | GameEvent::PhraseSaid { .. }
        | GameEvent::GotchaSaid { .. }
        | GameEvent::ObjectTouched { .. }
        | GameEvent::CounterRemoved { .. }
        | GameEvent::TokenCreated { .. }
        | GameEvent::ExtraTurnCreated { .. }
        | GameEvent::ObjectConjured { .. }
        | GameEvent::CardCopyCreated { .. }
        | GameEvent::CreatureDestroyed { .. }
        | GameEvent::PermanentSacrificed { .. }
        | GameEvent::ControllerChanged { .. }
        | GameEvent::EffectResolved { .. }
        | GameEvent::Attached { .. }
        | GameEvent::Unattached { .. }
        | GameEvent::ContinuousEffectEnded { .. }
        | GameEvent::AttackersDeclared { .. }
        | GameEvent::BlockersDeclared { .. }
        | GameEvent::AttackerBecameBlocked { .. }
        | GameEvent::AttackerBecameBlockedByFilteredBlocker { .. }
        | GameEvent::CombatTaxPaid { .. }
        | GameEvent::CombatTaxDeclined { .. }
        | GameEvent::VehicleCrewed { .. }
        | GameEvent::Stationed { .. }
        | GameEvent::Saddled { .. }
        | GameEvent::ReplacementApplied { .. }
        | GameEvent::Transformed { .. }
        | GameEvent::Flipped { .. }
        | GameEvent::Specialized { .. }
        | GameEvent::DayNightChanged { .. }
        | GameEvent::TurnedFaceUp { .. }
        | GameEvent::TurnedFaceDown { .. }
        | GameEvent::CardsRevealed { .. }
        | GameEvent::ChosenNumbersRevealed { .. }
        | GameEvent::CombatDamageDealtToPlayer { .. }
        | GameEvent::PlayerEliminated { .. }
        | GameEvent::CrimeCommitted { .. }
        | GameEvent::Cycled { .. }
        | GameEvent::PlayerPerformedAction { .. }
        | GameEvent::CardPredicateGuessMade { .. }
        | GameEvent::FaceDilemmaPlaced { .. }
        | GameEvent::Regenerated { .. }
        | GameEvent::CreatureSuspected { .. }
        | GameEvent::CreatureNoLongerSuspected { .. }
        | GameEvent::Detained { .. }
        | GameEvent::BecamePrepared { .. }
        | GameEvent::BecameUnprepared { .. }
        | GameEvent::CaseSolved { .. }
        | GameEvent::ClassLevelGained { .. }
        | GameEvent::MonarchChanged { .. }
        | GameEvent::CityBlessingGained { .. }
        | GameEvent::EnduringStoryGained { .. }
        | GameEvent::DieRolled { .. }
        | GameEvent::DieRollIgnored { .. }
        | GameEvent::StartingPlayerContest { .. }
        | GameEvent::CoinFlipped { .. }
        | GameEvent::RingTemptsYou { .. }
        | GameEvent::RoomEntered { .. }
        | GameEvent::RoomDoorUnlocked { .. }
        | GameEvent::BecomesPlotted { .. }
        | GameEvent::DungeonCompleted { .. }
        | GameEvent::Planeswalked { .. }
        | GameEvent::ChaosEnsued { .. }
        | GameEvent::PlanarDieRolled { .. }
        | GameEvent::SchemeSetInMotion { .. }
        | GameEvent::SchemeAbandoned { .. }
        | GameEvent::InitiativeTaken { .. }
        | GameEvent::AttractionOpened { .. }
        | GameEvent::ContraptionAssembled { .. }
        | GameEvent::StickerPlaced { .. }
        | GameEvent::AttractionsRolledToVisit { .. }
        | GameEvent::AttractionVisited { .. }
        | GameEvent::ContraptionCranked { .. }
        | GameEvent::Firebend { .. }
        | GameEvent::Airbend { .. }
        | GameEvent::Earthbend { .. }
        | GameEvent::Waterbend { .. }
        | GameEvent::CompanionRevealed { .. }
        | GameEvent::CompanionMovedToHand { .. }
        | GameEvent::NinjutsuActivated { .. }
        | GameEvent::KeywordAbilityActivated { .. }
        | GameEvent::CreatureExploited { .. }
        | GameEvent::EnergyChanged { .. }
        | GameEvent::SpeedChanged { .. }
        | GameEvent::PlayerCounterChanged { .. }
        | GameEvent::ManaExpended { .. }
        | GameEvent::Clash { .. }
        | GameEvent::PhysicalContestStarted { .. }
        | GameEvent::PhysicalContestResolved { .. }
        | GameEvent::VoteCast { .. }
        | GameEvent::CardNamed { .. }
        | GameEvent::VoteResolved { .. }
        | GameEvent::PowerToughnessChanged { .. }
        | GameEvent::CascadeMissed { .. }
        | GameEvent::DebugActionUsed { .. }
        | GameEvent::DebugPermissionGranted { .. }
        | GameEvent::DebugPermissionRevoked { .. } => None,
    }
}

/// CR 508.3d: The declaring controller is fixed by the declaration snapshot.
/// Older events without snapshots can still read the live attacker.
pub(super) fn attack_declaration_controller(
    state: &GameState,
    records: &[crate::types::game_state::AttackDeclarationRecord],
    attacker: ObjectId,
) -> Option<PlayerId> {
    records
        .iter()
        .find(|record| record.object_id == attacker)
        .map(|record| record.lki.controller)
        .or_else(|| state.objects.get(&attacker).map(|object| object.controller))
}

/// Extract the relevant player from a trigger event.
pub fn extract_player_from_event(
    event: &crate::types::events::GameEvent,
    state: &GameState,
) -> Option<PlayerId> {
    use crate::types::events::GameEvent;
    match event {
        GameEvent::LifeChanged { player_id, .. } => Some(*player_id),
        // CR 106.4 + CR 605.1b: `ManaAdded` carries the player whose pool gained
        // the mana — equivalently, the player who tapped the source for mana.
        // For TapsForMana triggers (Fertile Ground / Wild Growth / Utopia Sprawl
        // and the wider "its controller adds…" Aura class), this is the
        // enchanted land's controller, which `PlayerFilter::TriggeringPlayer`
        // rebinds as the resolving ability's controller so the bonus mana
        // routes to the tapper even when the Aura is opponent-controlled.
        GameEvent::ManaAdded { player_id, .. } => Some(*player_id),
        // CR 106.12a + CR 605.1b: `TappedForMana` carries the player who tapped
        // the source for mana — the triggering player for `TapsForMana`.
        GameEvent::TappedForMana { player_id, .. } => Some(*player_id),
        GameEvent::CardsDrawn { player_id, .. } => Some(*player_id),
        GameEvent::CardDrawn { player_id, .. } => Some(*player_id),
        GameEvent::Discarded { player_id, .. } => Some(*player_id),
        // CR 701.17a: "that player" is the player whose library the card left.
        // CR 400.3 + CR 401.1: a library holds its owner's cards, so for a
        // library-resident card owner, controller and milling player coincide —
        // the same seat the `ZoneChanged` arm's `record.controller` answered.
        GameEvent::Milled { player_id, .. } => Some(*player_id),
        GameEvent::LandPlayed { player_id, .. } => Some(*player_id),
        GameEvent::SpellCast { controller, .. } => Some(*controller),
        // CR 602.2a: "Its controller is the player who activated the ability."
        // For "Whenever a player activates an ability, … deals 1 damage to that
        // player" triggers (Burning-Tree Shaman, Flamescroll Celebrant),
        // `TriggeringPlayer` / "that player" binds to the activating player
        // carried on the event.
        GameEvent::AbilityActivated { player_id, .. } => Some(*player_id),
        GameEvent::PermanentSacrificed { player_id, .. } => Some(*player_id),
        GameEvent::Attached {
            target: TargetRef::Player(player_id),
            ..
        }
        | GameEvent::Unattached {
            old_target: TargetRef::Player(player_id),
            ..
        } => Some(*player_id),
        GameEvent::Cycled { player_id, .. } => Some(*player_id),
        GameEvent::PlayerPerformedAction { player_id, .. } => Some(*player_id),
        GameEvent::CrimeCommitted { player_id, .. } => Some(*player_id),
        // Un-card touch: "that player" is the player who touched the object.
        GameEvent::ObjectTouched { player, .. } => Some(*player),
        GameEvent::PlayerEliminated { player_id, .. } => Some(*player_id),
        // CR 508.3d + CR 805.10b: A player-led occurrence carries that
        // player's declared attackers. Read the actor at declaration time.
        GameEvent::AttackersDeclared {
            attacker_ids,
            declaration_records,
            ..
        } => attacker_ids
            .iter()
            .find_map(|&id| attack_declaration_controller(state, declaration_records, id)),
        GameEvent::BecomesTarget {
            target,
            source_controller,
            ..
        } => match target {
            TargetRef::Player(player_id) => Some(*player_id),
            TargetRef::Object(_) => Some(*source_controller),
        },
        // CR 603.7c: "that player" for DamageDone triggers refers to the damaged player.
        GameEvent::DamageDealt { target, .. } => match target {
            TargetRef::Player(pid) => Some(*pid),
            TargetRef::Object(oid) => state.objects.get(oid).map(|obj| obj.controller),
        },
        // CR 120.1 + CR 510.2: Combat damage to a player binds `TriggeringPlayer`
        // / "that player" to the damaged player. Rev, Tithe Extractor's exile-top
        // effect must read the damaged opponent's library, not the ability
        // controller's.
        GameEvent::CombatDamageDealtToPlayer { player_id, .. } => Some(*player_id),
        // CR 500.2 + CR 603.7c: Phase-change triggers like "at the beginning of
        // each player's upkeep" bind "that player" / `TriggeringPlayer` to the
        // active player — the player whose phase is currently beginning.
        // Without this, Ruthless Winnower ("that player sacrifices a non-Elf
        // creature") would have no player anchor and the sacrifice filter
        // would match across all players.
        GameEvent::PhaseChanged { .. } => Some(state.active_player),
        GameEvent::PhaseChangedFor { player, .. } => Some(*player),
        // CR 603.6 + CR 109.4: For zone-change triggers ("whenever a creature
        // enters", "whenever an opponent's creature enters", "whenever a card
        // is put into a graveyard from anywhere"), the `TriggeringPlayer` /
        // "that player" referent is the moving object's controller as
        // recorded by the `ZoneChangeRecord` snapshot — preserved per CR
        // 603.10a so leaves-the-battlefield triggers still see the correct
        // controller after the object has transferred or left play. Without
        // this arm, ETB and dies-trigger sub-effects with `target:
        // TriggeringPlayer` fell back to the ability controller, hitting the
        // wrong player (Suture Priest #560).
        //
        // An owner-keyed head ("put into an opponent's / a player's graveyard ...
        // that player") names the graveyard's owner instead; the parser binds that
        // anaphor to `ParentTargetOwner` (`relative_player_scope_for_condition`), so
        // the subject ("that player loses ...") and "have that player ..." forms never
        // reach this controller reading (CR 400.3 + CR 608.2c). The object-position
        // "deals N damage to that player" form still does (known gap).
        GameEvent::ZoneChanged { record, .. } => Some(record.arrival.controller),
        // CR 122.1 + CR 603.7c: "that player" / `TriggeringPlayer` on a
        // counter-placement trigger is the player who put the counters.
        GameEvent::CounterAdded { actor, .. } => Some(*actor),
        _ => None,
    }
}

/// CR 603.2c: the distinct players named by `events`, in first-seen order.
pub(crate) fn distinct_event_players<'a>(
    state: &GameState,
    events: impl IntoIterator<Item = &'a GameEvent>,
) -> Vec<PlayerId> {
    let mut seen = HashSet::new();
    events
        .into_iter()
        .filter_map(|event| extract_player_from_event(event, state))
        .filter(|player| seen.insert(*player))
        .collect()
}

/// CR 603.2c + CR 608.2c: every player the triggering event names. A "one or
/// more" trigger's event carries several occurrences, so "those players" are all
/// of them. A `representative` that is not a member of `batch` was rebound on its
/// own, so it alone answers; without one there is no triggering event.
pub(crate) fn triggering_event_players(
    state: &GameState,
    representative: Option<&GameEvent>,
    batch: &[GameEvent],
) -> Vec<PlayerId> {
    match representative {
        Some(event) if batch.contains(event) => distinct_event_players(state, batch),
        representative => distinct_event_players(state, representative),
    }
}

/// The i32 reading of a trigger event's amount: the exact amount
/// (`extract_amount_from_event_exact`), saturated at the i32 limits (CR 107.1).
pub(crate) fn extract_amount_from_event(event: &crate::types::events::GameEvent) -> Option<i32> {
    extract_amount_from_event_exact(event).map(crate::game::arithmetic::i64_to_i32_saturating)
}

/// CR 603.2c: the amount a trigger event carries ("that many" / "that much"),
/// read at the width of the event's own field, so a u32 amount past i32::MAX
/// is whole.
/// Returns the quantity relevant to the event type (damage dealt, life
/// changed, etc.).
pub(crate) fn extract_amount_from_event_exact(
    event: &crate::types::events::GameEvent,
) -> Option<i64> {
    use crate::types::events::GameEvent;
    match event {
        // CR 120.1: the whole amount dealt.
        GameEvent::DamageDealt { amount, .. } => Some(i64::from(*amount)),
        // CR 615.5: Prevention effects' additional effects refer to the amount of
        // damage that was prevented. Exposing the prevented amount here lets
        // `EventContextAmount` resolve the "for each 1 damage prevented this way"
        // class (Phyrexian Hydra, Vigor, Stormwild Capridor, Hostility) when the
        // post-replacement follow-up resolves.
        GameEvent::DamagePrevented { amount, .. } => Some(i64::from(*amount)),
        GameEvent::LifeChanged { amount, .. } => Some(i64::from(*amount).abs()),
        GameEvent::CardsDrawn { count, .. } => Some(i64::from(*count)),
        // CR 122.1 + CR 107.1: counter counts are `u32` with no rules maximum;
        // "that many" is the true count.
        GameEvent::CounterAdded { count, .. } | GameEvent::CounterRemoved { count, .. } => {
            Some(i64::from(*count))
        }
        // CR 106.4 + CR 608.2i: Use the mana actually added in this resolution.
        GameEvent::ManaAbilityProduced {
            resolution: crate::types::events::ManaResolutionShare::WholeResolution { total },
            ..
        } => Some(i64::from(*total)),
        GameEvent::Discarded { .. } => Some(1),
        // CR 603.2c: one milled card per event.
        GameEvent::Milled { .. } => Some(1),
        // CR 508.1m + CR 603.2c: Batched attack-trigger context stores the
        // attackers that satisfied the trigger subject, so "that many" reads
        // the size of that contextual attack event.
        GameEvent::AttackersDeclared { attacker_ids, .. } => {
            Some(i64::try_from(attacker_ids.len()).unwrap_or(i64::MAX))
        }
        // CR 706.2 / CR 706.7: the final number of a die roll is its result. Lets
        // `EventContextAmount` resolve "where X is the result" pump effects. The
        // symbolic planar die has no numeric result (`None`, CR 901.9d), so such
        // effects ignore it.
        GameEvent::DieRolled { result, .. } => result.map(i64::from),
        // CR 120.1 + CR 510.2: total combat damage dealt simultaneously to this
        // player by the matching source set. For DamageDoneOnceByController triggers, this is
        // the filtered total stamped by matching_damage_done_once_by_controller_event.
        GameEvent::CombatDamageDealtToPlayer { total_damage, .. } => Some(i64::from(*total_damage)),
        _ => None,
    }
}

// --- Internal helpers ---

/// Find activated/triggered (non-mana) abilities on the stack as legal targets.
/// Mana abilities never go on the stack, so all ActivatedAbility/TriggeredAbility
/// entries are valid. Excludes the stack objects choosing these targets
/// (CR 115.5; see `TargetingStackObjects`).
fn add_stack_abilities(
    state: &GameState,
    filter: &TargetFilter,
    source_controller: PlayerId,
    source_id: ObjectId,
    target_ctx: &super::filter::FilterContext,
    targets: &mut Vec<TargetRef>,
) {
    let targeting = TargetingStackObjects::for_enumeration(state, source_id, target_ctx);
    for entry in &state.stack {
        if targeting.excludes(entry.id) {
            continue;
        }
        if stack_ability_matches_filter(state, entry, filter, source_controller, source_id) {
            targets.push(TargetRef::Object(entry.id));
        }
    }
}

pub(crate) fn stack_entry_matches_filter(
    state: &GameState,
    entry: &StackEntry,
    filter: &TargetFilter,
    source_controller: PlayerId,
    source_id: ObjectId,
) -> bool {
    let target_ctx =
        super::filter::FilterContext::from_source_with_controller(source_id, source_controller);
    stack_entry_matches_filter_with_context(
        state,
        entry,
        filter,
        source_controller,
        source_id,
        &target_ctx,
    )
}

/// Matches a stack entry from a triggered source without rebinding source-relative
/// filters to a later object at the same storage id.
pub(crate) fn stack_entry_matches_filter_for_trigger_source(
    state: &GameState,
    entry: &StackEntry,
    filter: &TargetFilter,
    source_context: &TriggerSourceContext,
) -> bool {
    let source_id = source_context.identity.reference.object_id;
    let target_ctx = super::filter::FilterContext::from_trigger_source(source_context);
    stack_entry_matches_filter_with_context(
        state,
        entry,
        filter,
        source_context.source_read(state).controller(),
        source_id,
        &target_ctx,
    )
}

fn stack_entry_matches_filter_with_context(
    state: &GameState,
    entry: &StackEntry,
    filter: &TargetFilter,
    source_controller: PlayerId,
    source_id: ObjectId,
    target_ctx: &super::filter::FilterContext,
) -> bool {
    match &entry.kind {
        StackEntryKind::Spell { .. } => {
            stack_spell_entry_matches_filter(state, entry, filter, target_ctx)
        }
        StackEntryKind::ActivatedAbility { .. }
        | StackEntryKind::TriggeredAbility { .. }
        | StackEntryKind::KeywordAction { .. } => {
            filter_targets_stack_abilities(filter)
                && stack_ability_matches_filter(state, entry, filter, source_controller, source_id)
        }
        // CR 112.1 + CR 113.3b: combat damage on the stack is neither a spell
        // nor an ability, so no filter can name it — not as a target and not as
        // a member of a non-targeting sweep. This arm is what forecloses the
        // CR 608.2b mass-counter path (`effects::counter::resolve_all` reaches
        // it through `stack_entry_matches_filter`), which has no other guard:
        // that sweep's object lookup answers `false` for an entry with no
        // `GameObject` rather than skipping it.
        StackEntryKind::CombatDamage { .. } => false,
    }
}

fn stack_ability_matches_filter(
    state: &GameState,
    entry: &StackEntry,
    filter: &TargetFilter,
    source_controller: PlayerId,
    source_id: ObjectId,
) -> bool {
    match filter {
        TargetFilter::StackAbility {
            controller,
            tag,
            kind,
        } => {
            // CR 113.3b / CR 113.3c: Activated and triggered abilities are
            // objects on the stack. Mana abilities do not reach the stack
            // (CR 605.3b), so every ability entry is a targetable stack ability.
            // CR 115.1: the optional `kind` narrowing restricts that set to the
            // one kind the effect's text names.
            //
            // Both the membership test and the kind narrowing come from
            // `StackEntryKind::matches_stack_ability_kind` — the single
            // authority shared with the CR 608.2b resolution recheck in
            // `game::filter`, so the two gates admit exactly the same entry
            // kinds. Keyword actions (equip / crew / saddle / station) classify
            // as Activated there per CR 702.6a / 702.122a / 702.171a / 702.184a.
            if !entry.kind.matches_stack_ability_kind(kind.as_ref()) {
                return false;
            }
            // CR 113.7a + CR 115.1: when a keyword-origin `tag` is required (e.g.
            // `AbilityTag::Backup` for "becomes the target of a backup ability"),
            // the stack ability must carry that tag. The ability exists on the
            // stack independently of its source, so the tag is read from the
            // resolved ability itself.
            if let Some(tag) = tag {
                if entry.ability().and_then(|a| a.context.ability_tag.as_ref()) != Some(tag) {
                    return false;
                }
            }
            stack_entry_controller_matches(entry, controller.as_ref(), source_controller)
        }
        TargetFilter::Typed(tf) => {
            if !tf.type_filters.is_empty()
                && !tf
                    .type_filters
                    .iter()
                    .all(|ty| matches!(ty, TypeFilter::Card))
            {
                return false;
            }
            if tf.controller.is_some()
                && !stack_entry_controller_matches(entry, tf.controller.as_ref(), source_controller)
            {
                return false;
            }
            tf.properties.iter().all(|property| match property {
                // CR 115.9a / CR 115.9c: "with a single target" counts what was
                // chosen as a target when the entry was put on the stack, as the
                // requirement says, not what it holds (CR 115.10a). Shared with
                // the spell arm (`single_target_count`).
                FilterProp::HasSingleTarget => entry.ability().is_some_and(|ability| {
                    super::filter::single_target_count(filter).is_some_and(|count| {
                        count.admits(&super::ability_utils::declared_targets_in_chain(ability))
                    })
                }),
                FilterProp::InZone { zone } => *zone == Zone::Stack,
                // CR 115.9b / CR 115.9c: "that targets [only] …" reads the
                // entry's chosen targets through the shared stack-target authority.
                FilterProp::Targets { filter } => super::filter::stack_entry_targets_satisfy(
                    state,
                    entry.id,
                    source_id,
                    Some(source_controller),
                    filter,
                    false,
                ),
                FilterProp::TargetsOnly { filter } => super::filter::stack_entry_targets_satisfy(
                    state,
                    entry.id,
                    source_id,
                    Some(source_controller),
                    filter,
                    true,
                ),
                _ => true,
            })
        }
        TargetFilter::And { filters } => filters.iter().all(|filter| {
            stack_ability_matches_filter(state, entry, filter, source_controller, source_id)
        }),
        TargetFilter::Or { filters } => filters.iter().any(|filter| {
            stack_ability_matches_filter(state, entry, filter, source_controller, source_id)
        }),
        TargetFilter::Not { filter } => {
            !stack_ability_matches_filter(state, entry, filter, source_controller, source_id)
        }
        TargetFilter::Any => true,
        _ => false,
    }
}

fn stack_entry_controller_matches(
    entry: &StackEntry,
    controller: Option<&ControllerRef>,
    source_controller: PlayerId,
) -> bool {
    let Some(controller) = controller else {
        return true;
    };
    let is_you = entry.controller == source_controller;
    // ENGINE CONTRACT (not a rules requirement): EXHAUSTIVE, no `_`, so a new
    // `ControllerRef` variant fails to compile here rather than silently joining
    // the fail-closed tail. The prior wildcard swallowed every variant beyond the
    // two below, which is how `SpecificPlayer` came to make a supported
    // controller scope match NOTHING for the stack-ability class.
    match controller {
        ControllerRef::You => is_you,
        ControllerRef::Opponent => !is_you,
        // ENGINE CONTRACT: `SpecificPlayer` already carries the stored player id,
        // so this predicate compares it with the stack entry's stored controller.
        // No rules lookup is involved — unlike its siblings it needs none of the
        // ability/event context this function lacks.
        ControllerRef::SpecificPlayer { id } => entry.controller == *id,
        // Every remaining scope needs context this function does not receive (no
        // `GameState`, no resolving `ResolvedAbility`, no triggering event), so
        // they stay fail-closed — but named, so the claim is per-variant rather
        // than a blanket wildcard.
        ControllerRef::ScopedPlayer
        | ControllerRef::TargetPlayer
        | ControllerRef::TargetOpponent
        | ControllerRef::DeclaredPlayer { .. }
        | ControllerRef::ParentTargetController
        | ControllerRef::EventTargetController
        | ControllerRef::ParentTargetOwner
        | ControllerRef::DefendingPlayer { .. }
        | ControllerRef::SourceChosenPlayer
        | ControllerRef::ChosenPlayer { .. }
        | ControllerRef::TriggeringPlayer
        | ControllerRef::EnchantedPlayer
        // The active player (CR 102.1: "the player whose turn it is") is
        // resolvable in principle, but only from `GameState`, which this function
        // is not given — so it fails closed with the rest for that engine reason,
        // not a rules one.
        | ControllerRef::ActivePlayer => false,
    }
}

/// Enumerate legal targets among `object_ids`, all of which are being read out of
/// `zone`.
///
/// CR 109.5 + CR 108.4 + CR 108.4a + CR 400.3: `zone` is not bookkeeping — it selects
/// the ownership semantics the filter is evaluated under, via
/// `filter::matches_target_filter_for_zone`. A player-scoped query on a hand,
/// library, or graveyard ("target creature card from YOUR graveyard") is an
/// ownership claim as a matter of rule: a card has a controller only when it
/// represents a permanent or spell, and CR 108.4a uses the owner when it has none.
/// Cards in those zones are neither, so CR 109.5 resolves "your" to the owner.
/// CR 400.3 fixes which zones those are.
///
/// Matching them against `obj.controller` excluded a card from its OWN owner's
/// query whenever a control-change effect left a stale controller behind.
/// `zones::apply_zone_exit_cleanup` already resets `controller` back to the
/// owner fallback on the way into these zones, but this owner-scoped match is
/// defence-in-depth for a hand-built or serialized state where the two have
/// diverged — the state `effects::change_zone` documents at its own site, for a
/// creature stolen via Mind Control that dies into its owner's graveyard. Exile
/// keeps controller matching deliberately; see `filter::is_owner_scoped_zone`
/// for why.
fn add_zone_targets(
    state: &GameState,
    zone: Zone,
    object_ids: impl IntoIterator<Item = ObjectId>,
    filter: &TargetFilter,
    source: &BattlefieldTargetingSource<'_>,
    target_ctx: &super::filter::FilterContext,
    targets: &mut Vec<TargetRef>,
) {
    for obj_id in object_ids {
        // CR 601.2a + CR 601.2c: a spell being cast is on the stack, not in this zone, while its targets are chosen.
        if crate::game::casting::is_spell_being_cast(state, obj_id) {
            continue;
        }
        if super::filter::matches_target_filter_for_zone(state, obj_id, zone, filter, target_ctx) {
            let obj = match state.objects.get(&obj_id) {
                Some(o) => o,
                None => continue,
            };
            if can_target_off_battlefield(obj, source, state) {
                targets.push(TargetRef::Object(obj_id));
            }
        }
    }
}

fn add_stack_spells(
    state: &GameState,
    filter: &TargetFilter,
    source_id: ObjectId,
    source: &BattlefieldTargetingSource<'_>,
    target_ctx: &super::filter::FilterContext,
    targets: &mut Vec<TargetRef>,
) {
    for entry in stack_spell_target_candidates(state, source_id, target_ctx) {
        if !stack_spell_entry_matches_filter(state, entry, filter, target_ctx) {
            continue;
        }

        let obj = match state.objects.get(&entry.id) {
            Some(o) => o,
            None => continue,
        };
        if can_target_off_battlefield(obj, source, state) {
            targets.push(TargetRef::Object(entry.id));
        }
    }
}

fn stack_spell_target_candidates<'a>(
    state: &'a GameState,
    source_id: ObjectId,
    target_ctx: &super::filter::FilterContext,
) -> impl Iterator<Item = &'a StackEntry> {
    let targeting = TargetingStackObjects::for_enumeration(state, source_id, target_ctx);
    targetable_stack_spell_entries(state).filter(move |entry| !targeting.excludes(entry.id))
}

/// CR 115.5: "A spell or ability on the stack is an illegal target for itself."
/// The stack objects this enumeration never offers.
#[derive(Clone, Copy)]
struct TargetingStackObjects {
    /// The stack entry named by the enumeration's source: CR 115.7d, a stack
    /// entry whose targets are being changed; CR 601.2a, a spell being cast
    /// (its object id is its entry id); CR 603.12 + CR 608.2n, the instant or
    /// sorcery spell whose resolution created a reflexive trigger (the
    /// trigger's source), which leaves the stack as the final part of its
    /// resolution, before that trigger is put on the stack.
    /// CR 400.7: if the ability's source has moved zones, `source_id` names a
    /// new object, so no entry is named.
    announced: Option<ObjectId>,
    /// CR 603.3 + CR 603.3d: a triggered ability is the topmost stack object
    /// while its targets are chosen (push-first construction).
    constructing_trigger: Option<ObjectId>,
}

impl TargetingStackObjects {
    fn for_enumeration(
        state: &GameState,
        source_id: ObjectId,
        target_ctx: &super::filter::FilterContext,
    ) -> Self {
        if let Some(context) = target_ctx.stack_trigger_context {
            return Self {
                announced: Some(context.entry_id),
                constructing_trigger: None,
            };
        }
        let announced = (target_ctx.trigger_source.is_none()
            && target_ctx
                .ability
                .is_none_or(|ability| ability.source_is_current(state)))
        .then_some(source_id);
        // CR 603.3 + CR 603.3d + CR 115.5: the trigger under construction is
        // already the topmost stack object while its own targets are chosen; it
        // is excluded only from enumerations for its own source, never from
        // another source's.
        let constructing_trigger = super::triggers::trigger_entry_under_construction(state)
            .filter(|entry| {
                matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                    && entry.source_id == source_id
            })
            .map(|entry| entry.id);
        Self {
            announced,
            constructing_trigger,
        }
    }

    fn excludes(self, id: ObjectId) -> bool {
        self.announced == Some(id) || self.constructing_trigger == Some(id)
    }
}

/// CR 110.1 + CR 113.6: targeting restrictions for an object that is not a
/// permanent — a spell on the stack, or a card in a graveyard, exile, a hand or
/// a library.
///
/// Shroud (CR 702.18a), hexproof (CR 702.11b, CR 702.11d) and protection
/// (CR 702.16b) are worded for "this permanent" (or "permanent or player"), a
/// permanent is a card or token on the battlefield (CR 110.1), and CR 113.6 has
/// a creature card's abilities usually function only on the battlefield, so
/// none of them restricts targeting anywhere else: Counterspell targets Narset,
/// Enlightened Master (hexproof) on the stack, Disallow targets a
/// protection-from-blue creature spell, and Unearth targets a
/// protection-from-black creature card in the graveyard. Only a
/// `StaticMode::CantBeTargeted` still applies: one on the candidate itself
/// (CR 113.6b: it functions only in the zones it names), or one on a
/// battlefield object (CR 113.6: its source functions on the battlefield) whose
/// `affected` filter names the candidate's zone — Ground Seal's "cards in
/// graveyards can't be the targets of spells or abilities".
fn can_target_off_battlefield(
    obj: &crate::game::game_object::GameObject,
    source: &BattlefieldTargetingSource<'_>,
    state: &GameState,
) -> bool {
    !own_cant_be_targeted_prohibits_within(obj, source, state)
        && !functioning_static_cant_be_targeted_prohibits(obj, source, state)
}

/// CR 702.18a + CR 702.11b + CR 109.5 + CR 113.6b: whether a
/// `StaticMode::CantBeTargeted` on `obj` itself — self-referential or granted
/// onto it, and functioning in its current zone (`active_static_definitions`
/// applies the zone-of-function gate; an empty `active_zones` means battlefield
/// only) — prohibits `source_controller` from targeting `obj`.
///
/// A static whose `affected` filter names some other object (Shielding Plax's
/// "enchanted creature") does not protect its own source; it applies to `obj`
/// only when `obj` matches that filter and the static's condition holds. `who`
/// is scoped from the static's controller (CR 109.5): `obj`'s controller for a
/// printed ability of `obj`, or the granting source's controller for one
/// grafted onto it (`StaticDefinition::source_controller`). The one read of `obj`'s own targeting
/// prohibition for both the permanent check ([`can_target_from`])
/// and the off-battlefield check ([`can_target_off_battlefield`]).
///
/// This entry point names no source, so a prohibition limited to a source quality
/// (Species 8472) never applies here.
pub fn own_cant_be_targeted_prohibits(
    obj: &crate::game::game_object::GameObject,
    source_controller: PlayerId,
    state: &GameState,
) -> bool {
    let source = BattlefieldTargetingSource {
        controller: source_controller,
        protection: TargetingProtectionSource {
            stack_ability_controller: None,
            characteristics: ProtectionSourceRef::NameOnly,
            name: None,
            class: StackObjectClass::Spell,
        },
        ignores_hexproof: false,
        cant_be_targeted: cant_be_targeted_grants(state),
    };
    own_cant_be_targeted_prohibits_within(obj, &source, state)
}

/// [`own_cant_be_targeted_prohibits`] for the source of a target enumeration.
fn own_cant_be_targeted_prohibits_within(
    obj: &crate::game::game_object::GameObject,
    source: &BattlefieldTargetingSource<'_>,
    state: &GameState,
) -> bool {
    // CR 611.2c + CR 613.11: a resolution-created prohibition is read straight off
    // its transient effect, never from `obj`'s abilities.
    transient_cant_be_targeted_prohibits(state, &source.cant_be_targeted, obj, source.controller)
        || super::functioning_abilities::active_static_definitions(state, obj).any(|def| {
            let crate::types::statics::StaticMode::CantBeTargeted { ref who, ref by } = def.mode
            else {
                return false;
            };
            let applies = match def.affected {
                None | Some(TargetFilter::SelfRef) => true,
                Some(ref filter) => {
                    crate::game::filter::matches_target_filter(
                        state,
                        obj.id,
                        filter,
                        &crate::game::filter::FilterContext::from_source(state, obj.id),
                    ) && super::static_abilities::static_condition_matches_context(
                        state,
                        obj.id,
                        obj.controller,
                        def,
                        &super::static_abilities::StaticCheckContext {
                            target_id: Some(obj.id),
                            ..Default::default()
                        },
                    )
                }
            };
            // CR 109.5: "your" is scoped from the static's controller — for a
            // static granted onto `obj` (Vines of Vastwood) the granting source's
            // controller, anchored at graft time, not `obj`'s.
            let static_controller = def.source_controller.unwrap_or(obj.controller);
            applies
                && super::static_abilities::prohibition_scope_matches_player_anchored(
                    who,
                    source.controller,
                    obj,
                    static_controller,
                    state,
                )
                && source.is_covered_by(by.as_ref(), obj, static_controller, state)
        })
}

/// CR 608.2g: expose a parked resolving spell only while its object is still
/// on the stack, without duplicating entries that are already live there.
pub(crate) fn targetable_stack_spell_entries(
    state: &GameState,
) -> impl Iterator<Item = &StackEntry> {
    state
        .stack
        .iter()
        .chain(state.resolving_stack_entry.iter().filter(move |entry| {
            matches!(entry.kind, StackEntryKind::Spell { .. })
                && state
                    .objects
                    .get(&entry.id)
                    .is_some_and(|obj| obj.zone == Zone::Stack)
                && !state.stack.iter().any(|live| live.id == entry.id)
        }))
}

fn stack_spell_entry_matches_filter(
    state: &GameState,
    entry: &StackEntry,
    filter: &TargetFilter,
    target_ctx: &super::filter::FilterContext,
) -> bool {
    if !matches!(entry.kind, StackEntryKind::Spell { .. }) {
        return false;
    }

    let single_target = super::filter::single_target_count(filter);
    let targets = entry
        .ability()
        .map(super::ability_utils::declared_targets_in_chain)
        .unwrap_or_default();

    // CR 115.9a / CR 115.9c: a single target, counted as the requirement says.
    if single_target.is_some_and(|count| !count.admits(&targets)) {
        return false;
    }

    // CR 115.9b: "that targets [X]", with "you" read from
    // `target_ctx` — the looking ability's controller (CR 109.5).
    if super::filter::extract_targets(filter).is_some_and(|constraint| {
        !super::filter::entry_targets_satisfy(state, entry, target_ctx, &constraint, false)
    }) {
        return false;
    }

    stack_spell_matches_filter(state, entry.id, filter, target_ctx)
}

fn stack_spell_matches_filter(
    state: &GameState,
    object_id: ObjectId,
    filter: &TargetFilter,
    ctx: &super::filter::FilterContext,
) -> bool {
    match filter {
        TargetFilter::StackSpell => true,
        TargetFilter::StackAbility { .. } => false,
        TargetFilter::Typed(_) => {
            super::filter::matches_target_filter(state, object_id, filter, ctx)
        }
        TargetFilter::And { filters } => filters
            .iter()
            .all(|filter| stack_spell_matches_filter(state, object_id, filter, ctx)),
        TargetFilter::Or { filters } => filters
            .iter()
            .any(|filter| stack_spell_matches_filter(state, object_id, filter, ctx)),
        TargetFilter::Not { filter } => !stack_spell_matches_filter(state, object_id, filter, ctx),
        other => super::filter::matches_target_filter(state, object_id, other, ctx),
    }
}

pub(super) fn target_filter_reads_cast_transition(filter: &TargetFilter, origin: Zone) -> bool {
    if let TargetFilter::And { filters } | TargetFilter::Or { filters } = filter {
        return filters
            .iter()
            .any(|filter| target_filter_reads_cast_transition(filter, origin));
    }
    // CR 601.2a + CR 115.5: A StackSpell candidate leaf gains only the
    // proposed spell, which the candidate iterator excludes. The shared
    // walker still sees StackSpell inside contextual predicates and quantities.
    !matches!(filter, TargetFilter::StackSpell)
        && (super::layers::target_filter_reads_zone(filter, origin)
            || super::layers::target_filter_reads_zone(filter, Zone::Stack)
            || filter_targets_stack_spells(filter))
}

fn filter_targets_stack_spells(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::StackSpell => true,
        TargetFilter::Typed(TypedFilter {
            type_filters,
            properties,
            ..
        }) => {
            let in_stack = properties
                .iter()
                .any(|p| matches!(p, FilterProp::InZone { zone } if *zone == Zone::Stack));
            in_stack || type_filters.contains(&TypeFilter::Card)
        }
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(filter_targets_stack_spells)
        }
        TargetFilter::Not { filter } => filter_targets_stack_spells(filter),
        _ => false,
    }
}

fn filter_targets_stack_abilities(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::StackAbility { .. } => true,
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(filter_targets_stack_abilities)
        }
        TargetFilter::Not { filter } => filter_targets_stack_abilities(filter),
        _ => false,
    }
}

fn add_players(
    state: &GameState,
    targets: &mut Vec<TargetRef>,
    source_controller: PlayerId,
    protection_source: TargetingProtectionSource<'_>,
) {
    // CR 115.1: one authority for player-target legality — existence (CR 800.4:
    // multiplayer games continue after players leave, + CR 102.1: a player is one of the
    // people in the game; player phasing per the CR 702.26b MIRROR) plus the
    // targeting-only exclusions (CR 702.11c hexproof / CR 702.18a shroud /
    // CR 702.16b protection). CR 608.2b's illegal-target fizzle still applies on
    // resolution; this is the announcement-time legal set.
    for player in &state.players {
        if !player_is_legal_target_from(state, player.id, source_controller, protection_source) {
            continue;
        }
        targets.push(TargetRef::Player(player.id));
    }
}

#[derive(Clone, Copy)]
struct TargetingProtectionSource<'a> {
    // CR 113.8: carried ability controller for announcement and stack-ability rechecks.
    stack_ability_controller: Option<PlayerId>,
    characteristics: ProtectionSourceRef<'a>,
    name: Option<&'a str>,
    // Only the spell/ability split is authoritative; see `targeting_object_class`.
    class: StackObjectClass,
}

/// CR 112.1 + CR 113.3b-c: whether what is targeting is a spell or an ability. A
/// bound stack entry answers for itself. Otherwise the ability's own pins do,
/// wherever its source is now: every activated or triggered ability has its source's
/// incarnation from its creation or stack placement on, and no spell does. A permanent
/// with no ability context (an Equip being announced) is an ability's source too. The
/// fallbacks can't tell a triggered ability from an activated one, so don't read the kind.
fn targeting_object_class(
    state: &GameState,
    id: ObjectId,
    context: &super::filter::FilterContext<'_>,
) -> StackObjectClass {
    if let Some(stack_object) = context.stack_trigger_context {
        return stack_object.class;
    }
    let ability = context.ability;
    if context.trigger_source.is_some()
        || ability.is_some_and(|ability| ability.trigger_source.is_some())
    {
        return StackObjectClass::Ability(StackAbilityKind::Triggered);
    }
    let pinned = ability.is_some_and(|ability| {
        ability.announced_source_incarnation.is_some()
            || ability.source_incarnation.is_some()
            || ability.kind == AbilityKind::Activated
    });
    if pinned
        || state
            .objects
            .get(&id)
            .is_some_and(|object| object.zone == Zone::Battlefield)
    {
        return StackObjectClass::Ability(StackAbilityKind::Activated);
    }
    StackObjectClass::Spell
}

impl<'a> TargetingProtectionSource<'a> {
    fn from_context(
        state: &'a GameState,
        controller: PlayerId,
        id: ObjectId,
        context: &super::filter::FilterContext<'a>,
    ) -> Self {
        use crate::game::keywords::protection_source;
        use crate::types::game_state::TriggerSourceRead;

        let class = targeting_object_class(state, id, context);
        // A source-less ability can still carry trigger provenance (a one-time
        // boon's creator). It is not a source for CR 702.16b protection.
        if id == ObjectId(0) {
            return Self {
                stack_ability_controller: None,
                characteristics: ProtectionSourceRef::NameOnly,
                name: None,
                class,
            };
        }

        let read_unpinned = || {
            let live = state.targeting_source_object(id);
            #[expect(clippy::disallowed_methods, reason = "latest incarnation")]
            let name = if live.is_none() {
                state.lki_by_incarnation.get(&id).and_then(|history| {
                    history
                        .iter()
                        .max_by_key(|(&inc, _)| inc)
                        .map(|(_, exit)| exit.name.as_str())
                })
            } else {
                None
            };
            (
                live.map_or(ProtectionSourceRef::NameOnly, ProtectionSourceRef::Live),
                name,
            )
        };

        // CR 608.2b + CR 608.2h + CR 400.7: A departed ability source is
        // read as it last was in its original zone, not at its current ID.
        // Prefer the activation epoch: paying the cost can itself move the source.
        // A reflexive trigger may carry only the incarnation of its source.
        let (characteristics, name, stack_ability_controller) = if let Some(source) = context
            .trigger_source
            .filter(|source| source.identity.reference.object_id == id)
        {
            let characteristics = match source.source_read(state) {
                TriggerSourceRead::ExactLive(object) => ProtectionSourceRef::Live(object),
                TriggerSourceRead::Latched(latched) => {
                    let reference = latched.identity.reference;
                    ProtectionSourceRef::Lki(
                        super::filter::exit_lki_for_incarnation(
                            state,
                            reference.object_id,
                            reference.incarnation,
                        )
                        .unwrap_or(&latched.lki),
                    )
                }
            };
            // CR 603.3a + CR 702.16k: ordinary trigger control is fixed at triggering;
            // protection reads the carried ability controller, not relative filter scope.
            (
                characteristics,
                None,
                Some(
                    context
                        .ability
                        .map_or(controller, |ability| ability.controller),
                ),
            )
        } else if let Some((ability, incarnation)) = context.ability.and_then(|ability| {
            ability
                .announced_source_incarnation
                .or(ability.source_incarnation)
                .map(|incarnation| (ability, incarnation))
        }) {
            // The fallback is for a source with no exit record: one that left a
            // library or the command zone, or one from a save written before hand
            // exits were recorded.
            let (characteristics, name) =
                match protection_source(state, Some(id), Some(incarnation)) {
                    ProtectionSourceRef::NameOnly => read_unpinned(),
                    source => (source, None),
                };
            // CR 602.2a + CR 702.16k: a relative filter may override the
            // enumeration controller, but protection still reads the activator.
            (characteristics, name, Some(ability.controller))
        } else {
            let (characteristics, name) = read_unpinned();
            (characteristics, name, None)
        };
        Self {
            stack_ability_controller,
            characteristics,
            name,
            class,
        }
    }
}

struct BattlefieldTargetingSource<'a> {
    controller: PlayerId,
    protection: TargetingProtectionSource<'a>,
    ignores_hexproof: bool,
    cant_be_targeted: Vec<CantBeTargetedGrant<'a>>,
}

impl<'a> BattlefieldTargetingSource<'a> {
    fn new(
        state: &'a GameState,
        controller: PlayerId,
        protection: TargetingProtectionSource<'a>,
    ) -> Self {
        Self {
            controller,
            protection,
            ignores_hexproof: crate::game::static_abilities::player_ignores_hexproof(
                state, controller,
            ),
            cant_be_targeted: cant_be_targeted_grants(state),
        }
    }

    /// CR 113.7 + CR 109.5: whether a `StaticMode::CantBeTargeted` limited to `by`
    /// covers this source. `bearer` is the protected object and `static_controller`
    /// the "you" of "sources your opponents control".
    fn is_covered_by(
        &self,
        by: Option<&TargetFilter>,
        bearer: &crate::game::game_object::GameObject,
        static_controller: PlayerId,
        state: &GameState,
    ) -> bool {
        let Some(by) = by else {
            return true;
        };
        let Some((targeter, quality)) = targeting_source_quality(by) else {
            return false;
        };
        let source = &self.protection;
        let is_ability = matches!(source.class, StackObjectClass::Ability(_));
        if targeter == ProhibitedTargeter::AbilitiesOnly && !is_ability {
            return false;
        }
        // The source's controller is not always the ability's (CR 113.8): Word of
        // Seizing on an Icy Manipulator whose ability is already on the stack.
        if quality.controller.is_some() {
            let controller = is_ability
                .then(|| source.characteristics.controller())
                .flatten()
                .unwrap_or(self.controller);
            if !super::players::is_opponent(state, static_controller, controller) {
                return false;
            }
        }
        let quality = ProtectionTarget::Filter(TargetFilter::Typed(TypedFilter {
            controller: None,
            ..quality.clone()
        }));
        crate::game::keywords::matching_protection_quality_with_controller(
            state,
            &quality,
            crate::game::keywords::ProtectionBearer::Object(bearer),
            Some(source.characteristics),
            None,
            None,
        )
        .is_some()
    }
}

fn battlefield_target_is_legal(
    state: &GameState,
    target: ObjectId,
    filter: &TargetFilter,
    ctx: &super::filter::FilterContext,
    source: &BattlefieldTargetingSource,
) -> bool {
    super::filter::matches_target_filter(state, target, filter, ctx)
        && state.objects.get(&target).is_some_and(|object| {
            object.is_phased_in_permanent() && can_target_from(object, source, state)
        })
}

/// CR 608.2b + CR 400.7: the battlefield target must still be the announced
/// object. A departed source contributes its last known characteristics, and
/// `class` says what is targeting, which such a source can't.
pub(crate) fn pinned_battlefield_target_is_legal(
    state: &GameState,
    target: ObjectIncarnationRef,
    filter: &TargetFilter,
    controller: PlayerId,
    source_id: ObjectId,
    characteristics: ProtectionSourceRef<'_>,
    class: StackObjectClass,
) -> bool {
    let ctx = super::filter::FilterContext::from_source_with_controller(source_id, controller);
    let protection = TargetingProtectionSource {
        stack_ability_controller: Some(controller),
        characteristics,
        name: None,
        class,
    };
    let source = BattlefieldTargetingSource::new(state, controller, protection);
    target.is_current(state)
        && battlefield_target_is_legal(state, target.object_id, filter, &ctx, &source)
}

/// CR 702.6a + CR 113.7a: the target of a stack Equip ability is a creature its
/// controller controls and can target using the pinned Equipment's characteristics.
/// Equip stays an activated ability wherever the Equipment is now.
pub(super) fn equip_target_is_legal(
    state: &GameState,
    target: ObjectIncarnationRef,
    controller: PlayerId,
    equipment: ObjectIncarnationRef,
    source: ProtectionSourceRef<'_>,
) -> bool {
    pinned_battlefield_target_is_legal(
        state,
        target,
        &TargetFilter::equip_target(),
        controller,
        equipment.object_id,
        source,
        StackObjectClass::Ability(StackAbilityKind::Activated),
    )
}

/// Full battlefield targeting check: shroud + hexproof + protection (CR 702.16b).
#[cfg(test)]
fn can_target(
    obj: &crate::game::game_object::GameObject,
    source_controller: PlayerId,
    source_id: ObjectId,
    source_ignores_hexproof: bool,
    state: &GameState,
) -> bool {
    let context =
        super::filter::FilterContext::from_source_with_controller(source_id, source_controller);
    let protection =
        TargetingProtectionSource::from_context(state, source_controller, source_id, &context);
    let source = BattlefieldTargetingSource {
        ignores_hexproof: source_ignores_hexproof,
        controller: source_controller,
        protection,
        cant_be_targeted: cant_be_targeted_grants(state),
    };
    can_target_from(obj, &source, state)
}

/// CR 113.6 + CR 113.6b: whether a functioning `StaticMode::CantBeTargeted` of
/// some OTHER object (Shielding Plax, Ground Seal, an anthem-style "creatures you
/// control" restriction) prohibits `source` from targeting `obj`. The
/// static's source functions where its own zones of function say (the battlefield
/// by default); `obj` may be anywhere. The single scan authority for both
/// [`can_target_from`] (battlefield) and
/// [`can_target_off_battlefield`] (stack, graveyard, exile, ...).
///
/// CR 109.2 + CR 109.2a: a filter that names no zone ("creatures you control",
/// "enchanted creature") describes permanents on the battlefield, so for an
/// off-battlefield `obj` a static applies only when its `affected` filter
/// explicitly names `obj`'s current zone ("cards in graveyards").
fn functioning_static_cant_be_targeted_prohibits(
    obj: &crate::game::game_object::GameObject,
    source: &BattlefieldTargetingSource<'_>,
    state: &GameState,
) -> bool {
    if !super::functioning_abilities::static_kind_present(
        state,
        crate::types::statics::StaticModeKind::CantBeTargeted,
    ) {
        return false;
    }
    super::functioning_abilities::game_functioning_statics(state).any(|(source_obj, def)| {
        let crate::types::statics::StaticMode::CantBeTargeted { ref who, ref by } = def.mode else {
            return false;
        };
        let Some(ref filter) = def.affected else {
            return false;
        };
        // CR 109.2 + CR 109.2a: off the battlefield, `obj` can match only a
        // conjunctive clause of the filter that positively names its zone; a bare
        // clause means battlefield permanents, whatever its siblings say. A static
        // with no off-battlefield clause costs one cheap expansion.
        let applies_to_obj = |filter: &TargetFilter| {
            crate::game::filter::matches_target_filter(
                state,
                obj.id,
                filter,
                &crate::game::filter::FilterContext::from_source(state, source_obj.id),
            )
        };
        let filter_applies = if obj.zone == Zone::Battlefield {
            applies_to_obj(filter)
        } else {
            filter
                .clauses_naming_zone(obj.zone)
                .iter()
                .any(applies_to_obj)
        };
        let static_controller = def.source_controller.unwrap_or(source_obj.controller);
        filter_applies
            && super::static_abilities::static_condition_matches_context(
                state,
                source_obj.id,
                source_obj.controller,
                def,
                &super::static_abilities::StaticCheckContext {
                    target_id: Some(obj.id),
                    ..Default::default()
                },
            )
            && super::static_abilities::prohibition_scope_matches_player_anchored(
                who,
                source.controller,
                source_obj,
                static_controller,
                state,
            )
            && source.is_covered_by(by.as_ref(), obj, static_controller, state)
    })
}

/// CR 702.16b + CR 608.2h: Full battlefield targeting check taking an optional source name
/// into account for `ProtectionTarget::ChosenCardName`.
fn can_target_from(
    obj: &crate::game::game_object::GameObject,
    source: &BattlefieldTargetingSource,
    state: &GameState,
) -> bool {
    let source_controller = source.controller;
    // CR 702.18a: Shroud prevents targeting by any player.
    if obj.has_keyword(&Keyword::Shroud) {
        return false;
    }
    // CR 702.11b: An "ignore hexproof" effect bypasses Hexproof / Hexproof from
    // [quality] only — never Shroud. Two distinct scopings:
    //   - player-scoped (Detection Tower): the targeting source's controller may
    //     target any permanent "as though it didn't have hexproof". This half is
    //     target-invariant, so callers hoist it ONCE per enumeration and thread the
    //     result in as `source_ignores_hexproof`.
    //   - object-scoped (Nowhere to Run, Glaring Spotlight): specific permanents
    //     matching a static's `affected` filter may be targeted as though they
    //     had no hexproof. Whose spells and abilities benefit depends on the
    //     static's `bypass_beneficiary` (CR 609.4): unqualified (Nowhere to Run)
    //     opens the permanents to ANY player; a "you control" qualifier (Glaring
    //     Spotlight) restricts the bypass to the static controller. This half is
    //     per-object (and now per-source-controller) and stays inside the loop.
    let ignores_hexproof = source.ignores_hexproof
        || crate::game::static_abilities::target_ignores_hexproof(state, obj.id, source_controller);
    // CR 702.11b + CR 102.3: Hexproof on a permanent prevents targeting by opponents.
    if !ignores_hexproof
        && obj.has_keyword(&Keyword::Hexproof)
        && super::players::is_opponent(state, obj.controller, source_controller)
    {
        return false;
    }
    // CR 702.11d + CR 102.3: "Hexproof from [quality]" prevents targeting by opponents' sources
    // with the matching quality. CR 702.11e: IgnoreHexproof bypasses this.
    if !ignores_hexproof && super::players::is_opponent(state, obj.controller, source_controller) {
        for kw in &obj.keywords {
            if let Keyword::HexproofFrom(ref filter) = kw {
                if crate::game::keywords::source_ref_matches_hexproof_filter(
                    filter,
                    source.protection.characteristics,
                ) {
                    return false;
                }
            }
        }
    }
    // Per-object (depends on `obj`) — correctly NOT hoisted out of the enumeration loop.
    if crate::game::keywords::protection_prevents_from_source(
        state,
        obj,
        source.protection.characteristics,
        source.protection.name,
        source.protection.stack_ability_controller,
    ) {
        return false;
    }
    // CR 702.18a / CR 702.11b / CR 109.5: A static "can't be the target of spells or abilities
    // [your opponents control]" is modeled as `StaticMode::CantBeTargeted { who, by }`.
    // 1. Direct on `obj` (self-referential or granted). Per-object (reads
    // `obj`'s own static definitions) — correctly NOT hoisted.
    if own_cant_be_targeted_prohibits_within(obj, source, state) {
        return false;
    }

    // 2. Statics of other battlefield objects (e.g. Shielding Plax on an enchanted creature).
    if functioning_static_cant_be_targeted_prohibits(obj, source, state) {
        return false;
    }
    // CR 702.21a: Ward is a triggered ability, not a targeting restriction.
    // Targeting is legal; the ward trigger fires via process_triggers() and
    // counters the spell/ability unless the opponent pays the ward cost.
    // TODO(CR 115.7): Retargeting (Willbender-style) not implemented.
    true
}

/// CR 400.1: Returns all object IDs in the given zone.
///
/// Per-player zones (Hand, Library, Graveyard) are aggregated across all players.
/// Shared zones (Battlefield, Exile, Stack, Command) return the global list.
///
/// CR 702.26b: Phased-out battlefield permanents are treated as though they
/// don't exist — excluded from the `Zone::Battlefield` listing. Zones other
/// than battlefield can't contain phased-out permanents (phasing is a
/// battlefield-only status, CR 702.26d).
pub(crate) fn zone_object_ids(state: &GameState, zone: Zone) -> Vec<ObjectId> {
    match zone {
        Zone::Battlefield => state
            .battlefield
            .iter()
            .copied()
            .filter(|id| state.objects.get(id).is_some_and(|obj| obj.is_phased_in()))
            .collect(),
        Zone::Stack => state.stack.iter().map(|e| e.id).collect(),
        Zone::Exile => state.exile.iter().copied().collect(),
        Zone::Graveyard => state
            .players
            .iter()
            .flat_map(|p| p.graveyard.iter().copied())
            .collect(),
        Zone::Hand => state
            .players
            .iter()
            .flat_map(|p| p.hand.iter().copied())
            .collect(),
        Zone::Library => state
            .players
            .iter()
            .flat_map(|p| p.library.iter().copied())
            .collect(),
        Zone::Command => state.command_zone.iter().copied().collect(),
    }
}

/// CR 108.2 + CR 109.1: Returns the ids of the CARDS in the given zone — the
/// population that "cards in <zone>" queries, card choices and card moves
/// range over. Card-level counterpart of [`zone_object_ids`], filtered through
/// the single card-population authority
/// [`GameObject::is_card_population_member`](crate::game::game_object::GameObject::is_card_population_member).
///
/// Only `Zone::Exile` is filtered: CR 723.3c keeps a prepared permanent's copy
/// there as an exception to CR 704.5e, and that copy is not a card. Every
/// other zone returns exactly `zone_object_ids`, including stack entries for
/// activated and triggered abilities, which have no `state.objects` entry.
///
/// Object-level consumers — casting from exile, layers, trigger reconcile and
/// the CR 800.4a leave-the-game sweep — keep using `zone_object_ids`.
pub(crate) fn zone_card_ids(state: &GameState, zone: Zone) -> Vec<ObjectId> {
    let ids = zone_object_ids(state, zone);
    match zone {
        Zone::Exile => ids
            .into_iter()
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.is_card_population_member())
            })
            .collect(),
        Zone::Library
        | Zone::Hand
        | Zone::Battlefield
        | Zone::Graveyard
        | Zone::Stack
        | Zone::Command => ids,
    }
}

/// CR 115.2: the zones a target filter names, each once; empty means the
/// battlefield default. Besides the written `InZone` / `InAnyZone` constraints,
/// `TargetFilter::ExiledBySource` names exile (CR 607.2a: a card "exiled with" or
/// "exiled this way" is found only there), so a targeted linked-exile filter
/// enumerates exile rather than the battlefield.
pub(crate) fn extract_explicit_zones(filter: &TargetFilter) -> Vec<Zone> {
    filter.extract_zones()
}

/// CR 608.2c: Find the id of the most recently published non-empty tracked
/// object set.
///
/// The parser emits `TargetFilter::TrackedSet`/`TrackedSetFiltered` with the
/// sentinel id `TrackedSetId(0)` for inline "the milled/revealed/exiled cards"
/// continuations; the concrete set id is only known at resolution time. An
/// effect that publishes its affected objects records them under a fresh,
/// monotonically increasing `TrackedSetId`, so the highest non-empty id is the
/// set the immediately following continuation refers to.
///
/// Empty sets are skipped because a continuation can only meaningfully refer to
/// a set that still has members. Returns `None` when no non-empty set exists.
#[expect(clippy::disallowed_methods, reason = "latest tracked set id")]
pub(crate) fn latest_tracked_set_id(state: &GameState) -> Option<TrackedSetId> {
    state
        .tracked_object_sets
        .iter()
        .filter(|(_, objects)| !objects.is_empty())
        .max_by_key(|(id, _)| id.0)
        .map(|(&id, _)| id)
}

/// CR 608.2c: Single authority for resolving the parser's `TrackedSetId(0)`
/// sentinel to a concrete set id: the active resolution-chain set first
/// (`chain_tracked_set_id`), else the latest non-empty published set. `None`
/// when no set is available — sentinel consumers stay fail-closed (match
/// nothing).
///
/// [`resolve_tracked_set_sentinel`] inserts one extra rung BETWEEN these two —
/// `current_combat_damage_source_filter`, for "those creatures" anaphors on a
/// simultaneous combat-damage trigger (CR 510.2). That rung yields a
/// `TargetFilter`, not a `TrackedSetId`, which is why it cannot fold into this
/// id-level helper and why that function keeps its own ladder.
pub(crate) fn resolve_tracked_set_id(state: &GameState) -> Option<TrackedSetId> {
    state
        .chain_tracked_set_id
        .or_else(|| latest_tracked_set_id(state))
}

/// CR 510.2 + CR 608.2c: In a simultaneous combat-damage event, "those
/// creatures" on the resolving trigger can refer to the filtered source set
/// carried by `CombatDamageDealtToPlayer`.
pub(crate) fn current_combat_damage_source_filter(state: &GameState) -> Option<TargetFilter> {
    let source_amounts = match state.current_trigger_event.as_ref()? {
        GameEvent::CombatDamageDealtToPlayer { source_amounts, .. } => source_amounts,
        _ => return None,
    };

    match source_amounts.as_slice() {
        [] => None,
        [(id, _)] => Some(TargetFilter::SpecificObject { id: *id }),
        pairs => Some(TargetFilter::Or {
            filters: pairs
                .iter()
                .map(|(id, _)| TargetFilter::SpecificObject { id: *id })
                .collect(),
        }),
    }
}

/// CR 608.2c: Bind the `TrackedSetId(0)` sentinel in a `TargetFilter` to the
/// most recent non-empty tracked set.
///
/// Handles both the bare `TrackedSet` continuation ("the milled cards", "the
/// exiled card") and its type-filtered intersection `TrackedSetFiltered` ("X
/// cards revealed this way"). Filters that are not sentinel-backed — already
/// bound tracked-set filters and every non-tracked-set filter — are returned
/// unchanged. The active chain-local set wins first; when no chain set is
/// available, combat-damage trigger context can supply a filtered source set;
/// otherwise the latest non-empty tracked set is used for legacy callers. If
/// none of those exists, the sentinel is left in place so downstream resolution
/// still sees a (vacuously matching nothing) filter rather than a silently
/// mismatched concrete id.
///
/// This is the single authority for sentinel binding: `ChangeZone` resolution,
/// chained-ability resolution, and the delayed-trigger / counter / permission
/// resolvers all route through it so every path resolves the sentinel
/// identically.
pub(crate) fn resolve_tracked_set_sentinel(
    state: &GameState,
    filter: TargetFilter,
) -> TargetFilter {
    match filter {
        TargetFilter::TrackedSet {
            id: TrackedSetId(0),
        } => state
            .chain_tracked_set_id
            .map(|id| TargetFilter::TrackedSet { id })
            .or_else(|| current_combat_damage_source_filter(state))
            .or_else(|| latest_tracked_set_id(state).map(|id| TargetFilter::TrackedSet { id }))
            .unwrap_or(TargetFilter::TrackedSet {
                id: TrackedSetId(0),
            }),
        TargetFilter::TrackedSetFiltered {
            id: TrackedSetId(0),
            filter,
            caused_by,
        } => {
            if let Some(id) = state.chain_tracked_set_id {
                TargetFilter::TrackedSetFiltered {
                    id,
                    filter,
                    caused_by,
                }
            } else if let Some(source_filter) = current_combat_damage_source_filter(state) {
                TargetFilter::And {
                    filters: vec![source_filter, *filter],
                }
            } else if let Some(id) = latest_tracked_set_id(state) {
                TargetFilter::TrackedSetFiltered {
                    id,
                    filter,
                    caused_by,
                }
            } else {
                TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter,
                    caused_by,
                }
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {

    /// CR 603.2c: a bound stack entry answers "those players" from its own event
    /// batch, not from the resolving trigger's. An entry is bound while an effect
    /// chooses new targets for it (CR 115.7d). No printed card reaches this with
    /// several players; Breeches, Brazen Plunderer is the nearest.
    #[test]
    fn triggering_player_scope_reads_the_bound_stack_entrys_batch() {
        let occurrence = |player: u8| GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(player),
            source_amounts: vec![(ObjectId(900), 2)],
            total_damage: 2,
            source_incarnations: vec![],
        };
        let mut state = GameState::new(crate::types::format::FormatConfig::commander(), 4, 42);
        state.current_trigger_event = Some(occurrence(3));
        state.current_trigger_events = vec![occurrence(3)];
        let entry_events = [occurrence(1), occurrence(2)];
        let named = |context: Option<StackTriggerContext<'_>>| -> Vec<u8> {
            (0..4)
                .filter(|&seat| {
                    crate::game::effects::matches_player_scope_in_trigger_context(
                        &state,
                        PlayerId(seat),
                        &crate::types::ability::PlayerFilter::TriggeringPlayer,
                        PlayerId(0),
                        ObjectId(1),
                        context,
                    )
                })
                .collect()
        };

        assert_eq!(
            named(Some(StackTriggerContext {
                entry_id: ObjectId(1),
                class: StackObjectClass::Ability(StackAbilityKind::Triggered),
                event: entry_events.first(),
                events: &entry_events,
            })),
            [1, 2]
        );
        assert_eq!(
            named(None),
            [3],
            "with no bound entry, the resolving trigger"
        );
    }

    fn counter_threshold_uses_entry_provenance(departure: bool) {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::{Effect, ObjectScope, QuantityRef};
        use crate::types::counter::CounterType;
        use crate::types::mana::parse_mtgjson_mana_cost;

        let mut scenario = GameScenario::new();
        let low = scenario.add_creature(P0, "Low count", 2, 2).id();
        let high = scenario.add_creature(P0, "High count", 2, 2).id();
        for (id, count) in [(low, 2), (high, 4)] {
            scenario.with_counter(id, CounterType::Generic("fungus".into()), count);
        }
        let source = scenario.add_creature(P0, "Ability source", 2, 2).id();
        let between = scenario
            .add_creature_to_graveyard(P0, "Between caps", 2, 2)
            .with_mana_cost(parse_mtgjson_mana_cost("{3}"))
            .id();
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let [low_event, high_event] = [low, high].map(|id| {
            if departure {
                let mut events = Vec::new();
                crate::game::zones::move_to_zone(state, id, Zone::Graveyard, &mut events);
                events
                    .into_iter()
                    .find(|event| matches!(event, GameEvent::ZoneChanged { object_id, .. } if *object_id == id))
                    .expect("the fixture must emit the death")
            } else {
                GameEvent::PermanentTapped {
                    object_id: id,
                    player: None,
                    caused_by: None,
                    incarnation: Some(state.objects[&id].incarnation),
                    origin: None,
                }
            }
        });
        let filter = TargetFilter::Typed(TypedFilter::creature().properties(vec![
            FilterProp::InZone {
                zone: Zone::Graveyard,
            },
            FilterProp::OtherThanTriggerObject,
            FilterProp::Cmc {
                comparator: Comparator::LE,
                value: QuantityExpr::Ref {
                    qty: QuantityRef::CountersOn {
                        scope: ObjectScope::EventSource,
                        counter_type: None,
                    },
                },
            },
        ]));
        for (owned, ambient, own, other, includes_between) in [
            (&low_event, &high_event, low, high, false),
            (&high_event, &low_event, high, low, true),
        ] {
            let entry = StackEntry {
                id: ObjectId(500),
                source_id: source,
                controller: P0,
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ResolvedAbility::new(
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                        vec![],
                        source,
                        P0,
                    )),
                    condition: None,
                    trigger_event: Some(owned.clone()),
                    description: None,
                    source_name: String::new(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            };
            let StackEntryKind::TriggeredAbility { ability, .. } = &entry.kind else {
                unreachable!("fixture creates a triggered entry")
            };
            state.current_trigger_event = Some(ambient.clone());
            let legal = find_legal_targets_for_ability_with_controller_and_trigger_context(
                state,
                &filter,
                ability,
                P0,
                Some(StackTriggerContext::for_entry(state, &entry)),
            );
            assert_eq!(
                legal.contains(&TargetRef::Object(between)),
                includes_between,
                "{legal:?}"
            );
            if departure {
                assert!(!legal.contains(&TargetRef::Object(own)), "{legal:?}");
                assert!(legal.contains(&TargetRef::Object(other)), "{legal:?}");
            }
        }
    }

    #[test]
    fn departure_counter_threshold_uses_entry_event_with_another_death_ambient() {
        counter_threshold_uses_entry_provenance(true);
    }

    #[test]
    fn live_counter_threshold_uses_entry_event_with_another_source_ambient() {
        counter_threshold_uses_entry_provenance(false);
    }

    /// CR 109.4 + CR 110.2a: the player a zone-change event names is the
    /// controller the move installed, not the one the card had when it left.
    #[test]
    fn a_zone_change_event_names_the_installed_controller() {
        let state = GameState::new_two_player(42);
        let mut record = crate::types::game_state::ZoneChangeRecord::test_minimal(
            ObjectId(7),
            Some(Zone::Graveyard),
            Zone::Battlefield,
        );
        record.arrival.controller = PlayerId(1);
        let event = GameEvent::ZoneChanged {
            object_id: ObjectId(7),
            from: Some(Zone::Graveyard),
            to: Zone::Battlefield,
            record: Box::new(record),
        };
        assert_eq!(extract_player_from_event(&event, &state), Some(PlayerId(1)));
    }

    /// CR 400.7: an event pins the incarnation it recorded only for the object it names.
    #[test]
    fn event_context_incarnation_pins_only_the_events_own_object() {
        use crate::types::identifiers::ObjectIncarnationRef;
        let mut state = GameState::new_two_player(42);
        let named = crate::game::zones::create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Conniver".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&named).unwrap().incarnation = 3;
        let other = ObjectId(named.0 + 1);
        let connive_subject = state
            .capture_connive_subject(named)
            .expect("battlefield object yields a connive subject")
            .snapshot;
        let mut entry = crate::types::game_state::ZoneChangeRecord::test_minimal(
            named,
            Some(Zone::Hand),
            Zone::Battlefield,
        );
        entry.entered_incarnation = Some(3);
        let events = [
            GameEvent::ZoneChanged {
                object_id: named,
                from: Some(Zone::Hand),
                to: Zone::Battlefield,
                record: Box::new(entry),
            },
            GameEvent::PermanentTapped {
                object_id: named,
                player: None,
                caused_by: None,
                incarnation: Some(3),
                origin: None,
            },
            GameEvent::TurnedFaceUp {
                object_id: named,
                incarnation: Some(3),
                zone: Some(Zone::Battlefield),
            },
            GameEvent::CreatureDestroyed {
                object_id: named,
                source_id: None,
                incarnation: Some(3),
            },
            GameEvent::PermanentSacrificed {
                object_id: named,
                player_id: PlayerId(0),
                incarnation: Some(3),
            },
            GameEvent::SpellCast {
                card_id: CardId(7),
                controller: PlayerId(0),
                object_id: named,
                cast_mana_value: None,
                cast_mana_spent: None,
                cast_incarnation: Some(3),
                linked_exile: Vec::new(),
            },
            GameEvent::DamageDealt {
                damage_batch_id: Default::default(),
                source_id: named,
                target: TargetRef::Player(PlayerId(1)),
                amount: 1,
                is_combat: false,
                excess: 0,
                source_incarnation: Some(3),
                target_incarnation: None,
            },
            GameEvent::EffectResolved {
                kind: crate::types::ability::EffectKind::Connive,
                source_id: named,
                subject: Some(Box::new(connive_subject)),
            },
        ];
        for event in &events {
            let pin = |id| event_context_incarnation(&TargetFilter::TriggeringSource, event, id);
            assert_eq!(
                pin(named),
                Some(ObjectIncarnationRef::of(named, 3)),
                "{event:?}"
            );
            assert_eq!(pin(other), None, "{event:?}");
        }
    }

    /// CR 608.2k + CR 701.50f: an effect completion that recorded its subject
    /// names that subject as the trigger event's object, keyed on the recorded
    /// `subject` rather than the effect kind or the raw `source_id`; a
    /// subject-less completion names nothing.
    #[test]
    fn effect_resolved_names_its_recorded_subject() {
        use crate::types::ability::EffectKind;
        let mut state = GameState::new_two_player(42);
        let conniver = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Conniver".to_string(),
            Zone::Battlefield,
        );
        let unrelated_source = ObjectId(conniver.0 + 100);
        let subject = state
            .capture_connive_subject(conniver)
            .expect("battlefield object yields a connive subject")
            .snapshot;
        for kind in [EffectKind::Connive, EffectKind::Attach] {
            let event = GameEvent::EffectResolved {
                kind,
                source_id: unrelated_source,
                subject: Some(Box::new(subject.clone())),
            };
            assert_eq!(
                extract_source_from_event(&event),
                Some(subject.identity.object_id),
                "{event:?}"
            );
        }
        let subjectless = GameEvent::EffectResolved {
            kind: EffectKind::Explore,
            source_id: conniver,
            subject: None,
        };
        assert_eq!(extract_source_from_event(&subjectless), None);
    }

    /// CR 108.3 + CR 400.7: "that card's owner" after a rebound move is the
    /// owner the move installed, not the one the card had when it left.
    #[test]
    fn a_parent_target_owner_zone_change_names_the_installed_owner() {
        let mut state = GameState::new(crate::types::format::FormatConfig::dandan(), 2, 42);
        let card = crate::game::zones::create_object(
            &mut state,
            crate::types::identifiers::CardId(1),
            PlayerId(0),
            "Pile Card".to_string(),
            Zone::Library,
        );
        let record =
            state.objects[&card].snapshot_for_zone_change(card, Some(Zone::Library), Zone::Hand);
        let record = crate::game::zones::resolve_and_apply_zone_change(
            &mut state,
            card,
            Zone::Library,
            Zone::Hand,
            PlayerId(0),
            Some(PlayerId(1)),
            record,
        )
        .expect("the rebinding move applies")
        .zone_change_record;
        assert_eq!(
            (record.owner, record.controller),
            (PlayerId(0), PlayerId(0)),
            "reach: the departure snapshot is the pile's"
        );
        let event = GameEvent::ZoneChanged {
            object_id: card,
            from: Some(Zone::Library),
            to: Zone::Hand,
            record: Box::new(record),
        };
        assert_eq!(
            resolve_event_context_target_for_event_or_state(
                &state,
                &TargetFilter::ParentTargetOwner,
                ObjectId(99),
                Some(&event),
            ),
            Some(TargetRef::Player(PlayerId(1)))
        );
    }

    /// CR 113.8 + CR 608.2h: a targeting event's referent controller. An event
    /// carrying no targeter (a legacy save) falls back to the object authority
    /// on `source_id`: with the source permanent now controlled by P0 (owner
    /// P1), the legacy reading is P0, while a recorded ability targeter keeps
    /// the controller the event recorded (P1).
    #[test]
    fn event_referent_controller_reads_the_targeter_or_falls_back_for_legacy_events() {
        use crate::types::events::Targeter;
        let (mut state, _bear, goblin) = setup_with_creatures();
        state.objects.get_mut(&goblin).unwrap().controller = PlayerId(0);
        let event = |targeter| GameEvent::BecomesTarget {
            target: TargetRef::Player(PlayerId(0)),
            source_id: goblin,
            source_controller: PlayerId(1),
            targeter,
        };
        assert_eq!(
            event_referent_controller(&state, &event(None)),
            Some(PlayerId(0)),
            "legacy: the source permanent's current controller"
        );
        assert_eq!(
            event_referent_controller(
                &state,
                &event(Some(Targeter::Ability(
                    crate::types::events::AbilityTargeter::announced_activation()
                )))
            ),
            Some(PlayerId(1)),
            "an ability targeter: the recorded activator"
        );
        assert_eq!(
            event_referent_controller(
                &state,
                &event(Some(Targeter::Spell(
                    crate::types::game_state::SpellAnnouncement(99)
                )))
            ),
            Some(PlayerId(1)),
            "a spell no longer live or recorded: the recorded controller"
        );
    }

    /// Adds a second creature controlled by P1 to `setup_with_creatures`'s
    /// fixture, giving two same-controller sources for batched events.
    fn add_second_p1_creature(state: &mut GameState) -> ObjectId {
        let id = create_object(
            state,
            CardId(3),
            PlayerId(1),
            "Ogre".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        id
    }

    fn combat_damage_from(state: &GameState, sources: &[ObjectId]) -> GameEvent {
        GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(0),
            source_amounts: sources.iter().map(|&id| (id, 2)).collect(),
            total_damage: 2 * u32::try_from(sources.len()).unwrap(),
            source_incarnations: sources
                .iter()
                .map(|&id| {
                    crate::types::identifiers::ObjectIncarnationRef::of(
                        id,
                        state.objects[&id].incarnation,
                    )
                })
                .collect(),
        }
    }

    /// CR 120.1 + CR 510.2 + CR 608.2h: a batched combat damage event names
    /// the controller of every creature that dealt it, using last-known
    /// information for a source that has since left the battlefield.
    #[test]
    fn event_referent_controller_names_the_shared_combat_damage_controller() {
        let (mut state, _bear, goblin) = setup_with_creatures();
        let ogre = add_second_p1_creature(&mut state);
        let event = combat_damage_from(&state, &[goblin, ogre]);
        assert_eq!(event_referent_controller(&state, &event), Some(PlayerId(1)));
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, ogre, Zone::Graveyard, &mut events);
        assert_ne!(state.objects[&ogre].zone, Zone::Battlefield);
        assert_eq!(
            event_referent_controller(&state, &event),
            Some(PlayerId(1)),
            "a departed source answers with its last-known controller"
        );
    }

    /// CR 603.2c: a batch whose sources have different controllers, or no
    /// sources at all, names no single controller — never the first source's.
    #[test]
    fn event_referent_controller_mixed_or_empty_batch_names_no_player() {
        let (state, bear, goblin) = setup_with_creatures();
        assert_eq!(
            event_referent_controller(&state, &combat_damage_from(&state, &[goblin, bear])),
            None,
            "mixed P1/P0 damage sources"
        );
        assert_eq!(
            event_referent_controller(&state, &combat_damage_from(&state, &[])),
            None,
            "empty damage batch"
        );
    }

    #[test]
    fn extract_target_object_from_event_handles_object_becomes_target_only() {
        let object = ObjectId(41);
        let object_event = GameEvent::BecomesTarget {
            target: TargetRef::Object(object),
            source_id: ObjectId(7),
            source_controller: PlayerId(0),
            targeter: None,
        };
        let player_event = GameEvent::BecomesTarget {
            target: TargetRef::Player(PlayerId(1)),
            source_id: ObjectId(7),
            source_controller: PlayerId(0),
            targeter: None,
        };

        assert_eq!(
            extract_target_object_from_event(&object_event),
            Some(object)
        );
        assert_eq!(extract_target_object_from_event(&player_event), None);
    }

    /// A `SpecificPlayer` controller scope matches a stack ability by comparing
    /// the stored player id with the stack entry's stored controller. This is an
    /// engine contract, not a rules behavior, so it carries no CR annotation.
    ///
    /// `stack_entry_controller_matches` previously admitted only `You`/`Opponent`
    /// and swallowed everything else through a `_ => false` wildcard, so a filter
    /// carrying a resolution-time snapshot silently had NO legal target for the
    /// whole stack-ability class.
    ///
    /// Three arms deliberately: the snapshot that matches, the snapshot that does
    /// not, and a `You` control — the negative is what proves the match is an id
    /// comparison rather than a blanket `true`, and the `You` arm proves the
    /// pre-existing scopes still work.
    #[test]
    fn stack_ability_controller_matches_a_specific_player_snapshot() {
        let controller = PlayerId(1);
        let other = PlayerId(0);
        let entry = StackEntry {
            id: ObjectId(9),
            source_id: ObjectId(9),
            controller,
            kind: StackEntryKind::ActivatedAbility {
                source_id: ObjectId(9),
                ability: Box::new(ResolvedAbility::new(
                    crate::types::ability::Effect::Draw {
                        target: TargetFilter::Controller,
                        count: QuantityExpr::Fixed { value: 1 },
                    },
                    vec![],
                    ObjectId(9),
                    controller,
                )),
            },
        };

        let state = GameState::new_two_player(42);
        let filter = |id: PlayerId| TargetFilter::StackAbility {
            controller: Some(ControllerRef::SpecificPlayer { id }),
            tag: None,
            kind: None,
        };

        // The snapshot naming this entry's controller matches...
        assert!(
            stack_ability_matches_filter(&state, &entry, &filter(controller), other, ObjectId(0)),
            "a snapshot naming the entry's controller matches"
        );
        // ...and one naming anybody else does not.
        assert!(
            !stack_ability_matches_filter(&state, &entry, &filter(other), other, ObjectId(0)),
            "a snapshot naming a different player does not match"
        );
        // Reach guard: the pre-existing scopes are unaffected. The entry is
        // controlled by P1 while the source controller is P0, so this is
        // "an opponent controls it".
        assert!(
            stack_ability_matches_filter(
                &state,
                &entry,
                &TargetFilter::StackAbility {
                    controller: Some(ControllerRef::Opponent),
                    tag: None,
                    kind: None,
                },
                other,
                ObjectId(0),
            ),
            "the Opponent scope still matches"
        );
    }
    use super::*;
    use crate::game::game_object::AttachTarget;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        Comparator, ContinuousModification, Duration, ParentTargetMissingReason, QuantityExpr,
        TargetReadOrigin,
    };
    use crate::types::card_type::CoreType;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{
        CastingVariant, DrainStatus, PostReplacementDrain, ResidentDrainPolicy,
    };
    use crate::types::identifiers::CardId;
    use crate::types::keywords::{HexproofFilter, ProtectionTarget};
    use crate::types::mana::ManaColor;
    use crate::types::statics::StaticMode;
    use crate::types::zones::Zone;

    /// V15 — CR 701.17a + CR 701.17c + CR 603.2c: the three event-subject
    /// projections answer for the mill action event instead of abstaining.
    /// No shipped card reaches the player/amount arms yet, and none of the three
    /// is compiler-forced, so this row is what keeps them from silently
    /// answering `None` when the first printing arrives.
    #[test]
    fn milled_projects_its_card_its_player_and_one() {
        let state = GameState::new_two_player(42);
        let milled = GameEvent::Milled {
            player_id: PlayerId(1),
            object_id: ObjectId(7),
            to: Zone::Exile,
        };
        let zone_changed = GameEvent::ZoneChanged {
            object_id: ObjectId(7),
            from: Some(Zone::Library),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                ObjectId(7),
                Some(Zone::Library),
                Zone::Graveyard,
            )),
        };
        // An event none of these functions has an object/amount arm for.
        let tapped = GameEvent::PermanentTapped {
            object_id: ObjectId(9),
            player: None,
            caused_by: None,
            incarnation: None,
            origin: None,
        };

        assert_eq!(extract_source_from_event(&milled), Some(ObjectId(7)));

        // CR 400.3 + CR 401.1: the milling player is the seat the `ZoneChanged`
        // arm's `record.controller` answered for a library-resident card. The
        // `ZoneChanged` leg is this function's live positive control; `tapped` is
        // the negative that refuses a blanket `Some`.
        assert_eq!(
            extract_player_from_event(&milled, &state),
            Some(PlayerId(1))
        );
        assert!(extract_player_from_event(&zone_changed, &state).is_some());
        assert_eq!(extract_player_from_event(&tapped, &state), None);

        // `extract_amount_from_event` has no `ZoneChanged` arm, so its live
        // positive is the answer this arm copies: `Discarded` -> 1.
        assert_eq!(extract_amount_from_event(&milled), Some(1));
        assert_eq!(
            extract_amount_from_event(&GameEvent::Discarded {
                player_id: PlayerId(1),
                object_id: ObjectId(7),
                source_id: None,
            }),
            Some(1)
        );
        assert_eq!(extract_amount_from_event(&tapped), None);
    }

    /// V15 — CR 701.17c + CR 603.2: the resolution-time half of the "that card"
    /// anaphor. The milled card is the referent unless it IS the trigger source,
    /// in which case the source keeps its chosen target.
    #[test]
    fn parent_target_binds_the_milled_card_but_never_the_trigger_source() {
        let state = GameState::new_two_player(42);
        let source = ObjectId(3);
        let resolve = |event: &GameEvent| {
            resolve_event_context_target_for_event_or_state(
                &state,
                &TargetFilter::ParentTarget,
                source,
                Some(event),
            )
        };

        let milled = |object_id| GameEvent::Milled {
            player_id: PlayerId(1),
            object_id,
            to: Zone::Graveyard,
        };
        assert_eq!(
            resolve(&milled(ObjectId(7))),
            Some(TargetRef::Object(ObjectId(7)))
        );
        assert_eq!(resolve(&milled(source)), None);
        // Live control: an event with no `ParentTarget` arm still abstains.
        assert_eq!(
            resolve(&GameEvent::PermanentTapped {
                object_id: ObjectId(9),
                player: None,
                caused_by: None,
                incarnation: None,
                origin: None,
            }),
            None
        );
    }

    /// CR 701.17c — the destination gate on BOTH milled-card projections. An effect
    /// referring to a milled card can find it "in the zone it moved to from the
    /// library, as long as that zone is a public zone", so a card a replacement
    /// diverted to hand or library is findable by nothing and must be projected by
    /// neither seam. Each pair differs in `to` alone.
    #[test]
    fn a_milled_card_is_projected_only_from_a_public_destination() {
        let state = GameState::new_two_player(42);
        let source = ObjectId(1);
        let milled_to = |to| GameEvent::Milled {
            player_id: PlayerId(1),
            object_id: ObjectId(7),
            to,
        };
        let resolve = |event: &GameEvent| {
            resolve_event_context_target_for_event_or_state(
                &state,
                &TargetFilter::ParentTarget,
                source,
                Some(event),
            )
        };

        for public in [Zone::Graveyard, Zone::Exile] {
            assert_eq!(
                resolve(&milled_to(public)),
                Some(TargetRef::Object(ObjectId(7))),
                "a public destination stays findable: {public:?}"
            );
            assert_eq!(
                extract_source_from_event(&milled_to(public)),
                Some(ObjectId(7)),
                "public destination projects as the event subject: {public:?}"
            );
        }

        for private in [Zone::Hand, Zone::Library] {
            assert_eq!(
                resolve(&milled_to(private)),
                None,
                "a card diverted to a hidden zone is findable by no effect: {private:?}"
            );
            assert_eq!(
                extract_source_from_event(&milled_to(private)),
                None,
                "and is not projected as the event subject either: {private:?}"
            );
        }
    }

    #[test]
    fn extract_amount_from_combat_damage_dealt_to_player_returns_total_damage() {
        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(ObjectId(1), 7)],
            total_damage: 7,
            source_incarnations: vec![],
        };
        assert_eq!(extract_amount_from_event(&event), Some(7));
    }

    #[test]
    fn extract_player_from_combat_damage_dealt_to_player_returns_damaged_player() {
        let (state, _c0, _c1) = setup_with_creatures();
        let event = GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(1),
            source_amounts: vec![(ObjectId(1), 3)],
            total_damage: 3,
            source_incarnations: vec![],
        };
        assert_eq!(extract_player_from_event(&event, &state), Some(PlayerId(1)));
    }

    #[test]
    fn becomes_target_uses_the_announcement_controller_snapshot() {
        let (mut state, source, target) = setup_with_creatures();
        let event = GameEvent::BecomesTarget {
            target: TargetRef::Object(target),
            source_id: source,
            source_controller: PlayerId(1),
            targeter: None,
        };

        // The targeting source can change controllers after targets are
        // announced but before a trigger resolves. The event records the
        // announcement-time controller, which is the referent for "that player".
        state.objects.get_mut(&source).unwrap().controller = PlayerId(0);

        assert_eq!(extract_player_from_event(&event, &state), Some(PlayerId(1)));
    }

    fn setup_with_creatures() -> (GameState, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);

        // Creature controlled by player 0
        let c0 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&c0).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
        }

        // Creature controlled by player 1
        let c1 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Goblin".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&c1).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
        }

        (state, c0, c1)
    }

    fn creature_filter() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::creature())
    }

    /// One real Instant card, one non-card copy of a card (the CR 723.3c
    /// retained prepare copy's shape: `is_copy`, not a token, an Instant) and
    /// one Instant token, all owned by P0 in exile; P0 also controls a
    /// creature token on the battlefield. Returns `(state, card, copy, token,
    /// battlefield_token)`.
    fn exile_population_board() -> (GameState, ObjectId, ObjectId, ObjectId, ObjectId) {
        fn exiled(state: &mut GameState, card: u64, name: &str) -> ObjectId {
            let id = create_object(
                state,
                CardId(card),
                PlayerId(0),
                name.to_string(),
                Zone::Exile,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Instant);
            id
        }
        let mut state = GameState::new_two_player(42);
        let card = exiled(&mut state, 10, "Exiled Instant");
        let copy = exiled(&mut state, 11, "Retained Prepare Copy");
        state.objects.get_mut(&copy).unwrap().is_copy = true;
        let token = exiled(&mut state, 12, "Exiled Instant Token");
        state.objects.get_mut(&token).unwrap().is_token = true;
        let battlefield_token = create_object(
            &mut state,
            CardId(13),
            PlayerId(0),
            "Battlefield Token".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&battlefield_token).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.is_token = true;
        }
        (state, card, copy, token, battlefield_token)
    }

    fn sorted_ids(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
        ids.sort_by_key(|id| id.0);
        ids
    }

    /// CR 108.2 + CR 109.1 + CR 723.3c: `zone_card_ids` is the card-level
    /// listing — in exile it drops the non-card copy and the token — while
    /// `zone_object_ids` stays object-level (casting, layers and the CR 800.4a
    /// sweep read every object). Every other zone lists the same ids as
    /// `zone_object_ids`, including a battlefield token (CR 111.1) and an
    /// activated-ability stack entry, whose id has no `state.objects` entry.
    #[test]
    fn exile_card_population_zone_card_ids_vs_zone_object_ids() {
        let (mut state, card, copy, token, battlefield_token) = exile_population_board();
        for (card_num, zone) in [
            (20, Zone::Graveyard),
            (21, Zone::Hand),
            (22, Zone::Library),
            (23, Zone::Command),
        ] {
            create_object(
                &mut state,
                CardId(card_num),
                PlayerId(0),
                format!("{zone:?} Object"),
                zone,
            );
        }
        let ability_id = ObjectId(9_000);
        state.stack.push_back(StackEntry {
            id: ability_id,
            source_id: battlefield_token,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: battlefield_token,
                ability: Box::new(ResolvedAbility::new(
                    crate::types::ability::Effect::Draw {
                        target: TargetFilter::Controller,
                        count: QuantityExpr::Fixed { value: 1 },
                    },
                    vec![],
                    battlefield_token,
                    PlayerId(0),
                )),
            },
        });
        assert!(
            !state.objects.contains_key(&ability_id),
            "the ability entry has no object: the Stack equality is not vacuous"
        );

        // The object-level listing still sees every object in exile.
        assert_eq!(
            sorted_ids(zone_object_ids(&state, Zone::Exile)),
            sorted_ids(vec![card, copy, token])
        );
        // The card-level listing sees only the card.
        assert_eq!(zone_card_ids(&state, Zone::Exile), vec![card]);

        for zone in [
            Zone::Battlefield,
            Zone::Stack,
            Zone::Graveyard,
            Zone::Hand,
            Zone::Library,
            Zone::Command,
        ] {
            let objects = zone_object_ids(&state, zone);
            assert!(!objects.is_empty(), "{zone:?}: fixture populates the zone");
            assert_eq!(zone_card_ids(&state, zone), objects, "{zone:?}");
        }
        assert_eq!(
            zone_card_ids(&state, Zone::Battlefield),
            vec![battlefield_token]
        );
        assert_eq!(zone_card_ids(&state, Zone::Stack), vec![ability_id]);
    }

    /// CR 108.2 + CR 109.1 + CR 723.3c: an exile-zone target ("target instant
    /// card you own in exile") is a card; the non-card copy and the token are
    /// not offered while the real card is. The battlefield search is untouched:
    /// a battlefield token is a permanent (CR 110.1, CR 111.1) and is offered.
    #[test]
    fn exile_card_population_target_search_offers_only_cards() {
        let (state, card, copy, token, battlefield_token) = exile_population_board();
        let exile_filter =
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant).properties(vec![
                FilterProp::Owned {
                    controller: ControllerRef::You,
                },
                FilterProp::InZone { zone: Zone::Exile },
            ]));
        let offered = find_legal_targets(&state, &exile_filter, PlayerId(0), battlefield_token);
        assert_eq!(offered, vec![TargetRef::Object(card)]);
        assert!(!offered.contains(&TargetRef::Object(copy)));
        assert!(!offered.contains(&TargetRef::Object(token)));

        let battlefield_filter =
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::InZone {
                zone: Zone::Battlefield,
            }]));
        assert_eq!(
            find_legal_targets(&state, &battlefield_filter, PlayerId(0), card),
            vec![TargetRef::Object(battlefield_token)]
        );
    }

    // CR 120.1 (#5615): Red Guardian, Super-Soldier — "destroy target creature an
    // opponent controls that dealt damage this turn." This drives the card's
    // REAL parsed target filter through the production `find_legal_targets`
    // authority: an opponent creature that dealt damage this turn is a legal
    // target; an otherwise-identical one that did not is not. Fails if the
    // `DealtDamageThisTurn` FilterProp or its parser wiring is reverted (the
    // filter would drop back to "any opponent creature" and both would qualify).
    #[test]
    fn red_guardian_targets_only_a_creature_that_dealt_damage_this_turn() {
        use crate::types::ability::Effect;
        use crate::types::game_state::DamageRecord;

        // Parse the card's actual Oracle text and pull the Destroy target filter.
        let parsed = crate::parser::oracle::parse_oracle_text(
            "When Red Guardian enters, destroy target creature an opponent controls that dealt damage this turn.",
            "Red Guardian, Super-Soldier",
            &[],
            &["Creature".to_string()],
            &[],
        );
        let filter = parsed
            .triggers
            .iter()
            .find_map(|t| match t.execute.as_deref()?.effect.as_ref() {
                Effect::Destroy { target, .. } => Some(target.clone()),
                _ => None,
            })
            .expect("Red Guardian must parse a Destroy-target trigger");

        // P0 controls Red Guardian; both candidate creatures are P1's (opponent's).
        let (mut state, red_guardian, dealer) = setup_with_creatures();
        let bystander = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Bystander".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bystander)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // `dealer` (P1's Goblin from the helper) dealt damage this turn.
        state.damage_dealt_this_turn.push_back(DamageRecord {
            source_id: dealer,
            source_controller: PlayerId(1),
            target: TargetRef::Object(red_guardian),
            target_controller: PlayerId(0),
            amount: 1,
            is_combat: true,
            ..Default::default()
        });

        let legal = find_legal_targets(&state, &filter, PlayerId(0), red_guardian);
        assert!(
            legal.contains(&TargetRef::Object(dealer)),
            "the opponent creature that dealt damage this turn must be targetable: {legal:?}"
        );
        assert!(
            !legal.contains(&TargetRef::Object(bystander)),
            "an opponent creature that dealt NO damage must not be targetable: {legal:?}"
        );
    }

    #[test]
    fn post_replacement_source_controller_resolves_to_event_source_controller() {
        // CR 615.5 + CR 609.7: When `state.post_replacement_event_source` is
        // populated (set by the prevention applier's Prevented arm), the new
        // filter resolves to the controller of that object — NOT to the
        // ability source's controller. Swans of Bryn Argoll's regression test:
        // damage was prevented from a P1-controlled source, so P1 (the source's
        // controller) draws the cards, not Swans's controller (P0).
        let (mut state, c0, _c1) = setup_with_creatures();
        // c0 is controlled by P0 — pretend it's the prevented damage source
        // and the prevention shield (e.g. Swans) is controlled by P1.
        // `Dispatching`, not `Ready`: production reads this filter from inside a
        // running continuation, whose own work has already been taken out of the
        // drain but whose prevented-event context is still readable (CR 615.5).
        state.install_post_replacement_drain(
            PostReplacementDrain {
                status: DrainStatus::Dispatching,
                source: None,
                applied: HashSet::new(),
                event_source: Some(c0),
                event_source_incarnation: None,
                event_target: None,
                event_amount: None,
                damage_offered: None,
                controller: None,
                enclosing_discard_receipt: None,
                parked_entrants: Vec::new(),
                interrupted_draw: None,
            },
            ResidentDrainPolicy::Replace,
        );
        let result = resolve_event_context_target(
            &state,
            &TargetFilter::PostReplacementSourceController,
            ObjectId(999), // arbitrary ability source — unused for this filter
        );
        assert_eq!(result, Some(TargetRef::Player(PlayerId(0))));
    }

    #[test]
    fn post_replacement_source_controller_returns_none_when_slot_empty() {
        // Defensive: filter only resolves inside the post-replacement window.
        // Outside that window the slot is `None` and the filter should return
        // `None`, letting callers fall back to controller / target_player.
        let (state, _c0, _c1) = setup_with_creatures();
        assert!(state.post_replacement_event_source().is_none());
        let result = resolve_event_context_target(
            &state,
            &TargetFilter::PostReplacementSourceController,
            ObjectId(999),
        );
        assert_eq!(result, None);
    }

    #[test]
    fn post_replacement_damage_target_owner_resolves_to_recipient_owner_not_controller() {
        // CR 108.3 + CR 400.3 + CR 615.5: Weeping Angel — "that creature's owner
        // shuffles it into their library" must resolve to the recipient's OWNER,
        // not its controller. Stolen-creature guard (owner != controller): the
        // damage recipient `c1` is OWNED by P1 but currently CONTROLLED by P0
        // (e.g. P0 — Weeping Angel's controller — has gained control of it). The
        // owner ref must return P1 so the shuffle routes to P1's library
        // (CR 400.3), NOT P0's. A controller-projection (the wrong resolution)
        // would return P0 and fail this assertion.
        let (mut state, _c0, c1) = setup_with_creatures();
        state.objects.get_mut(&c1).unwrap().controller = PlayerId(0);
        // `Dispatching` for the same reason as the sibling test above.
        state.install_post_replacement_drain(
            PostReplacementDrain {
                status: DrainStatus::Dispatching,
                source: None,
                applied: HashSet::new(),
                event_target: Some(TargetRef::Object(c1)),
                event_source: None,
                event_source_incarnation: None,
                event_amount: None,
                damage_offered: None,
                controller: None,
                enclosing_discard_receipt: None,
                parked_entrants: Vec::new(),
                interrupted_draw: None,
            },
            ResidentDrainPolicy::Replace,
        );
        let result = resolve_event_context_target(
            &state,
            &TargetFilter::PostReplacementDamageTargetOwner,
            ObjectId(999),
        );
        assert_eq!(result, Some(TargetRef::Player(PlayerId(1))));
    }

    #[test]
    fn parent_target_owner_prefers_zone_change_record_owner() {
        // CR 108.3 + CR 603.10a + CR 608.2h: leaves-the-battlefield owner
        // anaphors read the zone-change record/LKI authority. The live object
        // row is absent here on purpose; falling back to live object state (or
        // to the ability controller) would return None or P1 instead of P0.
        let mut state = GameState::new(FormatConfig::standard(), 3, 0);
        let moved = ObjectId(77);
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: moved,
            from: Some(Zone::Battlefield),
            to: Zone::Graveyard,
            record: Box::new(crate::types::game_state::ZoneChangeRecord {
                departed_face_down: None,
                owner: PlayerId(0),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(0),
                    controller: PlayerId(1),
                },
                controller: PlayerId(1),
                ..crate::types::game_state::ZoneChangeRecord::test_minimal(
                    moved,
                    Some(Zone::Battlefield),
                    Zone::Graveyard,
                )
            }),
        });

        let result =
            resolve_event_context_target(&state, &TargetFilter::ParentTargetOwner, ObjectId(999));
        assert_eq!(result, Some(TargetRef::Player(PlayerId(0))));
    }

    #[test]
    fn post_replacement_damage_target_owner_returns_none_when_slot_empty() {
        // Defensive: only resolves inside the post-replacement window.
        let (state, _c0, _c1) = setup_with_creatures();
        assert!(state.post_replacement_event_target().is_none());
        let result = resolve_event_context_target(
            &state,
            &TargetFilter::PostReplacementDamageTargetOwner,
            ObjectId(999),
        );
        assert_eq!(result, None);
    }

    #[test]
    fn stack_spell_resolves_spell_cast_trigger() {
        let mut state = GameState::new_two_player(42);
        let spell_id = ObjectId(10);
        state.current_trigger_event = Some(crate::types::events::GameEvent::SpellCast {
            card_id: CardId(1),
            object_id: spell_id,
            controller: PlayerId(0),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });
        assert_eq!(
            resolve_event_context_target(&state, &TargetFilter::StackSpell, ObjectId(20)),
            Some(TargetRef::Object(spell_id))
        );
    }

    #[test]
    fn find_legal_targets_creature_returns_only_creatures() {
        let (state, c0, c1) = setup_with_creatures();
        let targets = find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99));
        assert!(targets.contains(&TargetRef::Object(c0)));
        assert!(targets.contains(&TargetRef::Object(c1)));
        assert_eq!(targets.len(), 2);
    }

    #[test]
    fn attached_to_resolves_player_host() {
        let mut state = GameState::new_two_player(42);
        let curse = create_object(
            &mut state,
            CardId(50),
            PlayerId(0),
            "Curse".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&curse).unwrap().attached_to =
            Some(AttachTarget::Player(PlayerId(1)));

        assert_eq!(
            resolve_event_context_target(&state, &TargetFilter::AttachedTo, curse),
            Some(TargetRef::Player(PlayerId(1)))
        );
        assert_eq!(
            find_legal_targets(&state, &TargetFilter::AttachedTo, PlayerId(0), curse),
            vec![TargetRef::Player(PlayerId(1))]
        );
    }

    #[test]
    fn hexproof_creature_not_targetable_by_opponent() {
        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Hexproof);

        let targets = find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99));
        assert!(!targets.contains(&TargetRef::Object(c1)));
    }

    #[test]
    fn hexproof_creature_targetable_by_controller() {
        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Hexproof);

        let targets = find_legal_targets(&state, &creature_filter(), PlayerId(1), ObjectId(99));
        assert!(targets.contains(&TargetRef::Object(c1)));
    }

    #[test]
    fn ignore_hexproof_lets_controller_target_opponents_hexproof_creature() {
        // CR 702.11e: Detection Tower — while the targeting player has an active
        // "ignore hexproof" effect, opponents' hexproof permanents are legal targets.
        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Hexproof);

        // Baseline: P0 can't target P1's hexproof creature.
        assert!(
            !find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99))
                .contains(&TargetRef::Object(c1))
        );

        // Grant P0 IgnoreHexproof (the player-scoped transient a bypass effect creates).
        state.add_transient_continuous_effect(
            ObjectId(99),
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::IgnoreHexproof,
            }],
            None,
        );

        // Now P0 may target it; the grant is player-scoped to P0.
        assert!(
            find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99))
                .contains(&TargetRef::Object(c1))
        );
    }

    #[test]
    fn ignore_hexproof_bypasses_hexproof_from_quality() {
        // CR 702.11e: "as though it didn't have hexproof" also bypasses
        // hexproof from [quality].
        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Red)));
        let source_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .color
            .push(ManaColor::Red);

        assert!(!can_target(
            state.objects.get(&c1).unwrap(),
            PlayerId(0),
            source_id,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(0)),
            &state
        ));

        state.add_transient_continuous_effect(
            source_id,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::IgnoreHexproof,
            }],
            None,
        );

        assert!(can_target(
            state.objects.get(&c1).unwrap(),
            PlayerId(0),
            source_id,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(0)),
            &state
        ));
    }

    #[test]
    fn ignore_hexproof_does_not_bypass_shroud() {
        // CR 702.18a: IgnoreHexproof bypasses hexproof only — never shroud.
        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Shroud);
        state.add_transient_continuous_effect(
            ObjectId(99),
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(0) },
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::IgnoreHexproof,
            }],
            None,
        );

        assert!(
            !find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99))
                .contains(&TargetRef::Object(c1))
        );
    }

    #[test]
    fn scoped_ignore_hexproof_bypasses_for_any_player_multiplayer() {
        // CR 702.11b: Nowhere to Run — "Creatures your opponents control can be
        // the targets of spells and abilities as though they didn't have
        // hexproof." The bypass carries no "you control" qualifier, so in a
        // 3-player game it applies for ANY targeting player, scoped only by the
        // static's `affected` filter (the static controller's opponents'
        // creatures).
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        use crate::types::format::FormatConfig;
        use crate::types::statics::StaticMode;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);

        // P0 controls Nowhere to Run's object-scoped IgnoreHexproof static.
        let nowhere = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Nowhere to Run".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&nowhere).unwrap().static_definitions =
            vec![
                StaticDefinition::new(StaticMode::IgnoreHexproof).affected(TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::Opponent),
                )),
            ]
            .into();

        // P1 (an opponent of P0) controls a hexproof creature.
        let p1_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "P1 Hexproof".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&p1_creature).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.keywords.push(Keyword::Hexproof);
        }
        // P0 (the static controller) controls its OWN hexproof creature.
        let p0_creature = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "P0 Hexproof".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&p0_creature).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.keywords.push(Keyword::Hexproof);
        }
        let p2_source = create_object(
            &mut state,
            CardId(4),
            PlayerId(2),
            "P2 Spell".to_string(),
            Zone::Battlefield,
        );
        let p1_source = create_object(
            &mut state,
            CardId(5),
            PlayerId(1),
            "P1 Spell".to_string(),
            Zone::Battlefield,
        );

        // P2 (the THIRD player, not the static's controller) CAN target P1's
        // hexproof creature — the bypass is independent of the targeting source's
        // controller. Revert-probe: gating on `source_controller == static
        // controller` would make this assertion fail.
        assert!(
            can_target(
                state.objects.get(&p1_creature).unwrap(),
                PlayerId(2),
                p2_source,
                crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(2)),
                &state
            ),
            "scoped IgnoreHexproof must let a third player target the static controller's opponent's creature"
        );

        // Negative: P0's OWN hexproof creature does not match "your opponents
        // control", so it keeps hexproof — P1 (its opponent) can't target it.
        assert!(
            !can_target(
                state.objects.get(&p0_creature).unwrap(),
                PlayerId(1),
                p1_source,
                crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(1)),
                &state
            ),
            "the static controller's own creature is outside the bypass scope and keeps hexproof"
        );
    }

    #[test]
    fn scoped_ignore_hexproof_you_control_qualifier_restricts_to_controller_multiplayer() {
        // CR 702.11e + CR 609.4 + CR 109.5: Glaring Spotlight — "Creatures your
        // opponents control with hexproof can be the targets of spells and
        // abilities YOU CONTROL as though they didn't have hexproof." The "you
        // control" qualifier (`bypass_beneficiary = Some(You)`) restricts the
        // bypass to the static controller: in a 3-player game the controller can
        // target the affected creature, but a third player still can't.
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        use crate::types::format::FormatConfig;
        use crate::types::statics::StaticMode;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);

        // P0 controls Glaring Spotlight's object-scoped, controller-only bypass.
        let spotlight = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Glaring Spotlight".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&spotlight)
            .unwrap()
            .static_definitions = vec![StaticDefinition::new(StaticMode::IgnoreHexproof)
            .affected(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::Opponent),
            ))
            .bypass_beneficiary(Some(ControllerRef::You))]
        .into();

        // P1 (an opponent of P0) controls the affected hexproof creature.
        let p1_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "P1 Hexproof".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&p1_creature).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.keywords.push(Keyword::Hexproof);
        }
        let p0_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "P0 Spell".to_string(),
            Zone::Battlefield,
        );
        let p2_source = create_object(
            &mut state,
            CardId(4),
            PlayerId(2),
            "P2 Spell".to_string(),
            Zone::Battlefield,
        );

        // P0 (the static controller) benefits from the bypass and CAN target it.
        assert!(
            can_target(
                state.objects.get(&p1_creature).unwrap(),
                PlayerId(0),
                p0_source,
                crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(0)),
                &state
            ),
            "the 'you control' bypass must let the static controller target the affected creature"
        );

        // P2 (a third player, also an opponent of P1) is NOT the beneficiary, so
        // hexproof still blocks it. LOAD-BEARING REVERT PROBE: dropping the
        // `bypass_beneficiary` check makes this assertion fail.
        assert!(
            !can_target(
                state.objects.get(&p1_creature).unwrap(),
                PlayerId(2),
                p2_source,
                crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(2)),
                &state
            ),
            "the 'you control' bypass must NOT extend to a third player in multiplayer"
        );
    }

    /// CR 604.1 + CR 613.1: a scoped `IgnoreHexproof` static only grants the
    /// hexproof bypass while its `condition` holds, and a condition that
    /// references the would-be target must be evaluated against THAT target.
    /// This guards the fix that routes `target_ignores_hexproof` through
    /// `game_functioning_statics` + `static_condition_matches_context` with
    /// `target_id: Some(target_id)` (mirroring `player_ignores_hexproof`).
    ///
    /// Measured against the pre-fix code (`battlefield_active_statics`, which
    /// evaluates the condition in SOURCE context with no recipient): a recipient-
    /// referencing condition is the discriminating class. Pre-fix, the recipient
    /// condition resolved with `recipient = None`, so a condition that is TRUE for
    /// the target was wrongly DENIED. Post-fix, it is evaluated against the target.
    /// LOAD-BEARING REVERT PROBE: restoring `battlefield_active_statics` makes the
    /// condition-TRUE assertion below fail (the bypass is denied because the
    /// recipient context is dropped).
    #[test]
    fn scoped_ignore_hexproof_respects_recipient_condition_multiplayer() {
        use crate::types::ability::{
            ControllerRef, StaticCondition, StaticDefinition, TargetFilter, TypedFilter,
        };
        use crate::types::format::FormatConfig;
        use crate::types::statics::StaticMode;

        // Build the multiplayer Nowhere-to-Run scenario with a recipient-scoped
        // `condition` on the object-scoped IgnoreHexproof static. Returns
        // (state, target_creature, targeting_source).
        let build = |condition: StaticCondition| -> (GameState, ObjectId, ObjectId) {
            let mut state = GameState::new(FormatConfig::standard(), 3, 42);

            // P0 controls the object-scoped IgnoreHexproof static (Nowhere to Run),
            // affected = opponents' creatures, gated by `condition`.
            let nowhere = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Nowhere to Run".to_string(),
                Zone::Battlefield,
            );
            state.objects.get_mut(&nowhere).unwrap().static_definitions =
                vec![StaticDefinition::new(StaticMode::IgnoreHexproof)
                    .affected(TargetFilter::Typed(
                        TypedFilter::creature().controller(ControllerRef::Opponent),
                    ))
                    .condition(condition)]
                .into();

            // P1 (an opponent of P0) controls the hexproof creature we target.
            let p1_creature = create_object(
                &mut state,
                CardId(2),
                PlayerId(1),
                "P1 Hexproof".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&p1_creature).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                obj.keywords.push(Keyword::Hexproof);
            }

            // P2 (third player) is the targeting source.
            let p2_source = create_object(
                &mut state,
                CardId(4),
                PlayerId(2),
                "P2 Spell".to_string(),
                Zone::Battlefield,
            );
            (state, p1_creature, p2_source)
        };

        // Condition FALSE for the target: the recipient (a creature) is not a land,
        // so the gate fails and the bypass is denied — the hexproof creature
        // remains untargetable.
        let (state, target, source) = build(StaticCondition::RecipientMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter::land()),
        });
        let denied = can_target(
            state.objects.get(&target).unwrap(),
            PlayerId(2),
            source,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(2)),
            &state,
        );
        assert!(
            !denied,
            "a scoped IgnoreHexproof static whose condition is FALSE for the target must not grant the bypass"
        );

        // Condition TRUE for the target: the recipient IS a creature, so the gate
        // holds and the bypass is granted. This flips relative to the FALSE case,
        // proving the CONDITION gate (not some unrelated reason) is decisive, and
        // proving `target_id` is wired to the recipient (pre-fix this was denied).
        let (state, target, source) = build(StaticCondition::RecipientMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter::creature()),
        });
        let granted = can_target(
            state.objects.get(&target).unwrap(),
            PlayerId(2),
            source,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(2)),
            &state,
        );
        assert!(
            granted,
            "a scoped IgnoreHexproof static whose condition is TRUE for the target must grant the bypass"
        );

        // The two measured outcomes must differ — non-vacuity: the condition value
        // is the only variable, so the gate is the discriminator.
        assert_ne!(
            denied, granted,
            "condition-false and condition-true must produce different targeting verdicts"
        );
    }

    #[test]
    fn shroud_creature_not_targetable_by_anyone() {
        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Shroud);

        let targets_p0 = find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99));
        let targets_p1 = find_legal_targets(&state, &creature_filter(), PlayerId(1), ObjectId(99));
        assert!(!targets_p0.contains(&TargetRef::Object(c1)));
        assert!(!targets_p1.contains(&TargetRef::Object(c1)));
    }

    /// CR 109.2 + CR 109.2a + CR 113.6: an off-battlefield candidate is protected
    /// only through a conjunctive clause that positively names its zone, however
    /// the filter nests. Graveyard LAND vs graveyard nonland CREATURE card tells
    /// the explicit arm from the bare "creature" arm.
    #[test]
    fn cross_object_cant_be_targeted_zone_stays_on_the_positive_clause() {
        use crate::types::ability::{ControllerRef, FilterProp, StaticDefinition, TypedFilter};
        use crate::types::statics::{ProhibitionScope, StaticMode};
        let (mut state, _c0, c1) = setup_with_creatures();
        let mut graveyard_card = |id: u64, name: &str, core: CoreType| {
            let oid = create_object(
                &mut state,
                CardId(id),
                PlayerId(1),
                name.to_string(),
                Zone::Graveyard,
            );
            state
                .objects
                .get_mut(&oid)
                .unwrap()
                .card_types
                .core_types
                .push(core);
            oid
        };
        let grave_land = graveyard_card(900, "Dead Land", CoreType::Land);
        let grave_creature = graveyard_card(902, "Dead Bear", CoreType::Creature);
        let source = create_object(
            &mut state,
            CardId(901),
            PlayerId(1),
            "Warding Stone".to_string(),
            Zone::Battlefield,
        );
        let gy_land =
            TargetFilter::Typed(TypedFilter::land().properties(vec![FilterProp::InZone {
                zone: Zone::Graveyard,
            }]));
        let bare_creature = TargetFilter::Typed(TypedFilter::creature());
        let install = |state: &mut GameState, affected: TargetFilter| {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.static_definitions = vec![StaticDefinition::new(StaticMode::CantBeTargeted {
                who: ProhibitionScope::AllPlayers,
                by: None,
            })
            .affected(affected)]
            .into();
        };
        let prohibits = |state: &GameState, id: ObjectId| {
            let context = super::super::filter::FilterContext::from_source_with_controller(
                ObjectId(99),
                PlayerId(0),
            );
            let protection =
                TargetingProtectionSource::from_context(state, PlayerId(0), ObjectId(99), &context);
            let source = BattlefieldTargetingSource::new(state, PlayerId(0), protection);
            functioning_static_cant_be_targeted_prohibits(&state.objects[&id], &source, state)
        };

        // "land cards in graveyards or creatures" (bare arm listed first).
        install(
            &mut state,
            TargetFilter::Or {
                filters: vec![bare_creature.clone(), gy_land.clone()],
            },
        );
        assert!(prohibits(&state, grave_land), "explicit graveyard land arm");
        assert!(
            prohibits(&state, c1),
            "bare arm protects battlefield creature"
        );
        assert!(
            !prohibits(&state, grave_creature),
            "the bare creature arm denotes permanents, not a graveyard creature card"
        );

        // Nested: And(Or(bare creature, graveyard land), controller You).
        install(
            &mut state,
            TargetFilter::And {
                filters: vec![
                    TargetFilter::Or {
                        filters: vec![bare_creature.clone(), gy_land.clone()],
                    },
                    TargetFilter::Typed(TypedFilter::permanent().controller(ControllerRef::You)),
                ],
            },
        );
        assert!(prohibits(&state, grave_land), "nested explicit arm");
        assert!(prohibits(&state, c1), "nested bare arm on the battlefield");
        assert!(
            !prohibits(&state, grave_creature),
            "nesting must not let the bare arm admit a graveyard creature card"
        );

        // A negated zone predicate supplies no zone: "creatures that aren't land
        // cards in graveyards" describes battlefield permanents.
        install(
            &mut state,
            TargetFilter::And {
                filters: vec![
                    bare_creature,
                    TargetFilter::Not {
                        filter: Box::new(gy_land),
                    },
                ],
            },
        );
        assert!(
            prohibits(&state, c1),
            "battlefield creature is not a gy land"
        );
        assert!(
            !prohibits(&state, grave_creature),
            "Not(InZone graveyard) must not make a graveyard creature card match"
        );
    }

    /// CR 702.18a: A `StaticMode::CantBeTargeted` static (the descriptive Shroud
    /// form, "~ can't be the target of spells or abilities") makes the permanent
    /// untargetable by EVERY player, including its own controller — distinguishing
    /// it from Hexproof, which only blocks opponents.
    #[test]
    fn cant_be_targeted_static_blocks_all_players() {
        let (mut state, _c0, c1) = setup_with_creatures();
        // c1 is controlled by P1. Grant it the blanket static directly, mirroring
        // a self-referential static / the `AddStaticMode` propagation onto a subject.
        state.objects.get_mut(&c1).unwrap().static_definitions.push(
            crate::types::ability::StaticDefinition::new(
                crate::types::statics::StaticMode::CantBeTargeted {
                    who: crate::types::statics::ProhibitionScope::AllPlayers,
                    by: None,
                },
            )
            .affected(crate::types::ability::TargetFilter::SelfRef),
        );

        let targets_p0 = find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99));
        let targets_p1 = find_legal_targets(&state, &creature_filter(), PlayerId(1), ObjectId(99));
        assert!(
            !targets_p0.contains(&TargetRef::Object(c1)),
            "opponent cannot target a CantBeTargeted permanent"
        );
        assert!(
            !targets_p1.contains(&TargetRef::Object(c1)),
            "the controller cannot target it either (Shroud semantics, not Hexproof)"
        );
    }

    /// CR 109.5 + CR 702.11b: A `StaticMode::CantBeTargeted { who: ProhibitionScope::Opponents }`
    /// static on an Aura controlled by P0 attached to P1's creature prohibits P0's opponents
    /// (including P1) from targeting the creature, while P0 (the Aura's controller) CAN target it.
    #[test]
    fn cant_be_targeted_opponents_static_scopes_to_static_controller() {
        let (mut state, _c0, c1) = setup_with_creatures();
        // c1 is controlled by P1.
        // P0 controls an Aura on the battlefield attached to c1.
        let aura_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Shielding Plax".to_string(),
            Zone::Battlefield,
        );
        let aura = state.objects.get_mut(&aura_id).unwrap();
        aura.attached_to = Some(crate::game::game_object::AttachTarget::Object(c1));
        aura.static_definitions.push(
            crate::types::ability::StaticDefinition::new(
                crate::types::statics::StaticMode::CantBeTargeted {
                    who: crate::types::statics::ProhibitionScope::Opponents,
                    by: None,
                },
            )
            .affected(crate::types::ability::TargetFilter::Typed(
                crate::types::ability::TypedFilter::creature()
                    .properties(vec![crate::types::ability::FilterProp::EnchantedBy]),
            )),
        );
        aura.card_types.core_types.push(CoreType::Enchantment);

        let targets_p0 = find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99));
        let targets_p1 = find_legal_targets(&state, &creature_filter(), PlayerId(1), ObjectId(99));

        assert!(
            targets_p0.contains(&TargetRef::Object(c1)),
            "CR 109.5: Aura controller (P0) MUST be able to target enchanted creature even though it's controlled by P1"
        );
        assert!(
            !targets_p1.contains(&TargetRef::Object(c1)),
            "CR 109.5: P1 is an opponent of the Aura's controller and MUST be prohibited from targeting"
        );

        // Naturalize check: Shielding Plax itself is an enchantment and CAN be targeted by P1
        let enchantment_filter = TargetFilter::Typed(crate::types::ability::TypedFilter::new(
            crate::types::ability::TypeFilter::Enchantment,
        ));
        let enchantment_targets_p1 =
            find_legal_targets(&state, &enchantment_filter, PlayerId(1), ObjectId(99));
        assert!(
            enchantment_targets_p1.contains(&TargetRef::Object(aura_id)),
            "Opponent P1 CAN target the Aura itself (e.g. with Naturalize); Shielding Plax protects only the enchanted creature"
        );
    }

    /// CR 102.3: In a game between teams, teammates are not opponents.
    /// A CantBeTargeted { who: ProhibitionScope::Opponents } static on an Aura allows
    /// the controller's teammate to target the enchanted creature.
    #[test]
    fn cant_be_targeted_opponents_static_permits_teammate_in_2hg() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 0);

        // Creature controlled by P0
        let c0 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&c0)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Aura controlled by P0 attached to c0
        let aura_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Shielding Plax".to_string(),
            Zone::Battlefield,
        );
        let aura = state.objects.get_mut(&aura_id).unwrap();
        aura.attached_to = Some(crate::game::game_object::AttachTarget::Object(c0));
        aura.static_definitions.push(
            crate::types::ability::StaticDefinition::new(
                crate::types::statics::StaticMode::CantBeTargeted {
                    who: crate::types::statics::ProhibitionScope::Opponents,
                    by: None,
                },
            )
            .affected(crate::types::ability::TargetFilter::Typed(
                crate::types::ability::TypedFilter::creature()
                    .properties(vec![crate::types::ability::FilterProp::EnchantedBy]),
            )),
        );

        // P0 (controller) CAN target c0
        let targets_p0 = find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99));
        assert!(targets_p0.contains(&TargetRef::Object(c0)));

        // P1 (P0's teammate in 2HG) CAN target c0 (CR 102.3)
        let targets_p1 = find_legal_targets(&state, &creature_filter(), PlayerId(1), ObjectId(99));
        assert!(
            targets_p1.contains(&TargetRef::Object(c0)),
            "CR 102.3: Teammate P1 is NOT an opponent and CAN target c0"
        );

        // P2 and P3 (opponents on opposing team) CANNOT target c0
        let targets_p2 = find_legal_targets(&state, &creature_filter(), PlayerId(2), ObjectId(99));
        assert!(
            !targets_p2.contains(&TargetRef::Object(c0)),
            "P2 is an opponent and cannot target c0"
        );
        let targets_p3 = find_legal_targets(&state, &creature_filter(), PlayerId(3), ObjectId(99));
        assert!(
            !targets_p3.contains(&TargetRef::Object(c0)),
            "P3 is an opponent and cannot target c0"
        );
    }

    #[test]
    fn validate_targets_filters_out_removed_objects() {
        let (mut state, c0, c1) = setup_with_creatures();
        let original = vec![TargetRef::Object(c0), TargetRef::Object(c1)];

        state.battlefield.retain(|id| *id != c1);

        let legal = validate_targets(
            &state,
            &original,
            &creature_filter(),
            PlayerId(0),
            ObjectId(99),
        );
        assert!(legal.contains(&TargetRef::Object(c0)));
        assert!(!legal.contains(&TargetRef::Object(c1)));
    }

    #[test]
    fn check_fizzle_all_targets_illegal() {
        let original = vec![
            TargetRef::Object(ObjectId(1)),
            TargetRef::Object(ObjectId(2)),
        ];
        let legal: Vec<TargetRef> = vec![];
        assert!(check_fizzle(&original, &legal));
    }

    #[test]
    fn check_fizzle_some_targets_legal() {
        let original = vec![
            TargetRef::Object(ObjectId(1)),
            TargetRef::Object(ObjectId(2)),
        ];
        let legal = vec![TargetRef::Object(ObjectId(1))];
        assert!(!check_fizzle(&original, &legal));
    }

    #[test]
    fn check_fizzle_no_targets_never_fizzles() {
        let original: Vec<TargetRef> = vec![];
        let legal: Vec<TargetRef> = vec![];
        assert!(!check_fizzle(&original, &legal));
    }

    #[test]
    fn protection_from_red_prevents_red_source_targeting() {
        use crate::types::keywords::ProtectionTarget;
        use crate::types::mana::ManaColor;

        let (mut state, _c0, c1) = setup_with_creatures();

        // Give c1 protection from red
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Protection(ProtectionTarget::Color(ManaColor::Red)));

        // Create a red source spell
        let red_source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&red_source)
            .unwrap()
            .color
            .push(ManaColor::Red);

        // Red source cannot target creature with protection from red
        let targets = find_legal_targets(&state, &creature_filter(), PlayerId(0), red_source);
        assert!(!targets.contains(&TargetRef::Object(c1)));
    }

    #[test]
    fn protection_from_red_allows_blue_source_targeting() {
        use crate::types::keywords::ProtectionTarget;
        use crate::types::mana::ManaColor;

        let (mut state, _c0, c1) = setup_with_creatures();

        // Give c1 protection from red
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Protection(ProtectionTarget::Color(ManaColor::Red)));

        // Create a blue source spell
        let blue_source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Unsummon".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&blue_source)
            .unwrap()
            .color
            .push(ManaColor::Blue);

        // Blue source CAN target creature with protection from red
        let targets = find_legal_targets(&state, &creature_filter(), PlayerId(0), blue_source);
        assert!(targets.contains(&TargetRef::Object(c1)));
    }

    #[test]
    fn protection_from_each_color_blocks_every_color_source() {
        // CR 702.16b + CR 105.2: "Protection from each color" — Akroma's Will
        // / Iridescent Angel scenario. End-to-end: parse the Oracle text via
        // `extract_granted_keyword_list` (which routes through `expand_protection_parts`
        // and emits 5 typed `Protection(Color(X))` keywords), attach the
        // parsed keywords to a creature, and verify every monocolored source
        // is rejected by `find_legal_targets`. Regression test for the bug
        // where "protection from each color" was emitted as the no-op
        // `ProtectionTarget::CardType("each color")`, letting black sources
        // like Dark Impostor target a creature buffed by Akroma's Will.
        use crate::types::mana::ManaColor;

        let keywords = crate::parser::oracle_keyword::extract_granted_keyword_list(
            "protection from each color",
            &["protection".to_string()],
        )
        .expect("'protection from each color' should parse as a keyword line");

        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .extend(keywords);

        for (idx, color) in [
            ManaColor::White,
            ManaColor::Blue,
            ManaColor::Black,
            ManaColor::Red,
            ManaColor::Green,
        ]
        .into_iter()
        .enumerate()
        {
            let source = create_object(
                &mut state,
                CardId(100u64 + idx as u64),
                PlayerId(0),
                format!("{color:?} Source"),
                Zone::Battlefield,
            );
            state.objects.get_mut(&source).unwrap().color.push(color);

            let targets = find_legal_targets(&state, &creature_filter(), PlayerId(0), source);
            assert!(
                !targets.contains(&TargetRef::Object(c1)),
                "creature with protection from each color must reject {color:?} source"
            );
        }
    }

    #[test]
    fn ward_does_not_prevent_targeting() {
        // Ward should be recognized but not block targeting (cost enforcement deferred)
        let (mut state, _c0, c1) = setup_with_creatures();

        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Ward(crate::types::keywords::WardCost::Mana(
                crate::types::mana::ManaCost::Cost {
                    generic: 2,
                    shards: vec![],
                },
            )));

        // Ward creature can still be targeted (cost enforcement is separate)
        let targets = find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99));
        assert!(targets.contains(&TargetRef::Object(c1)));
    }

    // ---- find_legal_targets tests ----

    use crate::types::ability::{ControllerRef, FilterProp, TargetFilter, TypeFilter};

    fn setup_with_typed_creatures() -> (GameState, ObjectId, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);

        // Creature controlled by player 0
        let c0 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&c0).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
        }

        // Creature controlled by player 1
        let c1 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Goblin".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&c1).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
        }

        // Land controlled by player 1
        let land = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Mountain".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
        }

        (state, c0, c1, land)
    }

    #[test]
    fn find_legal_targets_creature_filter() {
        let (state, c0, c1, _land) = setup_with_typed_creatures();
        let filter = TargetFilter::Typed(TypedFilter::creature());
        let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
        assert!(targets.contains(&TargetRef::Object(c0)));
        assert!(targets.contains(&TargetRef::Object(c1)));
        assert_eq!(targets.len(), 2);
    }

    #[test]
    fn find_legal_targets_permanent_opponent_nonland() {
        let (state, _c0, c1, _land) = setup_with_typed_creatures();
        let filter = TargetFilter::Typed(
            TypedFilter::permanent()
                .controller(ControllerRef::Opponent)
                .with_type(TypeFilter::Non(Box::new(TypeFilter::Land))),
        );
        let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
        // Should find opponent's creature but not their land
        assert!(targets.contains(&TargetRef::Object(c1)));
        assert_eq!(targets.len(), 1);
    }

    #[test]
    fn find_legal_targets_permanent_opponent_nonland_via_type_filter() {
        // TypeFilter::Non is case-insensitive via type_filter_matches, so a single test suffices
        let (state, _c0, c1, _land) = setup_with_typed_creatures();
        let filter = TargetFilter::Typed(
            TypedFilter::permanent()
                .controller(ControllerRef::Opponent)
                .with_type(TypeFilter::Non(Box::new(TypeFilter::Land))),
        );
        let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
        assert!(targets.contains(&TargetRef::Object(c1)));
        assert_eq!(targets.len(), 1);
    }

    #[test]
    fn find_legal_targets_honors_in_any_zone() {
        let mut state = GameState::new_two_player(42);
        let hand_card = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Hand Creature".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&hand_card)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let graveyard_card = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Graveyard Creature".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&graveyard_card)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let battlefield_card = create_object(
            &mut state,
            CardId(12),
            PlayerId(1),
            "Battlefield Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&battlefield_card)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let filter = TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::Opponent)
                .properties(vec![FilterProp::InAnyZone {
                    zones: vec![Zone::Hand, Zone::Graveyard],
                }]),
        );
        let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
        assert!(targets.contains(&TargetRef::Object(hand_card)));
        assert!(targets.contains(&TargetRef::Object(graveyard_card)));
        assert!(!targets.contains(&TargetRef::Object(battlefield_card)));
        assert_eq!(targets.len(), 2);
    }

    #[test]
    fn find_legal_targets_any_returns_all_objects_and_players() {
        let (state, c0, c1, land) = setup_with_typed_creatures();
        let targets = find_legal_targets(&state, &TargetFilter::Any, PlayerId(0), ObjectId(99));
        assert!(targets.contains(&TargetRef::Object(c0)));
        assert!(targets.contains(&TargetRef::Object(c1)));
        assert!(targets.contains(&TargetRef::Object(land)));
        assert!(targets.contains(&TargetRef::Player(PlayerId(0))));
        assert!(targets.contains(&TargetRef::Player(PlayerId(1))));
        assert_eq!(targets.len(), 5); // 2 creatures + 1 land + 2 players
    }

    #[test]
    fn find_legal_targets_any_and_another_returns_all_battlefield_objects_and_players() {
        let mut state = GameState::new_two_player(42);
        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let planeswalker = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Jace".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&planeswalker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Planeswalker);

        let battle = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Invasion of Gobakhan".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&battle)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Battle);

        let land = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Island".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let artifact = create_object(
            &mut state,
            CardId(5),
            PlayerId(1),
            "Sol Ring".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&artifact)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);

        let enchantment = create_object(
            &mut state,
            CardId(6),
            PlayerId(1),
            "Blood Moon".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&enchantment)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Enchantment);

        let source = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );

        // Test TargetFilter::Any: includes all battlefield objects + all players
        let any_targets = find_legal_targets(&state, &TargetFilter::Any, PlayerId(0), source);
        assert!(any_targets.contains(&TargetRef::Player(PlayerId(0))));
        assert!(any_targets.contains(&TargetRef::Player(PlayerId(1))));
        assert!(any_targets.contains(&TargetRef::Object(creature)));
        assert!(any_targets.contains(&TargetRef::Object(planeswalker)));
        assert!(any_targets.contains(&TargetRef::Object(battle)));
        assert!(any_targets.contains(&TargetRef::Object(land)));
        assert!(any_targets.contains(&TargetRef::Object(artifact)));
        assert!(any_targets.contains(&TargetRef::Object(enchantment)));
        assert!(any_targets.contains(&TargetRef::Object(source)));
        assert_eq!(any_targets.len(), 9); // 2 players + 7 battlefield permanents

        // Test "any other target" (TypedFilter with FilterProp::Another and empty type_filters):
        // includes all battlefield objects except source + all players
        let other_filter =
            TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Another]));
        let other_targets = find_legal_targets(&state, &other_filter, PlayerId(0), source);
        assert!(other_targets.contains(&TargetRef::Player(PlayerId(0))));
        assert!(other_targets.contains(&TargetRef::Player(PlayerId(1))));
        assert!(other_targets.contains(&TargetRef::Object(creature)));
        assert!(other_targets.contains(&TargetRef::Object(planeswalker)));
        assert!(other_targets.contains(&TargetRef::Object(battle)));
        assert!(other_targets.contains(&TargetRef::Object(land)));
        assert!(other_targets.contains(&TargetRef::Object(artifact)));
        assert!(other_targets.contains(&TargetRef::Object(enchantment)));
        assert!(!other_targets.contains(&TargetRef::Object(source)));
        assert_eq!(other_targets.len(), 8);
    }

    #[test]
    fn find_legal_targets_another_token_does_not_gain_player_and_includes_noncreature_token() {
        let mut state = GameState::new_two_player(42);
        let source_token = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source Token".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&source_token).unwrap().is_token = true;
        state
            .objects
            .get_mut(&source_token)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);

        let treasure_token = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Treasure Token".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&treasure_token).unwrap().is_token = true;
        state
            .objects
            .get_mut(&treasure_token)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);

        let nontoken_artifact = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Sol Ring".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&nontoken_artifact)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);

        // Filter: "another target token" -> TypedFilter with properties [Another, Token]
        let another_token_filter = TargetFilter::Typed(
            TypedFilter::default().properties(vec![FilterProp::Another, FilterProp::Token]),
        );

        let targets = find_legal_targets(&state, &another_token_filter, PlayerId(0), source_token);

        // Players must NOT be legal targets for "another target token"
        assert!(!targets.contains(&TargetRef::Player(PlayerId(0))));
        assert!(!targets.contains(&TargetRef::Player(PlayerId(1))));

        // Noncreature token (Treasure) must be a legal target
        assert!(targets.contains(&TargetRef::Object(treasure_token)));

        // The source token itself must be excluded by Another
        assert!(!targets.contains(&TargetRef::Object(source_token)));

        // Nontoken must be excluded by Token
        assert!(!targets.contains(&TargetRef::Object(nontoken_artifact)));

        assert_eq!(targets, vec![TargetRef::Object(treasure_token)]);

        // Test has_legal_target
        assert!(has_legal_target(
            &state,
            &another_token_filter,
            PlayerId(0),
            source_token
        ));
    }

    #[test]
    fn has_legal_target_cr_115_4_restrictions() {
        let mut state = GameState::new_two_player(42);
        let land = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Island".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Consume Spirit".to_string(),
            Zone::Battlefield,
        );

        // When players are legal targets, Any / Another has legal target
        assert!(has_legal_target(
            &state,
            &TargetFilter::Any,
            PlayerId(0),
            source
        ));

        let other_filter =
            TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Another]));
        assert!(has_legal_target(&state, &other_filter, PlayerId(0), source));
    }

    #[test]
    fn find_legal_targets_player_returns_only_players() {
        let (state, _c0, _c1, _land) = setup_with_typed_creatures();
        let targets = find_legal_targets(&state, &TargetFilter::Player, PlayerId(0), ObjectId(99));
        assert_eq!(targets.len(), 2);
        assert!(targets.contains(&TargetRef::Player(PlayerId(0))));
        assert!(targets.contains(&TargetRef::Player(PlayerId(1))));
    }

    #[test]
    fn find_legal_targets_specific_player_returns_only_that_player() {
        let (state, _c0, _c1, _land) = setup_with_typed_creatures();
        let targets = find_legal_targets(
            &state,
            &TargetFilter::SpecificPlayer { id: PlayerId(1) },
            PlayerId(0),
            ObjectId(99),
        );
        assert_eq!(targets, vec![TargetRef::Player(PlayerId(1))]);
    }

    #[test]
    fn find_legal_targets_specific_player_excludes_ineligible_player() {
        let (mut state, _c0, _c1, _land) = setup_with_typed_creatures();
        state.players[1].is_eliminated = true;
        let targets = find_legal_targets(
            &state,
            &TargetFilter::SpecificPlayer { id: PlayerId(1) },
            PlayerId(0),
            ObjectId(99),
        );
        assert!(targets.is_empty());
    }

    /// CR 800.4 + CR 102.1: a seat that has left the game is no longer one of the people
    /// in the game, so nothing may choose it — which is why `find_legal_targets` omits it
    /// in multiplayer.
    /// Regression: AI was targeting dead opponents in commander multiplayer.
    #[test]
    fn find_legal_targets_excludes_eliminated_player() {
        let (mut state, _c0, _c1, _land) = setup_with_typed_creatures();
        state.players[1].is_eliminated = true;
        state.eliminated_players.push(PlayerId(1));

        // EVERY negative below is PAIRED with a positive reach-guard. Without them a
        // `find_legal_targets` that returned nothing at all — because it bailed before it
        // ever evaluated player legality — would satisfy all three "must not contain"
        // assertions and the row would certify an unreached code path.
        let player_targets =
            find_legal_targets(&state, &TargetFilter::Player, PlayerId(0), ObjectId(99));
        assert!(
            player_targets.contains(&TargetRef::Player(PlayerId(0))),
            "reach-guard: the LIVING player must still be a legal `Player` target, or the \
             exclusion below proves nothing about elimination"
        );
        assert!(
            !player_targets.contains(&TargetRef::Player(PlayerId(1))),
            "eliminated player must not appear in legal targets"
        );

        let any_targets = find_legal_targets(&state, &TargetFilter::Any, PlayerId(0), ObjectId(99));
        assert!(
            any_targets.contains(&TargetRef::Player(PlayerId(0))),
            "reach-guard: the LIVING player must still be reachable under `Any`"
        );
        assert!(
            !any_targets.contains(&TargetRef::Player(PlayerId(1))),
            "eliminated player must not appear under TargetFilter::Any either"
        );

        // The opponent arm needs a THIRD seat. In the 2p fixture, eliminating P1 removes
        // P0's only opponent, so "the eliminated opponent is absent" would hold for a
        // filter that simply never yields players — the assertion would be vacuous by
        // construction. A live opponent alongside the eliminated one is what makes the
        // exclusion attributable to elimination.
        use crate::types::format::FormatConfig;
        let mut three = GameState::new(FormatConfig::standard(), 3, 42);
        three.players[1].is_eliminated = true;
        three.eliminated_players.push(PlayerId(1));
        let opponent_filter =
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent));
        let opp_targets = find_legal_targets(&three, &opponent_filter, PlayerId(0), ObjectId(99));
        assert!(
            opp_targets.contains(&TargetRef::Player(PlayerId(2))),
            "reach-guard: the LIVING opponent must match 'target opponent', or the \
             exclusion below is vacuous — got {opp_targets:?}"
        );
        assert!(
            !opp_targets.contains(&TargetRef::Player(PlayerId(1))),
            "eliminated opponent must not match 'target opponent'"
        );
    }

    #[test]
    fn find_legal_targets_opponent_as_player() {
        let (state, _c0, _c1, _land) = setup_with_typed_creatures();
        let filter =
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent));
        let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
        assert_eq!(targets.len(), 1);
        assert!(targets.contains(&TargetRef::Player(PlayerId(1))));
    }

    #[test]
    fn find_legal_targets_respects_hexproof() {
        let (mut state, _c0, c1, _land) = setup_with_typed_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Hexproof);
        let filter = TargetFilter::Typed(TypedFilter::creature());
        // Player 0 can't target hexproof creature controlled by player 1
        let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
        assert!(!targets.contains(&TargetRef::Object(c1)));
    }

    #[test]
    fn find_legal_targets_card_returns_stack_spells() {
        let (mut state, _c0, _c1, _land) = setup_with_typed_creatures();
        // Add a spell to the stack
        let spell_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Test Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(crate::types::game_state::StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: crate::types::game_state::StackEntryKind::Spell {
                card_id: CardId(100),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let filter = TargetFilter::Typed(TypedFilter::card());
        let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
        assert!(targets.contains(&TargetRef::Object(spell_id)));
    }

    #[test]
    fn find_legal_stack_spell_targets_exclude_casting_spell_itself() {
        let mut state = GameState::new_two_player(42);
        let counter = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Counterspell".to_string(),
            Zone::Stack,
        );
        let opponent_spell = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Spell".to_string(),
            Zone::Stack,
        );
        for (id, controller) in [(counter, PlayerId(0)), (opponent_spell, PlayerId(1))] {
            state.stack.push_back(crate::types::game_state::StackEntry {
                id,
                source_id: id,
                controller,
                kind: crate::types::game_state::StackEntryKind::Spell {
                    card_id: CardId(0),
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
        }
        let targets = find_legal_targets(&state, &TargetFilter::StackSpell, PlayerId(0), counter);
        assert!(targets.contains(&TargetRef::Object(opponent_spell)));
        assert!(!targets.contains(&TargetRef::Object(counter)));
    }

    fn any_stack_ability() -> TargetFilter {
        TargetFilter::StackAbility {
            controller: None,
            tag: None,
            kind: None,
        }
    }

    fn textless_ability(source: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            crate::types::ability::Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        )
    }

    /// Pushes an ability entry the way production does: a fresh entry id that
    /// is not inserted into `state.objects`.
    fn push_ability_entry(
        state: &mut GameState,
        source: ObjectId,
        controller: PlayerId,
        kind: fn(ObjectId, Box<ResolvedAbility>) -> StackEntryKind,
    ) -> ObjectId {
        let id = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        state.stack.push_back(StackEntry {
            id,
            source_id: source,
            controller,
            kind: kind(source, Box::new(textless_ability(source))),
        });
        id
    }

    fn triggered_kind(source_id: ObjectId, ability: Box<ResolvedAbility>) -> StackEntryKind {
        StackEntryKind::TriggeredAbility {
            source_id,
            ability,
            condition: None,
            trigger_event: None,
            description: None,
            source_name: String::new(),
            subject_match_count: None,
            damage_total: None,
            die_result: None,
            provenance: None,
        }
    }

    fn activated_kind(source_id: ObjectId, ability: Box<ResolvedAbility>) -> StackEntryKind {
        StackEntryKind::ActivatedAbility { source_id, ability }
    }

    fn push_spell_entry(state: &mut GameState, name: &str, controller: PlayerId) -> ObjectId {
        let id = create_object(state, CardId(0), controller, name.to_string(), Zone::Stack);
        state.stack.push_back(StackEntry {
            id,
            source_id: id,
            controller,
            kind: StackEntryKind::Spell {
                card_id: CardId(0),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        id
    }

    /// Stack bottom → top: a spell, an activated ability, an emblem's trigger
    /// (its source is in the command zone, CR 114.4), then two triggers of the
    /// same source S — the shape of a doubled Tishana's Tidebinder enters
    /// trigger ("counter up to one target activated or triggered ability"),
    /// whose second instance is under construction (CR 603.3d).
    struct ConstructionStack {
        state: GameState,
        source: ObjectId,
        other_source: ObjectId,
        spell: ObjectId,
        activated: ObjectId,
        emblem_trigger: ObjectId,
        first: ObjectId,
        second: ObjectId,
    }

    fn construction_stack() -> ConstructionStack {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Trigger Source".to_string(),
            Zone::Battlefield,
        );
        let other_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Ability Source".to_string(),
            Zone::Battlefield,
        );
        let emblem = crate::game::effects::create_emblem::grant_emblem(
            &mut state,
            PlayerId(1),
            vec![],
            vec![],
            vec![],
        );
        assert_eq!(state.objects[&emblem].zone, Zone::Command);
        let spell = push_spell_entry(&mut state, "Opponent Spell", PlayerId(1));
        let activated = push_ability_entry(&mut state, other_source, PlayerId(1), activated_kind);
        let emblem_trigger = push_ability_entry(&mut state, emblem, PlayerId(1), triggered_kind);
        let first = push_ability_entry(&mut state, source, PlayerId(0), triggered_kind);
        let second = push_ability_entry(&mut state, source, PlayerId(0), triggered_kind);
        state.pending_trigger_entry = Some(second);
        ConstructionStack {
            state,
            source,
            other_source,
            spell,
            activated,
            emblem_trigger,
            first,
            second,
        }
    }

    /// CR 115.5 + CR 603.3 + CR 603.3d: the trigger whose targets are being
    /// chosen is already the topmost stack object and is not offered itself.
    /// Every other ability stays legal: an activated ability, an emblem's
    /// trigger, and the same source's other trigger.
    #[test]
    fn trigger_under_construction_is_not_offered_itself() {
        let mut fixture = construction_stack();
        let ability = textless_ability(fixture.source);
        let targets =
            find_legal_targets_for_ability(&fixture.state, &any_stack_ability(), &ability);
        for legal in [fixture.activated, fixture.emblem_trigger, fixture.first] {
            assert!(targets.contains(&TargetRef::Object(legal)), "{legal:?}");
        }
        assert!(
            !targets.contains(&TargetRef::Object(fixture.second)),
            "CR 115.5: the trigger under construction is not its own target"
        );

        // The construction cursor is what refuses: without it the same entry
        // is an ordinary stack object.
        fixture.state.pending_trigger_entry = None;
        let targets =
            find_legal_targets_for_ability(&fixture.state, &any_stack_ability(), &ability);
        assert!(targets.contains(&TargetRef::Object(fixture.second)));
    }

    /// The exclusion keys on the cursor's identity, not on its presence: an
    /// ability of another source, or a cursor that no longer names the stack
    /// top, excludes nothing; the stack-spell leg is unaffected.
    #[test]
    fn trigger_under_construction_exclusion_needs_its_own_identity() {
        let mut fixture = construction_stack();
        let own = textless_ability(fixture.source);
        let targets = find_legal_targets_for_ability(&fixture.state, &any_stack_ability(), &own);
        assert!(!targets.contains(&TargetRef::Object(fixture.second)));

        // (i) Another source's ability enumerating during the construction.
        let foreign = textless_ability(fixture.other_source);
        let targets =
            find_legal_targets_for_ability(&fixture.state, &any_stack_ability(), &foreign);
        assert!(targets.contains(&TargetRef::Object(fixture.second)));

        // (iii) Spell and ability legs together.
        let either = TargetFilter::Or {
            filters: vec![TargetFilter::StackSpell, any_stack_ability()],
        };
        let targets = find_legal_targets_for_ability(&fixture.state, &either, &own);
        assert!(targets.contains(&TargetRef::Object(fixture.spell)));
        assert!(targets.contains(&TargetRef::Object(fixture.first)));
        assert!(!targets.contains(&TargetRef::Object(fixture.second)));

        // (ii) A cursor that does not name the stack top excludes nothing.
        fixture.state.pending_trigger_entry = Some(fixture.first);
        let targets = find_legal_targets_for_ability(&fixture.state, &any_stack_ability(), &own);
        assert!(targets.contains(&TargetRef::Object(fixture.first)));
        assert!(targets.contains(&TargetRef::Object(fixture.second)));
    }

    /// CR 603.12 + CR 608.2n: a reflexive trigger created while its spell
    /// resolves never targets that spell, and (CR 603.3d + CR 115.5) never
    /// itself. Both exclusions hold at once.
    #[test]
    fn reflexive_trigger_excludes_its_resolving_spell_and_itself() {
        let mut state = GameState::new_two_player(42);
        let resolving = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Resolving Spell".to_string(),
            Zone::Stack,
        );
        state.resolving_stack_entry = Some(StackEntry {
            id: resolving,
            source_id: resolving,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let opponent_spell = push_spell_entry(&mut state, "Opponent Spell", PlayerId(1));
        let reflexive = push_ability_entry(&mut state, resolving, PlayerId(0), triggered_kind);
        let ability = textless_ability(resolving);

        let assert_spell_exclusion = |state: &GameState| {
            let spells = find_legal_targets_for_ability(state, &TargetFilter::StackSpell, &ability);
            assert!(spells.contains(&TargetRef::Object(opponent_spell)));
            assert!(
                !spells.contains(&TargetRef::Object(resolving)),
                "the resolving spell is not a target of its own reflexive trigger"
            );
        };
        let abilities_offered = |state: &GameState| {
            find_legal_targets_for_ability(state, &any_stack_ability(), &ability)
        };

        state.pending_trigger_entry = Some(reflexive);
        assert_spell_exclusion(&state);
        assert!(
            !abilities_offered(&state).contains(&TargetRef::Object(reflexive)),
            "CR 115.5: the reflexive trigger is not its own target"
        );

        // Without the construction cursor the spell exclusion is unchanged and
        // the entry is an ordinary stack object.
        state.pending_trigger_entry = None;
        assert_spell_exclusion(&state);
        assert!(abilities_offered(&state).contains(&TargetRef::Object(reflexive)));
    }

    #[test]
    fn stack_spell_with_hexproof_shroud_or_protection_is_still_targetable() {
        // CR 702.11b / CR 702.18a / CR 702.16b: hexproof, shroud and protection
        // restrict PERMANENTS (CR 113.6). A creature spell carrying them (Narset,
        // Enlightened Master) is a legal Counterspell target on the stack. Field
        // report 2026-10-13: an opponent's Narset cast from the command zone could
        // not be countered.
        for keyword in [
            Keyword::Hexproof,
            Keyword::Shroud,
            Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Blue)),
            Keyword::Protection(crate::types::keywords::ProtectionTarget::Color(
                ManaColor::Blue,
            )),
        ] {
            let mut state = GameState::new_two_player(42);
            let counter = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Counterspell".to_string(),
                Zone::Stack,
            );
            state
                .objects
                .get_mut(&counter)
                .unwrap()
                .color
                .push(ManaColor::Blue);
            let creature_spell = create_object(
                &mut state,
                CardId(2),
                PlayerId(1),
                "Narset, Enlightened Master".to_string(),
                Zone::Stack,
            );
            state
                .objects
                .get_mut(&creature_spell)
                .unwrap()
                .keywords
                .push(keyword.clone());
            state.stack.push_back(crate::types::game_state::StackEntry {
                id: creature_spell,
                source_id: creature_spell,
                controller: PlayerId(1),
                kind: crate::types::game_state::StackEntryKind::Spell {
                    card_id: CardId(2),
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
            let targets =
                find_legal_targets(&state, &TargetFilter::StackSpell, PlayerId(0), counter);
            assert!(
                targets.contains(&TargetRef::Object(creature_spell)),
                "{keyword:?} on a spell must not stop a counterspell from targeting it"
            );
        }
    }

    /// CR 113.6 + CR 113.6b: off the battlefield the one restriction left is a
    /// `CantBeTargeted` static, and only when it functions in the object's zone.
    /// The same graveyard card is untargetable when its static names the
    /// graveyard, and targetable when the static is battlefield-only (empty
    /// `active_zones`).
    #[test]
    fn off_battlefield_cant_be_targeted_static_applies_only_in_its_zones() {
        let filter =
            TargetFilter::Typed(TypedFilter::card().properties(vec![FilterProp::InZone {
                zone: Zone::Graveyard,
            }]));
        for (active_zones, targetable) in [(vec![Zone::Graveyard], false), (vec![], true)] {
            let mut state = GameState::new_two_player(42);
            let card = create_object(
                &mut state,
                CardId(1),
                PlayerId(1),
                "Grave Card".to_string(),
                Zone::Graveyard,
            );
            state
                .objects
                .get_mut(&card)
                .unwrap()
                .static_definitions
                .push(
                    crate::types::ability::StaticDefinition::new(
                        crate::types::statics::StaticMode::CantBeTargeted {
                            who: crate::types::statics::ProhibitionScope::AllPlayers,
                            by: None,
                        },
                    )
                    .affected(TargetFilter::SelfRef)
                    .active_zones(active_zones.clone()),
                );
            let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
            assert_eq!(
                targets.contains(&TargetRef::Object(card)),
                targetable,
                "CantBeTargeted with active_zones {active_zones:?}"
            );
        }
    }

    #[test]
    fn find_legal_targets_stack_restriction_excludes_battlefield() {
        use crate::types::ability::FilterProp;
        let (mut state, c0, _c1, _land) = setup_with_typed_creatures();

        // Make c0 an artifact permanent on the battlefield.
        state
            .objects
            .get_mut(&c0)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Artifact);

        // Add an artifact spell to the stack.
        let spell_id = create_object(
            &mut state,
            CardId(200),
            PlayerId(1),
            "Artifact Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(crate::types::game_state::StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(1),
            kind: crate::types::game_state::StackEntryKind::Spell {
                card_id: CardId(200),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let spell_obj = state.objects.get_mut(&spell_id).unwrap();
        spell_obj
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Artifact);
        spell_obj.zone = crate::types::zones::Zone::Stack;

        let filter = TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Artifact)
                .properties(vec![FilterProp::InZone { zone: Zone::Stack }]),
        );
        let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
        assert!(targets.contains(&TargetRef::Object(spell_id)));
        assert!(!targets.contains(&TargetRef::Object(c0)));
    }

    #[test]
    fn aang_airbend_filter_targets_stack_spells_and_other_creatures() {
        use crate::types::ability::Effect;

        let (mut state, source_id, other_creature, land) = setup_with_typed_creatures();
        let spell_id = create_object(
            &mut state,
            CardId(300),
            PlayerId(1),
            "Mightform Harmonizer".to_string(),
            Zone::Stack,
        );
        {
            let spell = state.objects.get_mut(&spell_id).unwrap();
            spell.card_types.core_types.push(CoreType::Instant);
        }
        state.stack.push_back(crate::types::game_state::StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(1),
            kind: crate::types::game_state::StackEntryKind::Spell {
                card_id: CardId(300),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let effect = crate::parser::oracle_effect::parse_effect(
            "airbend up to one other target creature or spell",
        );
        let filter = match effect {
            Effect::ChangeZone { target, .. } => target,
            other => panic!("expected ChangeZone target, got {other:?}"),
        };

        let targets = find_legal_targets(&state, &filter, PlayerId(0), source_id);
        assert!(targets.contains(&TargetRef::Object(other_creature)));
        assert!(targets.contains(&TargetRef::Object(spell_id)));
        assert!(!targets.contains(&TargetRef::Object(source_id)));
        assert!(!targets.contains(&TargetRef::Object(land)));
    }

    #[test]
    fn stack_spell_or_creature_filter_matches_spells_and_creatures_only() {
        let (mut state, source_id, creature, land) = setup_with_typed_creatures();
        let spell_id = create_object(
            &mut state,
            CardId(301),
            PlayerId(1),
            "Stack Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(crate::types::game_state::StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(1),
            kind: crate::types::game_state::StackEntryKind::Spell {
                card_id: CardId(301),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let ability_id = create_object(
            &mut state,
            CardId(302),
            PlayerId(1),
            "Stack Ability".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(crate::types::game_state::StackEntry {
            id: ability_id,
            source_id,
            controller: PlayerId(1),
            kind: crate::types::game_state::StackEntryKind::KeywordAction {
                action: crate::types::ability::KeywordAction::equip(
                    &state.objects[&source_id],
                    &state.objects[&creature],
                ),
            },
        });

        let filter = TargetFilter::Or {
            filters: vec![
                TargetFilter::StackSpell,
                TargetFilter::Typed(TypedFilter::creature()),
            ],
        };
        let targets = find_legal_targets(&state, &filter, PlayerId(0), source_id);

        assert!(targets.contains(&TargetRef::Object(spell_id)));
        assert!(targets.contains(&TargetRef::Object(creature)));
        assert!(!targets.contains(&TargetRef::Object(ability_id)));
        assert!(!targets.contains(&TargetRef::Object(land)));
    }

    #[test]
    fn explicit_stack_zone_composed_stack_spell_filter_matches_instant_spell() {
        let (mut state, source_id, creature, _land) = setup_with_typed_creatures();
        let instant_id = create_object(
            &mut state,
            CardId(303),
            PlayerId(1),
            "Instant Spell".to_string(),
            Zone::Stack,
        );
        state
            .objects
            .get_mut(&instant_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);
        state.stack.push_back(crate::types::game_state::StackEntry {
            id: instant_id,
            source_id: instant_id,
            controller: PlayerId(1),
            kind: crate::types::game_state::StackEntryKind::Spell {
                card_id: CardId(303),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let sorcery_id = create_object(
            &mut state,
            CardId(304),
            PlayerId(1),
            "Sorcery Spell".to_string(),
            Zone::Stack,
        );
        state
            .objects
            .get_mut(&sorcery_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Sorcery);
        state.stack.push_back(crate::types::game_state::StackEntry {
            id: sorcery_id,
            source_id: sorcery_id,
            controller: PlayerId(1),
            kind: crate::types::game_state::StackEntryKind::Spell {
                card_id: CardId(304),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let ability_id = create_object(
            &mut state,
            CardId(305),
            PlayerId(1),
            "Stack Ability".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(crate::types::game_state::StackEntry {
            id: ability_id,
            source_id,
            controller: PlayerId(1),
            kind: crate::types::game_state::StackEntryKind::KeywordAction {
                action: crate::types::ability::KeywordAction::equip(
                    &state.objects[&source_id],
                    &state.objects[&creature],
                ),
            },
        });

        let filter = TargetFilter::And {
            filters: vec![
                TargetFilter::StackSpell,
                TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Instant)
                        .properties(vec![FilterProp::InZone { zone: Zone::Stack }]),
                ),
            ],
        };
        let targets = find_legal_targets(&state, &filter, PlayerId(0), source_id);

        assert!(targets.contains(&TargetRef::Object(instant_id)));
        assert!(!targets.contains(&TargetRef::Object(sorcery_id)));
        assert!(!targets.contains(&TargetRef::Object(ability_id)));
    }

    #[test]
    fn find_legal_targets_graveyard_finds_graveyard_cards() {
        let mut state = GameState::new_two_player(42);

        // Card in player 0's graveyard
        let gy_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Dead Bear".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&gy_card)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Card on battlefield (should NOT be found)
        let bf_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Live Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bf_card)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let filter =
            TargetFilter::Typed(TypedFilter::card().properties(vec![FilterProp::InZone {
                zone: Zone::Graveyard,
            }]));
        let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
        assert!(targets.contains(&TargetRef::Object(gy_card)));
        assert!(!targets.contains(&TargetRef::Object(bf_card)));
    }

    #[test]
    fn find_legal_targets_graveyard_excludes_battlefield() {
        let mut state = GameState::new_two_player(42);

        let bf_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bf_card)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let filter =
            TargetFilter::Typed(TypedFilter::card().properties(vec![FilterProp::InZone {
                zone: Zone::Graveyard,
            }]));
        let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
        assert!(targets.is_empty());
    }

    /// CR 702.16b + CR 110.1 + CR 113.6: protection is worded for a permanent or
    /// player, so a protection-from-red creature CARD in a graveyard is a legal
    /// target for a red source (as hexproof is, below).
    #[test]
    fn protection_does_not_block_graveyard_targeting() {
        use crate::types::keywords::ProtectionTarget;
        use crate::types::mana::ManaColor;

        let mut state = GameState::new_two_player(42);

        let gy_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Protected Creature".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&gy_card).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.keywords
                .push(Keyword::Protection(ProtectionTarget::Color(ManaColor::Red)));
        }

        // Red source trying to target graveyard card
        let red_source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Red Spell".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&red_source)
            .unwrap()
            .color
            .push(ManaColor::Red);

        let filter =
            TargetFilter::Typed(TypedFilter::card().properties(vec![FilterProp::InZone {
                zone: Zone::Graveyard,
            }]));
        let targets = find_legal_targets(&state, &filter, PlayerId(0), red_source);
        assert!(targets.contains(&TargetRef::Object(gy_card)));
    }

    #[test]
    fn hexproof_does_not_block_graveyard_targeting() {
        let mut state = GameState::new_two_player(42);

        let gy_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Hexproof Creature".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&gy_card).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.keywords.push(Keyword::Hexproof);
        }

        let filter =
            TargetFilter::Typed(TypedFilter::card().properties(vec![FilterProp::InZone {
                zone: Zone::Graveyard,
            }]));
        // Opponent (player 0) CAN target hexproof card in graveyard
        let targets = find_legal_targets(&state, &filter, PlayerId(0), ObjectId(99));
        assert!(targets.contains(&TargetRef::Object(gy_card)));
    }

    #[test]
    fn extract_player_from_damage_dealt_returns_damaged_player() {
        // CR 603.7c: "that player" for DamageDone triggers refers to the damaged player.
        let state = GameState::new_two_player(42);
        let event = crate::types::events::GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(10),
            target: TargetRef::Player(PlayerId(1)),
            amount: 3,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let result = extract_player_from_event(&event, &state);
        // Should return the damaged player (PlayerId(1)), not the source's controller.
        assert_eq!(result, Some(PlayerId(1)));
    }

    #[test]
    fn extract_player_from_damage_dealt_to_creature_returns_controller() {
        // When damage targets a creature, "that player" resolves to the creature's controller.
        let mut state = GameState::new_two_player(42);
        let creature_id = create_object(
            &mut state,
            crate::types::identifiers::CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        let event = crate::types::events::GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(10),
            target: TargetRef::Object(creature_id),
            amount: 2,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let result = extract_player_from_event(&event, &state);
        assert_eq!(result, Some(PlayerId(1)));
    }

    /// CR 603.6 + CR 109.4 + CR 603.10a: For `ZoneChanged` events
    /// (ETB, dies, discard, return-to-hand), `TriggeringPlayer` must
    /// resolve to the moving object's controller as captured in the
    /// `ZoneChangeRecord` snapshot — NOT the ability controller and
    /// NOT `None`. Regression discriminator for #546 (the original
    /// report) and #560 (Suture Priest), where the wildcard arm's
    /// `None` fallback caused `LoseLife { target: TriggeringPlayer }`
    /// to revert to the ability controller (Suture Priest's controller) via
    /// `resolve_player_for_context_ref`'s ability-controller fallback,
    /// damaging the wrong player.
    ///
    /// Table-driven across ETB (None→Battlefield), dies
    /// (Battlefield→Graveyard), and discard (Hand→Graveyard) so a
    /// future arm that accidentally discriminates by `from_zone` would
    /// be caught.
    #[test]
    fn extract_player_from_zone_change_returns_moving_objects_controller() {
        use crate::types::events::GameEvent;
        use crate::types::game_state::ZoneChangeRecord;
        use crate::types::zones::Zone;

        let state = GameState::new_two_player(42);

        for (label, from, to) in [
            (
                "ETB (Suture Priest #560 opponent creature enters)",
                None,
                Zone::Battlefield,
            ),
            (
                "Dies (Massacre Wurm class battlefield→graveyard)",
                Some(Zone::Battlefield),
                Zone::Graveyard,
            ),
            (
                "Discard (hand→graveyard)",
                Some(Zone::Hand),
                Zone::Graveyard,
            ),
        ] {
            let record = ZoneChangeRecord {
                departed_face_down: None,
                controller: PlayerId(1),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(0),
                    controller: PlayerId(1),
                },
                ..ZoneChangeRecord::test_minimal(ObjectId(7), from, to)
            };
            let event = GameEvent::ZoneChanged {
                object_id: ObjectId(7),
                from,
                to,
                record: Box::new(record),
            };
            let result = extract_player_from_event(&event, &state);
            assert_eq!(
                result,
                Some(PlayerId(1)),
                "{label}: ZoneChanged must surface the moving object's controller (was: {result:?})",
            );
        }
    }

    /// End-to-end integration discriminator through the resolver chain
    /// `resolve_player_for_context_ref → resolve_event_context_target →
    /// extract_player_from_event` — the actual code path the bug report
    /// hit. Pre-fix the inner helper returned `None` for `ZoneChanged`,
    /// the outer resolver fell back through to `ability.controller`,
    /// and Suture Priest's "its controller loses 1 life" deducted from
    /// the Priest's owner (P0) rather than the entering creature's
    /// controller (P1). Post-fix the chain surfaces P1.
    ///
    /// This is the SUTURE-PRIEST scenario from #560 in miniature: a
    /// `LoseLife` ability owned by P0, triggered by a ZoneChanged event
    /// whose record's controller is P1. The assertion proves the
    /// resolver routes the life loss to P1, not P0. Reverting the
    /// new `ZoneChanged` arm in `extract_player_from_event` makes this
    /// test return `PlayerId(0)` and the assertion fires.
    #[test]
    fn resolve_player_for_context_ref_uses_zone_change_controller_not_ability_controller() {
        use crate::game::effects::resolve_player_for_context_ref;
        use crate::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter};
        use crate::types::events::GameEvent;
        use crate::types::game_state::ZoneChangeRecord;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        // Suture Priest is controlled by P0; its trigger says "opponent's
        // creature entered, its controller loses 1 life." The entering
        // creature is controlled by P1. The trigger event must carry the
        // entering controller (P1) in the record.
        let suture_priest_id = ObjectId(100);
        let entering_creature_id = ObjectId(200);
        let record = ZoneChangeRecord {
            departed_face_down: None,
            controller: PlayerId(1),
            arrival: crate::types::game_state::ArrivalIdentity {
                owner: PlayerId(0),
                controller: PlayerId(1),
            },
            ..ZoneChangeRecord::test_minimal(entering_creature_id, None, Zone::Battlefield)
        };
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: entering_creature_id,
            from: None,
            to: Zone::Battlefield,
            record: Box::new(record),
        });

        // The LoseLife effect with `target: TriggeringPlayer` is the
        // shape that Suture Priest's second trigger lowers to. Build a
        // ResolvedAbility for it whose `controller` is P0 (the Priest's
        // owner) — the asymmetry between ability.controller (P0) and
        // the record's controller (P1) is what discriminates the fix.
        let ability = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 1 },
                target: Some(TargetFilter::TriggeringPlayer),
            },
            Vec::new(),
            suture_priest_id,
            PlayerId(0),
        );

        let resolved =
            resolve_player_for_context_ref(&state, &ability, &TargetFilter::TriggeringPlayer);
        assert_eq!(
            resolved,
            Some(PlayerId(1)),
            "TriggeringPlayer on a ZoneChanged event must resolve to the entering \
             creature's controller (P1), not the Suture Priest controller (P0)",
        );
    }

    #[test]
    fn extract_player_from_player_action_returns_acting_player() {
        let state = GameState::new_two_player(42);
        let event = crate::types::events::GameEvent::PlayerPerformedAction {
            player_id: PlayerId(1),
            action: crate::types::events::PlayerActionKind::Scry,
            look_count: None,
            scry_bottom_count: None,
            scry_top_count: None,
        };
        let result = extract_player_from_event(&event, &state);
        assert_eq!(result, Some(PlayerId(1)));
    }

    // --- CR 702.11d: HexproofFrom targeting tests ---

    #[test]
    fn hexproof_from_color_prevents_opponent_targeting() {
        use crate::types::keywords::HexproofFilter;
        use crate::types::mana::ManaColor;

        let (mut state, _c0, c1) = setup_with_creatures();
        // Give c1 (player 1's creature) hexproof from red
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Red)));

        // Create a red source spell on the stack controlled by player 0
        let source_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .color
            .push(ManaColor::Red);

        // Player 0 (opponent) targeting c1 with a red source — should fail
        let obj = state.objects.get(&c1).unwrap();
        assert!(!can_target(
            obj,
            PlayerId(0),
            source_id,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(0)),
            &state
        ));
    }

    #[test]
    fn hexproof_from_color_allows_non_matching_opponent_targeting() {
        use crate::types::keywords::HexproofFilter;
        use crate::types::mana::ManaColor;

        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Red)));

        // Create a blue source
        let source_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Counterspell".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .color
            .push(ManaColor::Blue);

        // Player 0 targeting c1 with a blue source — should succeed
        let obj = state.objects.get(&c1).unwrap();
        assert!(can_target(
            obj,
            PlayerId(0),
            source_id,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(0)),
            &state
        ));
    }

    #[test]
    fn hexproof_from_color_allows_controller_targeting() {
        use crate::types::keywords::HexproofFilter;
        use crate::types::mana::ManaColor;

        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::HexproofFrom(HexproofFilter::Color(ManaColor::Red)));

        // Create a red source controlled by the same player (player 1)
        let source_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(1),
            "Own Red Spell".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .color
            .push(ManaColor::Red);

        // Controller targeting own creature — should succeed regardless
        let obj = state.objects.get(&c1).unwrap();
        assert!(can_target(
            obj,
            PlayerId(1),
            source_id,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(1)),
            &state
        ));
    }

    #[test]
    fn hexproof_filter_matches_card_type() {
        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::HexproofFrom(HexproofFilter::CardType(
                "artifacts".to_string(),
            )));

        // Create an artifact source
        let source_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Artifact Source".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);

        let obj = state.objects.get(&c1).unwrap();
        assert!(!can_target(
            obj,
            PlayerId(0),
            source_id,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(0)),
            &state
        ));
    }

    #[test]
    fn hexproof_filter_matches_monocolored() {
        use crate::types::mana::ManaColor;

        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::HexproofFrom(HexproofFilter::Quality(
                "monocolored".to_string(),
            )));

        // Monocolored source (exactly 1 color)
        let source_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Mono Red".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .color
            .push(ManaColor::Red);

        let obj = state.objects.get(&c1).unwrap();
        assert!(!can_target(
            obj,
            PlayerId(0),
            source_id,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(0)),
            &state
        ));

        // Multicolored source — NOT blocked by "hexproof from monocolored"
        let multi_id = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Multi Source".to_string(),
            Zone::Battlefield,
        );
        {
            let multi = state.objects.get_mut(&multi_id).unwrap();
            multi.color.push(ManaColor::Red);
            multi.color.push(ManaColor::Blue);
        }
        let obj = state.objects.get(&c1).unwrap();
        assert!(can_target(
            obj,
            PlayerId(0),
            multi_id,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(0)),
            &state
        ));
    }

    #[test]
    fn protection_from_instants_blocks_targeting() {
        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Protection(ProtectionTarget::CardType(
                "instants".to_string(),
            )));

        let source_id = create_object(
            &mut state,
            CardId(102),
            PlayerId(0),
            "Shock".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);

        let obj = state.objects.get(&c1).unwrap();
        assert!(!can_target(
            obj,
            PlayerId(0),
            source_id,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(0)),
            &state
        ));
    }

    #[test]
    fn protection_from_mana_value_filter_blocks_targeting() {
        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Protection(ProtectionTarget::Filter(
                TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: QuantityExpr::Fixed { value: 3 },
                }])),
            )));

        let low_mv_source = create_object(
            &mut state,
            CardId(103),
            PlayerId(0),
            "Small Spell".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&low_mv_source).unwrap().mana_cost =
            crate::types::mana::ManaCost::Cost {
                generic: 3,
                shards: vec![],
            };

        let high_mv_source = create_object(
            &mut state,
            CardId(104),
            PlayerId(0),
            "Large Spell".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&high_mv_source).unwrap().mana_cost =
            crate::types::mana::ManaCost::Cost {
                generic: 4,
                shards: vec![],
            };

        let obj = state.objects.get(&c1).unwrap();
        assert!(!can_target(
            obj,
            PlayerId(0),
            low_mv_source,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(0)),
            &state
        ));
        assert!(can_target(
            obj,
            PlayerId(0),
            high_mv_source,
            crate::game::static_abilities::player_ignores_hexproof(&state, PlayerId(0)),
            &state
        ));
    }

    /// CR 702.11c: A player with hexproof (Crystal Barricade / Sigarda player
    /// half) cannot be targeted by an opponent, but remains a legal target of
    /// their own spells/abilities.
    #[test]
    fn find_legal_targets_excludes_player_hexproof_from_opponents() {
        use crate::types::ability::{ControllerRef, StaticDefinition, TypedFilter};
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        // Sigarda-class grantor on P0 carries player-scope Hexproof.
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "You Have Hexproof Source".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&grantor).unwrap().static_definitions =
            vec![
                StaticDefinition::new(StaticMode::Hexproof).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            ]
            .into();
        crate::game::layers::flush_layers(&mut state);

        let opponent_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Bolt".to_string(),
            Zone::Battlefield,
        );
        let own_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Own Targeting Spell".to_string(),
            Zone::Battlefield,
        );

        let opponent_targets =
            find_legal_targets(&state, &TargetFilter::Any, PlayerId(1), opponent_source);
        assert!(
            !opponent_targets.contains(&TargetRef::Player(PlayerId(0))),
            "opponent must NOT be able to target a hexproof player, got {opponent_targets:?}"
        );
        assert!(
            opponent_targets.contains(&TargetRef::Player(PlayerId(1))),
            "opponent remains able to target themselves (no hexproof on P1)"
        );

        let own_targets = find_legal_targets(&state, &TargetFilter::Any, PlayerId(0), own_source);
        assert!(
            own_targets.contains(&TargetRef::Player(PlayerId(0))),
            "controller may still target themselves despite having hexproof, got {own_targets:?}"
        );
    }

    /// CR 702.11c: Typed "target opponent" enumeration must also exclude a
    /// hexproof opponent (same branch as typed-player protection).
    #[test]
    fn find_legal_targets_typed_opponent_excludes_hexproof_player() {
        use crate::types::ability::{ControllerRef, StaticDefinition, TypedFilter};
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Hexproof Player Grantor".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&grantor).unwrap().static_definitions =
            vec![
                StaticDefinition::new(StaticMode::Hexproof).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            ]
            .into();
        crate::game::layers::flush_layers(&mut state);

        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Target Opponent Spell".to_string(),
            Zone::Battlefield,
        );
        let filter =
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent));
        let targets = find_legal_targets(&state, &filter, PlayerId(0), source);
        assert!(
            !targets.contains(&TargetRef::Player(PlayerId(1))),
            "hexproof opponent must be excluded from typed Opponent targets, got {targets:?}"
        );
        assert!(
            targets.is_empty(),
            "no other opponent exists: expected empty, got {targets:?}"
        );
    }

    /// CR 702.18a: Player shroud blocks targeting by **every** player, including
    /// the shrouded player's own spells — stricter than hexproof.
    #[test]
    fn find_legal_targets_excludes_player_shroud_from_all_sources() {
        use crate::types::ability::{ControllerRef, StaticDefinition, TypedFilter};
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "You Have Shroud Source".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&grantor).unwrap().static_definitions =
            vec![
                StaticDefinition::new(StaticMode::Shroud).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            ]
            .into();
        crate::game::layers::flush_layers(&mut state);

        let opponent_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Bolt".to_string(),
            Zone::Battlefield,
        );
        let own_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Own Targeting Spell".to_string(),
            Zone::Battlefield,
        );

        let opponent_targets =
            find_legal_targets(&state, &TargetFilter::Any, PlayerId(1), opponent_source);
        assert!(
            !opponent_targets.contains(&TargetRef::Player(PlayerId(0))),
            "opponent must not target a shrouded player, got {opponent_targets:?}"
        );

        let own_targets = find_legal_targets(&state, &TargetFilter::Any, PlayerId(0), own_source);
        assert!(
            !own_targets.contains(&TargetRef::Player(PlayerId(0))),
            "player shroud also blocks the player's own targeting, got {own_targets:?}"
        );
    }

    /// CR 702.16b + CR 702.16j: A player with protection from everything
    /// cannot be a legal target of any spell or ability from any source.
    /// `find_legal_targets` must exclude that player from the "any target"
    /// scan.
    #[test]
    fn find_legal_targets_excludes_player_protection_from_everything() {
        use crate::types::ability::{ContinuousModification, Duration};
        use crate::types::keywords::Keyword;

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source Spell".to_string(),
            Zone::Battlefield,
        );
        // Protect PlayerId(1) via a transient continuous effect.
        state.add_transient_continuous_effect(
            source,
            PlayerId(1),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(1) },
            vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Protection(ProtectionTarget::Everything),
            }],
            None,
        );

        // "any target" should list PlayerId(0) (unprotected) but not PlayerId(1).
        let targets = find_legal_targets(&state, &TargetFilter::Any, PlayerId(0), source);
        assert!(
            targets.contains(&TargetRef::Player(PlayerId(0))),
            "PlayerId(0) should be a legal target, got {:?}",
            targets
        );
        assert!(
            !targets.contains(&TargetRef::Player(PlayerId(1))),
            "PlayerId(1) has protection from everything — must NOT be targetable, got {:?}",
            targets
        );
    }

    /// CR 702.16b + CR 702.16j: "target opponent" (Typed filter with no
    /// type_filters and ControllerRef::Opponent) must also exclude a protected
    /// opponent — verifies the typed-player-target branch was updated.
    #[test]
    fn find_legal_targets_typed_opponent_excludes_protected_player() {
        use crate::types::ability::{ContinuousModification, ControllerRef, Duration, TypedFilter};
        use crate::types::keywords::Keyword;

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source Spell".to_string(),
            Zone::Battlefield,
        );
        state.add_transient_continuous_effect(
            source,
            PlayerId(1),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(1) },
            vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Protection(ProtectionTarget::Everything),
            }],
            None,
        );

        let filter =
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent));
        let targets = find_legal_targets(&state, &filter, PlayerId(0), source);
        assert!(
            !targets.contains(&TargetRef::Player(PlayerId(1))),
            "protected opponent must not be a legal target, got {:?}",
            targets
        );
    }

    /// CR 102.3 + CR 115.9c: In team multiplayer, "target opponent" excludes
    /// teammates and includes opposing-team players.
    #[test]
    fn find_legal_targets_typed_opponent_excludes_two_headed_giant_teammate() {
        use crate::types::ability::{ControllerRef, TypedFilter};
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source Spell".to_string(),
            Zone::Battlefield,
        );
        let filter =
            TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent));

        let targets = find_legal_targets(&state, &filter, PlayerId(0), source);
        assert!(
            !targets.contains(&TargetRef::Player(PlayerId(1))),
            "teammate must not be a legal target opponent, got {:?}",
            targets
        );
        assert!(targets.contains(&TargetRef::Player(PlayerId(2))));
        assert!(targets.contains(&TargetRef::Player(PlayerId(3))));
    }

    /// CR 702.11c + CR 102.2 / CR 102.3: Player hexproof must not exclude a
    /// 2HG teammate source from targeting the protected player, while still
    /// blocking an opposing-team source.
    #[test]
    fn find_legal_targets_player_hexproof_allows_2hg_teammate_blocks_opposing() {
        use crate::types::ability::{ControllerRef, StaticDefinition, TypedFilter};
        use crate::types::format::FormatConfig;
        use crate::types::statics::StaticMode;

        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        // Seats: P0+P1 one team, P2+P3 the other. Hexproof on P0.
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "You Have Hexproof".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&grantor).unwrap().static_definitions =
            vec![
                StaticDefinition::new(StaticMode::Hexproof).affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            ]
            .into();
        crate::game::layers::flush_layers(&mut state);

        let teammate_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Teammate Source".to_string(),
            Zone::Battlefield,
        );
        let opposing_source = create_object(
            &mut state,
            CardId(3),
            PlayerId(2),
            "Opposing Team Source".to_string(),
            Zone::Battlefield,
        );

        let teammate_targets =
            find_legal_targets(&state, &TargetFilter::Any, PlayerId(1), teammate_source);
        assert!(
            teammate_targets.contains(&TargetRef::Player(PlayerId(0))),
            "2HG teammate must still be able to target the hexproof player, got {teammate_targets:?}"
        );

        let opposing_targets =
            find_legal_targets(&state, &TargetFilter::Any, PlayerId(2), opposing_source);
        assert!(
            !opposing_targets.contains(&TargetRef::Player(PlayerId(0))),
            "opposing-team source must not target the hexproof player, got {opposing_targets:?}"
        );
    }

    /// CR 109.5 + CR 108.4 + CR 108.4a + CR 400.3: a player-scoped query on an
    /// owner-scoped zone follows OWNERSHIP, and — the point of this test — it does so
    /// identically at both seams.
    ///
    /// Selection (`find_legal_targets`) and resolution-time re-validation
    /// (`resolved_object_ids_for_filter`, via
    /// `target_ref_matches_resolved_filter_with_context`) are separate code paths that
    /// must agree, or a target legally chosen on announcement becomes illegal on
    /// resolution and the spell fizzles. Fixing only enumeration would leave exactly
    /// that split, so both are asserted here on one state.
    ///
    /// The fixture hand-builds the divergence CR 400.3 makes reachable in principle:
    /// a card sits in its OWNER's graveyard while `controller` still names a
    /// different player, as it would if a control-change effect's reset had not
    /// run (`zones::apply_zone_exit_cleanup` resets it in production; this test
    /// constructs the divergent state directly, as defence-in-depth coverage). So
    /// `mine` (owner P0, controller P1) is in P0's graveyard and must match
    /// "creature card in YOUR graveyard"; `theirs` (owner P1, controller P0) is in
    /// P1's graveyard and must not — under controller matching the two verdicts
    /// invert exactly.
    #[test]
    fn owner_scoped_zone_query_agrees_across_selection_and_resolution() {
        let mut state = GameState::new_two_player(42);

        let mut graveyard_creature =
            |card: u64, owner: PlayerId, controller: PlayerId, name: &str| {
                let id = create_object(
                    &mut state,
                    CardId(card),
                    owner,
                    name.to_string(),
                    Zone::Graveyard,
                );
                let obj = state.objects.get_mut(&id).expect("fixture present");
                obj.card_types.core_types.push(CoreType::Creature);
                obj.controller = controller;
                id
            };
        let mine = graveyard_creature(1, PlayerId(0), PlayerId(1), "My Stolen Bear");
        let theirs = graveyard_creature(2, PlayerId(1), PlayerId(0), "Their Stolen Bear");

        // Premise: owner and controller really do diverge on both fixtures, so
        // neither verdict below can be produced by a state where they coincide.
        for (id, owner, controller) in [
            (mine, PlayerId(0), PlayerId(1)),
            (theirs, PlayerId(1), PlayerId(0)),
        ] {
            let obj = &state.objects[&id];
            assert_eq!(obj.owner, owner);
            assert_eq!(obj.controller, controller);
        }

        // "target creature card in your graveyard", as the parser represents it:
        // the player scope rides `ControllerRef::You`, and the ZONE decides that it
        // is read as ownership.
        let filter = TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .properties(vec![FilterProp::InZone {
                    zone: Zone::Graveyard,
                }]),
        );

        let source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Reanimation Spell".to_string(),
            Zone::Stack,
        );

        // Seam 1 — selection.
        let selectable = find_legal_targets(&state, &filter, PlayerId(0), source);
        assert!(
            selectable.contains(&TargetRef::Object(mine)),
            "a card YOU OWN in your graveyard must be selectable despite a stale \
             opponent controller: {selectable:?}"
        );
        assert!(
            !selectable.contains(&TargetRef::Object(theirs)),
            "a card an OPPONENT OWNS must not be selectable however it is \
             controlled: {selectable:?}"
        );

        // Seam 2 — resolution-time re-validation of an already-chosen target.
        let resolved = resolved_object_ids_for_filter(
            &state,
            &make_resolved_with_targets(vec![TargetRef::Object(mine)], source),
            &filter,
        );
        assert!(
            resolved.contains(&mine),
            "the selected owner-scoped target must survive re-validation rather than \
             fizzling: {resolved:?}"
        );

        let resolved_foreign = resolved_object_ids_for_filter(
            &state,
            &make_resolved_with_targets(vec![TargetRef::Object(theirs)], source),
            &filter,
        );
        assert!(
            !resolved_foreign.contains(&theirs),
            "re-validation must not admit an opponent-owned card that selection \
             refused: {resolved_foreign:?}"
        );
    }

    fn make_resolved_with_targets(
        targets: Vec<TargetRef>,
        source: ObjectId,
    ) -> crate::types::ability::ResolvedAbility {
        crate::types::ability::ResolvedAbility::new(
            crate::types::ability::Effect::Draw {
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            targets,
            source,
            PlayerId(0),
        )
    }

    #[test]
    fn source_owner_is_invariant_and_unknown_owner_names_no_player() {
        let mut state = GameState::new_two_player(7);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "owned source".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&source).unwrap().controller = PlayerId(0);
        let context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            state.objects.get(&source).unwrap(),
        );
        let mut ability = make_resolved_with_targets(vec![TargetRef::Player(PlayerId(0))], source);
        ability.source_incarnation = Some(state.objects[&source].incarnation);
        let assert_owner = |state: &GameState, ability: &ResolvedAbility, expected| {
            assert_eq!(
                resolve_effect_player_ref(state, ability, &TargetFilter::Owner),
                expected
            );
            assert_eq!(
                crate::game::effects::resolve_player_for_context_ref(
                    state,
                    ability,
                    &TargetFilter::Owner
                ),
                expected
            );
        };
        assert_owner(&state, &ability, Some(PlayerId(1)));
        let moved = state.objects.get_mut(&source).unwrap();
        moved.zone = Zone::Library;
        moved.incarnation += 1;
        assert_owner(&state, &ability, Some(PlayerId(1)));
        state.objects.remove(&source);
        ability.trigger_source = Some(context.clone());
        assert_owner(&state, &ability, Some(PlayerId(1)));
        ability.trigger_source = None;
        state
            .lki_by_incarnation
            .entry(source)
            .or_default()
            .insert(ability.source_incarnation.unwrap(), context.lki.clone());
        assert_owner(&state, &ability, Some(PlayerId(1)));
        state.lki_by_incarnation.remove(&source);
        state.lki_cache.insert(source, context.lki);
        assert_owner(&state, &ability, Some(PlayerId(1)));
        state.lki_cache.remove(&source);
        assert_owner(&state, &ability, None);
    }

    /// CR 608.2h + CR 113.7a: A source-controller predicate on a triggered
    /// ability reads the observed incarnation while it remains in its observed
    /// zone, then uses that incarnation's LKI rather than a same-id return.
    #[test]
    fn source_controller_trigger_context_uses_live_then_lki_provenance() {
        let mut state = GameState::new_two_player(7);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "trigger source".to_string(),
            Zone::Battlefield,
        );
        let source_context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            state.objects.get(&source).expect("test source exists"),
        );
        let mut ability = make_resolved_with_targets(vec![], source);
        ability.trigger_source = Some(source_context);

        state
            .objects
            .get_mut(&source)
            .expect("test source exists")
            .controller = PlayerId(1);
        assert_eq!(
            resolve_effect_player_ref(&state, &ability, &TargetFilter::SourceController),
            Some(PlayerId(1)),
            "the exact live incarnation observes a control change"
        );

        let returned = state.objects.get_mut(&source).expect("test source exists");
        returned.zone = Zone::Battlefield;
        returned.incarnation += 1;
        returned.controller = PlayerId(1);
        assert_eq!(
            resolve_effect_player_ref(&state, &ability, &TargetFilter::SourceController),
            Some(PlayerId(0)),
            "a same-id re-entry must use the triggering incarnation's LKI"
        );
    }

    /// CR 109.5 + CR 701.55a: A villainous-choice "you …" branch is resolved
    /// with `controller = source controller` and `scoped_player = the chooser`
    /// (an opponent). "you"/`Controller` must resolve to the controller, not to
    /// the chooser bound as `scoped_player`; "that player"/`ScopedPlayer` still
    /// resolves to the chooser. Pre-fix, `Controller` read
    /// `scoped_player.unwrap_or(controller)`, so a "you" branch acted on the
    /// opponent who made the choice.
    #[test]
    fn controller_player_ref_ignores_scoped_player() {
        let state = GameState::new_two_player(7);
        let mut ability = make_resolved_with_targets(vec![], ObjectId(1));
        // controller is PlayerId(0) (the source's controller).
        ability.scoped_player = Some(PlayerId(1)); // the opponent who chose the branch
        assert_eq!(
            resolve_effect_player_ref(&state, &ability, &TargetFilter::Controller),
            Some(PlayerId(0)),
            "\"you\" must resolve to the controller, not the chooser bound as scoped_player"
        );
        assert_eq!(
            resolve_effect_player_ref(&state, &ability, &TargetFilter::ScopedPlayer),
            Some(PlayerId(1)),
            "\"that player\" must still resolve to the scoped chooser"
        );
    }

    /// CR 201.5a + CR 400.7: the untargeted-pool reader names the stamped granter
    /// incarnation, nothing once it left, and the source when unstamped.
    #[test]
    fn granting_object_pool_reads_the_stamped_incarnation() {
        let mut state = GameState::new_two_player(42);
        let mk = |state: &mut GameState, n: u64, name: &str| {
            create_object(
                state,
                CardId(n),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            )
        };
        let host = mk(&mut state, 1, "Host");
        let granter = mk(&mut state, 2, "Granter");
        let mut ability = make_resolved_with_targets(vec![], host);
        let pool = |state: &GameState, ability: &crate::types::ability::ResolvedAbility| {
            resolved_object_ids_for_filter(
                state,
                ability,
                &TargetFilter::GrantingObject { bound: None },
            )
        };
        assert_eq!(pool(&state, &ability), vec![host]);
        ability.context.granting_object = Some(
            crate::types::identifiers::ObjectIncarnationRef::from_object(&state.objects[&granter]),
        );
        assert_eq!(pool(&state, &ability), vec![granter]);
        crate::game::zones::move_to_zone(&mut state, granter, Zone::Exile, &mut Vec::new());
        crate::game::zones::move_to_zone(&mut state, granter, Zone::Battlefield, &mut Vec::new());
        assert!(pool(&state, &ability).is_empty());
    }

    /// CR 608.2c + 603.10a: Tier 1 — `SelfRef` with empty `ability.targets`
    /// resolves to the source object (the parser's `~` anaphor).
    #[test]
    fn resolved_targets_self_ref_with_empty_targets_returns_source() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let ability = make_resolved_with_targets(vec![], source);
        let result = resolved_targets(&ability, &TargetFilter::SelfRef, &state);
        assert_eq!(
            result,
            vec![TargetRef::Object(source)],
            "SelfRef + empty targets should resolve to source object"
        );
    }

    /// CR 506.2: Tier 2 — event-context filters like `DefendingPlayer` resolve
    /// from game state (here, `state.combat.attackers`) without consuming
    /// `ability.targets`. Verifies the helper routes through the event-context
    /// tier when it applies and returns its target.
    #[test]
    fn resolved_targets_event_context_resolves_from_combat_state() {
        use crate::game::combat::{AttackTarget, AttackerInfo};
        let (mut state, _c0, c1) = setup_with_creatures();
        // Mark c1 as attacking player 0 so DefendingPlayer resolves to player 0.
        let combat = state.combat.get_or_insert_with(Default::default);
        combat.attackers.push(AttackerInfo::new(
            c1,
            AttackTarget::Player(PlayerId(0)),
            PlayerId(0),
        ));
        let ability = make_resolved_with_targets(vec![], c1);
        let result = resolved_targets(
            &ability,
            &TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
            &state,
        );
        assert_eq!(
            result,
            vec![TargetRef::Player(PlayerId(0))],
            "DefendingPlayer should resolve to the attacked player"
        );
    }

    /// CR 506.2 + CR 608.2c: event-context filters must not consume propagated
    /// chosen targets that belong to a different effect in the same ability.
    #[test]
    fn resolved_targets_event_context_ignores_non_matching_chosen_targets() {
        use crate::game::combat::{AttackTarget, AttackerInfo};
        let (mut state, chosen_target, attacker) = setup_with_creatures();
        let combat = state.combat.get_or_insert_with(Default::default);
        combat.attackers.push(AttackerInfo::new(
            attacker,
            AttackTarget::Player(PlayerId(0)),
            PlayerId(0),
        ));

        let ability = make_resolved_with_targets(vec![TargetRef::Object(chosen_target)], attacker);
        let result = resolved_targets(
            &ability,
            &TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
            &state,
        );

        assert_eq!(
            result,
            vec![TargetRef::Player(PlayerId(0))],
            "DefendingPlayer must resolve from combat context, not the propagated chosen target"
        );
    }

    /// Issue #4268 + CR 508.5: An Equipment/Aura attack trigger ("Whenever
    /// equipped creature attacks, ... tap up to one target creature defending
    /// player controls" — Greatsword of Tyr) has the EQUIPMENT as its ability
    /// source. The equipped creature, not the Equipment, is the attacker in
    /// `state.combat.attackers`, so keying `DefendingPlayer` resolution on the
    /// source id alone finds no attacker and matches no object. Target-legality
    /// (`matches_target_filter` → `filter_inner_for_object`) must fall back to
    /// the attacker carried by `current_trigger_event` (CR 508.5a: the defending
    /// player is determined for that attacking creature), so the defending
    /// player's creature satisfies the `DefendingPlayer`-controlled filter while
    /// the attacking player's own creature does not.
    #[test]
    fn defending_player_filter_resolves_from_attacker_when_source_is_equipment() {
        use crate::game::combat::{AttackTarget, AttackerInfo};
        use crate::game::filter::{matches_target_filter, FilterContext};
        use crate::types::ability::{ControllerRef, TypedFilter};

        // c0 = P0's creature (the defending player's creature); `attacker` = P1's
        // equipped creature.
        let (mut state, c0, attacker) = setup_with_creatures();

        // P1 controls a separate Equipment object — the ability source. It is
        // NOT an attacker and never appears in `combat.attackers`.
        let equipment = create_object(
            &mut state,
            CardId(99),
            PlayerId(1),
            "Greatsword of Tyr".to_string(),
            Zone::Battlefield,
        );

        // The equipped creature attacks P0.
        let combat = state.combat.get_or_insert_with(Default::default);
        combat.attackers.push(AttackerInfo::new(
            attacker,
            AttackTarget::Player(PlayerId(0)),
            PlayerId(0),
        ));

        // The attack trigger fired for the single equipped attacker.
        state.current_trigger_event = Some(crate::types::events::GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker],
            defending_player: PlayerId(0),
            attacks: vec![(attacker, AttackTarget::Player(PlayerId(0)))],
            declaration_records: Vec::new(),
        });

        let filter = TargetFilter::Typed(TypedFilter::creature().controller(
            ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            },
        ));
        // Filter is evaluated with the Equipment as source — NOT the attacker.
        let ctx = FilterContext::from_source(&state, equipment);

        assert!(
            matches_target_filter(&state, c0, &filter, &ctx),
            "the defending player's creature must be a legal target even though the \
             ability source (the Equipment) is not itself the attacker"
        );
        assert!(
            !matches_target_filter(&state, attacker, &filter, &ctx),
            "the attacking player's own creature is not controlled by the defending \
             player and must not match"
        );
    }

    /// CR 608.2c (issue #323): `SelfRef` always resolves to the source object,
    /// even when `ability.targets` is non-empty. The chained "Exile ~"
    /// sub-ability of cards like Treasured Find / Arc Blade gets its
    /// `targets` populated by the chain target-propagation in
    /// `effects::mod.rs::resolve_chain` (it copies the parent's targets when
    /// the sub's targets are empty). Without the SelfRef short-circuit, the
    /// sub-ability would target the parent's chosen object instead of the
    /// source, exiling the wrong thing.
    #[test]
    fn resolved_targets_self_ref_overrides_propagated_parent_targets() {
        let (mut state, c0, c1) = setup_with_creatures();
        // Source = c0; ability.targets = [c1] (simulating the parent's chosen
        // bounce target propagated into the sub-ability via the chain
        // target-propagation in effects::mod.rs).
        let ability = make_resolved_with_targets(vec![TargetRef::Object(c1)], c0);
        let result = resolved_targets(&ability, &TargetFilter::SelfRef, &state);
        assert_eq!(
            result,
            vec![TargetRef::Object(c0)],
            "SelfRef must always resolve to source, not the propagated parent target"
        );
        // Suppress unused-variable warning when setup_with_creatures changes.
        let _ = &mut state;
    }

    /// CR 508.1 + CR 603.2c: the SET-valued extractor is a pure widening of the
    /// singleton.
    ///
    /// The singleton deliberately collapses a MULTI-attacker `AttackersDeclared`
    /// to `None` — there is no single "the" attacker — and every one of its
    /// callers depends on that. But an aggregate reduced over that `None` sees an
    /// EMPTY set, i.e. 0, on every multi-attacker board. `extract_sources_from_event`
    /// returns the whole batch instead, and delegates every other event arm back
    /// to the singleton so the two cannot drift.
    #[test]
    fn set_extractor_widens_the_multi_attacker_batch_that_the_singleton_drops() {
        use crate::types::events::GameEvent;

        let a = ObjectId(11);
        let b = ObjectId(12);
        let batch = GameEvent::AttackersDeclared {
            attacker_ids: vec![a, b],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        };

        assert_eq!(
            extract_source_from_event(&batch),
            None,
            "the singleton must STILL collapse a 2-attacker batch to None — this \
             is the behavior its existing callers rely on, and it is untouched"
        );
        assert_eq!(
            extract_sources_from_event(&batch),
            vec![a, b],
            "the set extractor must return EVERY attacker"
        );

        // Pure widening: a 1-attacker batch agrees with the singleton, and a
        // non-batch event is lifted to a 1-vec rather than losing its subject.
        let solo = GameEvent::AttackersDeclared {
            attacker_ids: vec![a],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        };
        assert_eq!(extract_source_from_event(&solo), Some(a));
        assert_eq!(extract_sources_from_event(&solo), vec![a]);

        assert_eq!(
            extract_sources_from_event(&GameEvent::PermanentUntapped { object_id: b }),
            vec![b],
            "a singleton-subject event must be lifted, not dropped"
        );
    }

    /// CR 509.1g + CR 608.2c: for "When this creature blocks a creature,
    /// destroy that creature", `ParentTarget` resolves to the blocked attacker
    /// carried by the split `BlockersDeclared` trigger event.
    #[test]
    fn resolved_targets_parent_target_for_block_event_returns_blocked_attacker() {
        let (mut state, blocker, attacker) = setup_with_creatures();
        state.current_trigger_event = Some(crate::types::events::GameEvent::BlockersDeclared {
            assignments: vec![(blocker, attacker)],
            blocker_incarnations: Vec::new(),
        });
        let ability = make_resolved_with_targets(vec![], blocker);

        let result = resolved_targets(&ability, &TargetFilter::ParentTarget, &state);

        assert_eq!(result, vec![TargetRef::Object(attacker)]);
    }

    // Real cards: no printed card exhibits this shape (All oracle_text for 'whenever
    // ...(blocks|becomes blocked)..., ...(that creature's|its) (controller|owner)' (34 hits): all
    // name the event referent, none an announced target that can be unavailable while resolving).
    // Shape: Player references to the parent target, its controller or its owner under a
    // blockers-declared event resolve to no player when the announcement is unavailable, while the
    // ability's controller and the triggering source's controller still resolve. Nearest printed
    // card: Swords to Plowshares ("Exile target creature. Its controller gains life equal to its
    // power."); Assembled Alphas ("Whenever this creature blocks or becomes blocked by a creature,
    // this creature deals 3 damage to that creature and 3 damage to that creature's controller.")
    // -- Swords to Plowshares names an announced target's controller (single target, fizzles
    // whole); Assembled Alphas names the block-event creature's controller (the fallback case).
    #[test]
    fn unavailable_parent_player_does_not_fall_back_to_the_firing_event() {
        let (mut state, source, host) = setup_with_creatures();
        state.current_trigger_event = Some(GameEvent::BlockersDeclared {
            assignments: vec![(source, host)],
            blocker_incarnations: Vec::new(),
        });
        let mut untap_state = state.clone();
        untap_state.current_trigger_event = Some(GameEvent::PermanentUntapped { object_id: host });
        let mut ability = make_resolved_with_targets(vec![], source);
        let resolve = |state: &GameState,
                       ability: &crate::types::ability::ResolvedAbility,
                       filter: &TargetFilter| {
            (
                resolve_effect_player_ref(state, ability, filter),
                crate::game::effects::resolve_player_for_context_ref(state, ability, filter),
            )
        };
        let host_controller = state.objects[&host].controller;
        assert_eq!(
            resolve(&state, &ability, &TargetFilter::ParentTarget),
            (Some(host_controller), Some(host_controller))
        );
        // The block event's controller/owner projections name its source (the blocker).
        for (filter, player) in [
            (
                TargetFilter::ParentTargetController,
                state.objects[&source].controller,
            ),
            (
                TargetFilter::ParentTargetOwner,
                state.objects[&source].owner,
            ),
        ] {
            assert_eq!(
                resolve(&state, &ability, &filter),
                (Some(player), Some(player)),
                "unguarded event fallback: {filter:?}"
            );
        }
        for origin in [
            TargetReadOrigin::OwnAnnouncement,
            TargetReadOrigin::ParentAnnouncement,
        ] {
            ability.parent_target_missing_reason =
                Some(ParentTargetMissingReason::IllegalAnnouncement { origin });
            for filter in [
                TargetFilter::ParentTarget,
                TargetFilter::ParentTargetController,
                TargetFilter::ParentTargetOwner,
            ] {
                assert_eq!(
                    resolve(&state, &ability, &filter),
                    (None, None),
                    "unavailable player reference: {origin:?}, {filter:?}"
                );
                assert!(
                    resolved_targets(&ability, &filter, &state).is_empty(),
                    "shared target resolution cannot refill an unavailable projection"
                );
            }
            assert_eq!(
                resolve(&untap_state, &ability, &TargetFilter::Controller),
                (Some(ability.controller), Some(ability.controller)),
                "ordinary controller is independent of the missing announcement"
            );
            assert_eq!(
                resolve(
                    &untap_state,
                    &ability,
                    &TargetFilter::TriggeringSourceController,
                ),
                (Some(host_controller), Some(host_controller)),
                "a genuine event reference retains its own authority"
            );
        }
    }

    /// CR 509.3d + CR 608.2k: the disambiguated per-blocker event carries both
    /// ids explicitly. The trigger source is the attacker, so `ParentTarget`
    /// ("the other creature") resolves to the blocker, and the
    /// `TriggeringSource`-routed reference (`extract_source_from_event`) also
    /// resolves to the single carried blocker. These two arms are the runtime
    /// fix for Quagmire Lamprey / Venom.
    #[test]
    fn filtered_blocker_event_resolves_parent_target_and_source_to_blocker() {
        let (mut state, attacker, blocker) = setup_with_creatures();
        let event = crate::types::events::GameEvent::AttackerBecameBlockedByFilteredBlocker {
            attacker,
            blocker,
        };
        state.current_trigger_event = Some(event.clone());
        // The trigger's own source is the attacker; "the other creature"
        // (ParentTarget) must resolve to the blocker.
        let ability = make_resolved_with_targets(vec![], attacker);
        assert_eq!(
            resolved_targets(&ability, &TargetFilter::ParentTarget, &state),
            vec![TargetRef::Object(blocker)],
            "ParentTarget on a filtered-blocker event resolves to the blocker, not the host"
        );
        // TriggeringSource-routed "that creature"/"it" also resolves to the
        // single carried blocker (preserves the pre-existing Acolyte path).
        assert_eq!(extract_source_from_event(&event), Some(blocker));
    }

    /// CR 702.184a: "that creature" on a Stationed trigger is the creature that
    /// stationed the Spacecraft, not the Spacecraft itself (Monoist Gravliner).
    #[test]
    fn resolved_targets_parent_target_for_stationed_event_returns_stationing_creature() {
        let (mut state, spacecraft, creature) = {
            let mut state = GameState::new_two_player(7);
            let spacecraft = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Test Spacecraft".to_string(),
                Zone::Battlefield,
            );
            let creature = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Stationer".to_string(),
                Zone::Battlefield,
            );
            (state, spacecraft, creature)
        };
        state.current_trigger_event = Some(crate::types::events::GameEvent::Stationed {
            spacecraft_id: spacecraft,
            creature_id: creature,
            counters_added: 1,
        });
        let ability = make_resolved_with_targets(vec![], spacecraft);

        let result = resolved_targets(&ability, &TargetFilter::ParentTarget, &state);

        assert_eq!(result, vec![TargetRef::Object(creature)]);
    }

    /// CR 603.2 + CR 608.2c: "that Hero" on a zone-change ETB trigger is the
    /// entering object (Captain America, Team Leader — issue #4564).
    #[test]
    fn resolved_targets_parent_target_for_zone_changed_event_returns_trigger_source() {
        let (mut state, trigger_source, entering) = {
            let mut state = GameState::new_two_player(7);
            let trigger_source = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Captain America, Team Leader".to_string(),
                Zone::Battlefield,
            );
            let entering = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Other Hero".to_string(),
                Zone::Battlefield,
            );
            (state, trigger_source, entering)
        };
        state.current_trigger_event = Some(crate::types::events::GameEvent::ZoneChanged {
            object_id: entering,
            from: Some(crate::types::zones::Zone::Hand),
            to: crate::types::zones::Zone::Battlefield,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                entering,
                Some(crate::types::zones::Zone::Hand),
                crate::types::zones::Zone::Battlefield,
            )),
        });
        let ability = make_resolved_with_targets(vec![], trigger_source);

        let result = resolved_targets(&ability, &TargetFilter::ParentTarget, &state);

        assert_eq!(
            result,
            vec![TargetRef::Object(entering)],
            "ParentTarget on a zone-change trigger must bind to the entering object"
        );
    }

    /// CR 603.2c + CR 608.2c: batched attack triggers pump every attacker that
    /// satisfied the subject ("those creatures get +4/+4").
    #[test]
    fn resolved_targets_parent_target_for_attack_event_returns_all_attackers() {
        let (mut state, _, _) = setup_with_creatures();
        let a1 = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Attacker 1".to_string(),
            Zone::Battlefield,
        );
        let a2 = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Attacker 2".to_string(),
            Zone::Battlefield,
        );
        state.current_trigger_event = Some(crate::types::events::GameEvent::AttackersDeclared {
            attacker_ids: vec![a1, a2],
            defending_player: PlayerId(1),
            attacks: vec![
                (a1, crate::game::combat::AttackTarget::Player(PlayerId(1))),
                (a2, crate::game::combat::AttackTarget::Player(PlayerId(1))),
            ],
            declaration_records: Vec::new(),
        });
        let ability = make_resolved_with_targets(vec![], a1);

        let result = resolved_targets(&ability, &TargetFilter::ParentTarget, &state);

        assert_eq!(result, vec![TargetRef::Object(a1), TargetRef::Object(a2)]);
    }

    /// CR 601.2c (issue #2351): player-chosen stack targets must not be replaced
    /// by the ETB trigger's ZoneChanged source when resolving StackSpell.
    #[test]
    fn resolved_targets_stack_spell_prefers_chosen_target_over_etb_event() {
        let mut state = GameState::new_two_player(42);
        let aven = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Aven Interrupter".to_string(),
            Zone::Battlefield,
        );
        let bolt = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Lightning Bolt".to_string(),
            Zone::Stack,
        );
        state.current_trigger_event = Some(crate::types::events::GameEvent::ZoneChanged {
            object_id: aven,
            from: Some(Zone::Stack),
            to: Zone::Battlefield,
            record: Box::new(crate::types::game_state::ZoneChangeRecord::test_minimal(
                aven,
                Some(Zone::Stack),
                Zone::Battlefield,
            )),
        });
        let ability = make_resolved_with_targets(vec![TargetRef::Object(bolt)], aven);
        let result = resolved_targets(&ability, &TargetFilter::StackSpell, &state);
        assert_eq!(
            result,
            vec![TargetRef::Object(bolt)],
            "chosen stack spell must win over the ETB ZoneChanged source"
        );
    }

    /// CR 601.2c: Tier 3 — when neither self-ref nor event-context applies,
    /// fall through to the ability's pre-selected targets.
    #[test]
    fn resolved_targets_falls_back_to_ability_targets() {
        let (state, _c0, c1) = setup_with_creatures();
        // Use `Any` filter (not self-ref-eligible) and supply a chosen target.
        let ability = make_resolved_with_targets(vec![TargetRef::Object(c1)], c1);
        let result = resolved_targets(&ability, &TargetFilter::Any, &state);
        assert_eq!(
            result,
            vec![TargetRef::Object(c1)],
            "Should fall through to ability.targets when no other tier applies"
        );
    }

    /// CR 608.2c: ParentTargetSlot indexes the targets announced for the whole
    /// resolving ability, not only the nearest chained TargetOnly node.
    #[test]
    fn resolved_targets_parent_target_slot_uses_resolving_stack_entry_root_chain() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(99);
        let first = TargetRef::Object(ObjectId(1));
        let second = TargetRef::Object(ObjectId(2));
        let body = ResolvedAbility::new(
            crate::types::ability::Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::ParentTargetSlot { index: 1 },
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
            vec![second.clone()],
            source,
            PlayerId(0),
        );
        let root = ResolvedAbility::new(
            crate::types::ability::Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            vec![first.clone()],
            source,
            PlayerId(0),
        )
        .sub_ability(ResolvedAbility::new(
            crate::types::ability::Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            vec![second.clone()],
            source,
            PlayerId(0),
        ));
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(500),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(root),
            },
        });

        let result = resolved_targets(&body, &TargetFilter::ParentTargetSlot { index: 1 }, &state);

        assert_eq!(result, vec![first, second]);
        assert_eq!(
            resolved_object_ids_for_filter(
                &state,
                &body,
                &TargetFilter::ParentTargetSlot { index: 0 },
            ),
            vec![ObjectId(1)],
        );
        assert_eq!(
            resolved_object_ids_for_filter(
                &state,
                &body,
                &TargetFilter::ParentTargetSlot { index: 1 },
            ),
            vec![ObjectId(2)],
        );
    }

    /// CR 608.2b: a declared slot the resolution carrier recorded as an
    /// illegal target yields no referent, and the later slot keeps its number.
    /// A stack entry carrying the same stamp (a copy cloned from a stamped
    /// carrier, CR 707.10) has checked nothing yet, so its slots stay live.
    #[test]
    fn live_parent_slot_drops_a_slot_the_carrier_recorded_as_illegal() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(99);
        let first = TargetRef::Object(ObjectId(1));
        let second = TargetRef::Object(ObjectId(2));
        let target_only = |target: TargetRef| {
            ResolvedAbility::new(
                crate::types::ability::Effect::TargetOnly {
                    target: TargetFilter::Any,
                },
                vec![target],
                source,
                PlayerId(0),
            )
        };
        let mut root = target_only(first.clone()).sub_ability(target_only(second.clone()));
        root.illegal_target_slots = vec![0];
        let body = target_only(second.clone());
        let entry = StackEntry {
            id: ObjectId(500),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(root),
            },
        };

        state.resolving_stack_entry = Some(entry.clone());
        assert_eq!(
            resolve_parent_slot_from_root(&state, &body, 0),
            Some(first.clone()),
            "reach guard: the declared slot 0 still names the first target"
        );
        assert_eq!(
            resolve_live_parent_slot_from_root(&state, &body, 0),
            None,
            "an illegal slot must not name its target"
        );
        assert_eq!(
            resolve_live_parent_slot_from_root(&state, &body, 1),
            Some(second),
            "dropping slot 0 must not renumber slot 1"
        );

        state.resolving_stack_entry = None;
        state.stack.push_back(entry);
        assert_eq!(
            resolve_live_parent_slot_from_root(&state, &body, 0),
            Some(first),
            "a stamp on a non-resolving stack entry is not a legality check"
        );
    }

    /// CR 700.2c + CR 608.2c: while a chosen mode resolves, a slot index counts
    /// from that mode's root; the legality stamp keeps whole-chain numbering.
    #[test]
    fn parent_slots_count_from_the_resolving_mode() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(99);
        let creature = TargetRef::Object(ObjectId(1));
        let player = TargetRef::Player(PlayerId(1));
        let target_only = |target: TargetRef, ordinal: Option<usize>| {
            let mut node = ResolvedAbility::new(
                crate::types::ability::Effect::TargetOnly {
                    target: TargetFilter::Any,
                },
                vec![target],
                source,
                PlayerId(0),
            );
            node.modal_instruction_ordinal = ordinal;
            node
        };
        let root = target_only(creature.clone(), Some(0))
            .sub_ability(target_only(player.clone(), Some(1)));
        let body = target_only(player.clone(), None);
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(500),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(root),
            },
        });

        assert_eq!(
            resolve_parent_slot_from_root(&state, &body, 0),
            Some(creature.clone()),
            "no mode resolving: slots count from the chain root"
        );

        state.resolving_modal_instruction = Some(1);
        assert_eq!(
            resolve_parent_slot_from_root(&state, &body, 0),
            Some(player.clone())
        );
        assert_eq!(
            resolved_targets(&body, &TargetFilter::ParentTargetSlot { index: 0 }, &state),
            vec![player.clone()]
        );

        let set_illegal = |state: &mut GameState, slots: Vec<usize>| {
            state
                .resolving_stack_entry
                .as_mut()
                .and_then(StackEntry::ability_mut)
                .unwrap()
                .illegal_target_slots = slots;
        };
        set_illegal(&mut state, vec![0]);
        assert_eq!(
            resolve_live_parent_slot_from_root(&state, &body, 0),
            Some(player.clone()),
            "an illegal earlier mode's slot does not drop this mode's slot 0"
        );
        set_illegal(&mut state, vec![1]);
        assert_eq!(
            resolve_live_parent_slot_from_root(&state, &body, 0),
            None,
            "whole-chain slot 1 is this mode's slot 0"
        );

        let entry = state.resolving_stack_entry.take().unwrap();
        state.stack.push_back(entry);
        assert_eq!(
            resolve_parent_slot_from_root(&state, &body, 0),
            Some(creature),
            "a leftover ordinal does not renumber a chain that is not resolving"
        );
    }

    /// CR 608.2b: an earlier mode's else-branch targets are numbered after the
    /// resolving mode's in the stamp, so they do not shift its slots.
    #[test]
    fn earlier_mode_else_targets_do_not_shift_the_resolving_mode_slots() {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(99);
        let creature = TargetRef::Object(ObjectId(1));
        let other = TargetRef::Object(ObjectId(3));
        let player = TargetRef::Player(PlayerId(1));
        let target_only = |target: TargetRef, ordinal: Option<usize>| {
            let mut node = ResolvedAbility::new(
                crate::types::ability::Effect::TargetOnly {
                    target: TargetFilter::Any,
                },
                vec![target],
                source,
                PlayerId(0),
            );
            node.modal_instruction_ordinal = ordinal;
            node
        };
        // Stamp numbering: [creature, player, other].
        let root = target_only(creature, Some(0))
            .else_ability(target_only(other, None))
            .sub_ability(target_only(player.clone(), Some(1)));
        let body = target_only(player.clone(), None);
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(500),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(root),
            },
        });
        state.resolving_modal_instruction = Some(1);
        assert_eq!(
            resolve_parent_slot_from_root(&state, &body, 0),
            Some(player.clone()),
            "reach guard: this mode's declared slot 0 is the player"
        );

        let set_illegal = |state: &mut GameState, slots: Vec<usize>| {
            state
                .resolving_stack_entry
                .as_mut()
                .and_then(StackEntry::ability_mut)
                .unwrap()
                .illegal_target_slots = slots;
        };
        set_illegal(&mut state, vec![2]);
        assert_eq!(
            resolve_live_parent_slot_from_root(&state, &body, 0),
            Some(player),
            "an illegal else-branch target does not drop this mode's slot 0"
        );
        set_illegal(&mut state, vec![1]);
        assert_eq!(
            resolve_live_parent_slot_from_root(&state, &body, 0),
            None,
            "whole-chain slot 1 is this mode's slot 0"
        );
    }

    /// CR 706.2: a die roll's result is the amount `EventContextAmount`
    /// resolves "where X is the result" against.
    #[test]
    fn extract_amount_from_die_rolled_returns_result() {
        let event = crate::types::events::GameEvent::DieRolled {
            player_id: PlayerId(0),
            sides: 8,
            result: Some(7),
            pre_entry_source: None,
        };
        assert_eq!(extract_amount_from_event(&event), Some(7));
    }

    /// CR 901.9d / CR 706.7: the symbolic planar die has no numeric result, so a
    /// `DieRolled { result: None }` yields no amount — numeric-result effects
    /// (e.g. "where X is the result") ignore the planar die.
    #[test]
    fn extract_amount_from_resultless_die_rolled_returns_none() {
        let event = crate::types::events::GameEvent::DieRolled {
            player_id: PlayerId(0),
            sides: 6,
            result: None,
            pre_entry_source: None,
        };
        assert_eq!(extract_amount_from_event(&event), None);
    }

    /// CR 602.2a + CR 113.7a + CR 605.3b + CR 608.2h: the named-activation lookup
    /// answers the entry the event names (not the top, not a later same-source
    /// entry), `Departed` once it left the stack without resolving, `Gone` with no
    /// record, and `None` for an activation that used no stack or a
    /// non-activation event.
    #[test]
    fn triggering_activation_answers_the_named_entry_departed_gone_or_none() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::game_state::{StackEntry, StackEntryKind};
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(10);
        let activated = |id| StackEntry {
            id: ObjectId(id),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    source,
                    PlayerId(0),
                )),
            },
        };
        state.stack.push_back(activated(100));
        state.stack.push_back(activated(102));
        let activation = |stack_entry| GameEvent::AbilityActivated {
            player_id: PlayerId(0),
            source_id: source,
            kind: crate::types::events::ActivatedAbilityKind::Normal,
            departed_source_lki: None,
            trigger_state: crate::types::events::ActivationTriggerState::Pending,
            stack_entry,
            activation_cost: crate::types::events::BoundActivationCost::Unknown,
            loyalty_counters_removed: None,
        };

        state.current_trigger_event = Some(activation(Some(ObjectId(100))));
        assert!(
            matches!(
                triggering_activation(&state),
                Some(TriggeringActivation::OnStack(entry)) if entry.id == ObjectId(100)
            ),
            "the named entry, not the top or a later same-source entry"
        );

        state
            .departed_activated_abilities
            .insert(ObjectId(103), activated(103));
        state.current_trigger_event = Some(activation(Some(ObjectId(103))));
        assert!(
            matches!(
                triggering_activation(&state),
                Some(TriggeringActivation::Departed(entry)) if entry.id == ObjectId(103)
            ),
            "a countered activation is still that ability (CR 113.7a + 608.2h), never the live same-source entries 100 or 102"
        );

        state.current_trigger_event = Some(activation(Some(ObjectId(104))));
        assert!(
            matches!(
                triggering_activation(&state),
                Some(TriggeringActivation::Gone)
            ),
            "an entry with neither a live entry nor a record is gone"
        );

        state.current_trigger_event = Some(activation(None));
        assert!(
            triggering_activation(&state).is_none(),
            "an activation that used no stack (a mana ability) names no entry"
        );

        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: ObjectId(100),
            card_id: CardId(1),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });
        assert!(
            triggering_activation(&state).is_none(),
            "a spell-cast event is not an activation"
        );
    }

    /// CR 608.2h + CR 707.10: the named-observed-entry lookup answers the entry
    /// the event names (not the top, not a later same-source entry), `Departed`
    /// once it left the stack without resolving, `Gone` with no record, and
    /// `None` for an occurrence removed during placement or a non-observer
    /// event.
    #[test]
    fn triggering_observed_ability_answers_the_named_entry_departed_gone_or_none() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::game_state::{StackEntry, StackEntryKind};
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(10);
        let observed = |id| StackEntry {
            id: ObjectId(id),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    vec![],
                    source,
                    PlayerId(0),
                )),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        };
        state.stack.push_back(observed(100));
        state.stack.push_back(observed(102));
        let trigger = |stack_entry| GameEvent::AbilityTriggered {
            stack_entry,
            source_id: source,
            controller: PlayerId(0),
            origin: crate::types::events::TriggeredAbilityOrigin::SourceAbility,
            causes: vec![],
        };

        state.current_trigger_event = Some(trigger(Some(ObjectId(100))));
        assert!(
            matches!(
                triggering_observed_ability(&state),
                Some(TriggeringObservedAbility::OnStack(entry)) if entry.id == ObjectId(100)
            ),
            "the named entry, not the top or a later same-source entry"
        );

        state
            .departed_triggered_abilities
            .insert(ObjectId(103), observed(103));
        state.current_trigger_event = Some(trigger(Some(ObjectId(103))));
        assert!(
            matches!(
                triggering_observed_ability(&state),
                Some(TriggeringObservedAbility::Departed(entry)) if entry.id == ObjectId(103)
            ),
            "a countered observed trigger is still that ability (CR 113.1c + 608.2h), never the live same-source entries 100 or 102"
        );

        state.current_trigger_event = Some(trigger(Some(ObjectId(104))));
        assert!(
            matches!(
                triggering_observed_ability(&state),
                Some(TriggeringObservedAbility::Gone)
            ),
            "an entry with neither a live entry nor a record is gone"
        );

        state.current_trigger_event = Some(trigger(None));
        assert!(
            triggering_observed_ability(&state).is_none(),
            "an occurrence removed during placement (CR 603.3d) names no entry"
        );

        state.current_trigger_event = Some(GameEvent::SpellCast {
            controller: PlayerId(0),
            object_id: ObjectId(100),
            card_id: CardId(1),
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });
        assert!(
            triggering_observed_ability(&state).is_none(),
            "a spell-cast event is not an observer event"
        );
    }

    /// CR 602.2a: For Burning-Tree Shaman / Flamescroll Celebrant's "deals 1
    /// damage to that player" effect, `TriggeringPlayer` must resolve to the
    /// player who activated the ability — carried directly on the event, not
    /// inferred from the source object's controller (which would be wrong
    /// when an opponent activates a granted ability).
    #[test]
    fn extract_player_from_ability_activated_returns_activator() {
        let (state, _c0, _c1) = setup_with_creatures();
        let event = crate::types::events::GameEvent::AbilityActivated {
            player_id: PlayerId(1),
            source_id: ObjectId(99),
            kind: crate::types::events::ActivatedAbilityKind::Normal,
            departed_source_lki: None,
            trigger_state: crate::types::events::ActivationTriggerState::Pending,
            stack_entry: None,
            activation_cost: crate::types::events::BoundActivationCost::Unknown,
            loyalty_counters_removed: None,
        };
        assert_eq!(extract_player_from_event(&event, &state), Some(PlayerId(1)));
    }

    // ── StaticModePresence hexproof scan-gate tests (Verification Matrix A/B/C) ──

    /// Test A — token-storm counter guard. On a ~1000-token board with zero functioning
    /// `IgnoreHexproof` statics, a full target enumeration must run ZERO whole-battlefield
    /// static scans (the profiler-confirmed O(targets × battlefield) hang). Non-vacuous
    /// anchor: every token is still returned as a legal target.
    #[test]
    fn token_storm_target_enumeration_does_no_static_full_scans() {
        let mut state = GameState::new_two_player(42);
        const TOKENS: usize = 1000;
        let mut token_ids = Vec::with_capacity(TOKENS);
        for i in 0..TOKENS {
            let id = create_object(
                &mut state,
                CardId(1000 + i as u64),
                PlayerId(1),
                format!("Token{i}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
            token_ids.push(id);
        }
        // Full layers flush makes the presence index PRECISE (IgnoreHexproof absent => the
        // gates short-circuit before any full scan).
        crate::game::layers::evaluate_layers(&mut state);

        crate::game::perf_counters::reset();
        let targets = find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99));
        let counters = crate::game::perf_counters::snapshot();

        // (1) Counter guard — reverting the presence gate makes this non-zero.
        assert_eq!(
            counters.static_full_scans, 0,
            "token-storm target enumeration must not run any whole-battlefield static scan"
        );
        // (2) Standalone correctness anchor — every token is a legal target.
        assert_eq!(targets.len(), TOKENS, "every token must be a legal target");
        assert!(targets.contains(&TargetRef::Object(token_ids[0])));
        assert!(targets.contains(&TargetRef::Object(token_ids[TOKENS - 1])));
    }

    /// Test B — positive control (multi-authority). With BOTH a player-scoped
    /// (`affected = None`, Detection Tower) and an object-scoped (`affected = Some`,
    /// Nowhere to Run) `IgnoreHexproof` static present, a hexproof creature IS targetable.
    /// Proves the presence gate does not suppress a real grant (the index reports present,
    /// so the exact scan runs). Test C shares this fixture minus the statics as the
    /// reach-guard.
    #[test]
    fn multi_authority_ignore_hexproof_keeps_hexproof_creature_targetable() {
        use crate::types::ability::{ControllerRef, StaticDefinition};
        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Hexproof);
        // Player-scoped IgnoreHexproof (Detection Tower form), controlled by P0.
        let tower = create_object(
            &mut state,
            CardId(50),
            PlayerId(0),
            "Detection Tower".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&tower).unwrap().static_definitions =
            vec![StaticDefinition::new(StaticMode::IgnoreHexproof)].into();
        // Object-scoped IgnoreHexproof (Nowhere to Run form), controlled by P0.
        let nowhere = create_object(
            &mut state,
            CardId(51),
            PlayerId(0),
            "Nowhere to Run".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&nowhere).unwrap().static_definitions =
            vec![
                StaticDefinition::new(StaticMode::IgnoreHexproof).affected(TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::Opponent),
                )),
            ]
            .into();
        crate::game::layers::evaluate_layers(&mut state);

        assert!(
            find_legal_targets(&state, &creature_filter(), PlayerId(0), tower)
                .contains(&TargetRef::Object(c1)),
            "hexproof creature must stay targetable when IgnoreHexproof authorities are present"
        );
    }

    /// Test C — hexproof negative + controller positive (reach-guard for Test B). With NO
    /// `IgnoreHexproof` static (precise presence = false), an opponent CANNOT target a
    /// hexproof creature, but the creature's own controller CAN (CR 702.11b — hexproof only
    /// blocks opponents). The negative assertion is the revert guard for the hoisted
    /// `source_ignores_hexproof` threading.
    #[test]
    fn hexproof_blocks_opponent_but_not_controller_with_precise_presence() {
        let (mut state, _c0, c1) = setup_with_creatures();
        state
            .objects
            .get_mut(&c1)
            .unwrap()
            .keywords
            .push(Keyword::Hexproof);
        crate::game::layers::evaluate_layers(&mut state);
        // Precise presence: IgnoreHexproof absent.
        assert!(
            !crate::game::functioning_abilities::static_kind_present(
                &state,
                crate::types::statics::StaticModeKind::IgnoreHexproof
            ),
            "no IgnoreHexproof static means presence is precisely false"
        );
        // (neg) P0 (opponent of P1) cannot target P1's hexproof creature.
        assert!(
            !find_legal_targets(&state, &creature_filter(), PlayerId(0), ObjectId(99))
                .contains(&TargetRef::Object(c1)),
            "hexproof blocks the opponent"
        );
        // (pos) P1 (its own controller) CAN target it.
        assert!(
            find_legal_targets(&state, &creature_filter(), PlayerId(1), ObjectId(99))
                .contains(&TargetRef::Object(c1)),
            "hexproof does not block the controller (CR 702.11b)"
        );
    }

    /// CR 102.3 + CR 601.2c: `TargetFilter::Opponent` resolves to a deterministic
    /// opponent of the ability's controller. In a two-player game that is the one
    /// opponent.
    #[test]
    fn resolve_effect_player_ref_opponent_two_player_resolves_to_the_one_opponent() {
        use crate::types::ability::Effect;
        let state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::unimplemented("test", "test"),
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        assert_eq!(
            resolve_effect_player_ref(&state, &ability, &TargetFilter::Opponent),
            Some(PlayerId(1)),
            "two-player: the single opponent of P0 is P1"
        );
    }

    /// The fallback for an unselected 3+ player ability is deterministic; the cast
    /// pipeline prompts the controller before target selection, so normal casts do
    /// not rely on this defensive branch.
    #[test]
    fn resolve_effect_player_ref_opponent_three_player_resolves_to_first_seat_opponent() {
        use crate::types::ability::Effect;
        use crate::types::format::FormatConfig;
        let state = GameState::new(FormatConfig::standard(), 3, 42);
        let ability = ResolvedAbility::new(
            Effect::unimplemented("test", "test"),
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let first_opp = crate::game::players::opponents(&state, PlayerId(0))
            .first()
            .copied()
            .expect("P0 has opponents in a 3-player game");
        assert_eq!(
            resolve_effect_player_ref(&state, &ability, &TargetFilter::Opponent),
            Some(first_opp),
            "3-player: first APNAP/seat-order opponent is the deterministic announcer"
        );
        assert_ne!(
            first_opp,
            PlayerId(0),
            "the announcer is never the controller"
        );
    }

    /// CR 601.2c: when the resolving ability already targets an opponent, that
    /// targeted opponent is preferred over the seat-order fallback.
    #[test]
    fn resolve_effect_player_ref_opponent_prefers_targeted_opponent() {
        use crate::types::ability::Effect;
        use crate::types::format::FormatConfig;
        let state = GameState::new(FormatConfig::standard(), 3, 42);
        let opps = crate::game::players::opponents(&state, PlayerId(0));
        let targeted = *opps.last().expect("at least one opponent");
        let ability = ResolvedAbility::new(
            Effect::unimplemented("test", "test"),
            vec![TargetRef::Player(targeted)],
            ObjectId(1),
            PlayerId(0),
        );
        assert_eq!(
            resolve_effect_player_ref(&state, &ability, &TargetFilter::Opponent),
            Some(targeted),
            "an already-targeted opponent is the announcer"
        );
    }

    /// CR 400.7 + CR 608.2k: A `CostPaidObject` referent that left and returned
    /// is a NEW object at the same storage `ObjectId`. The chokepoint must not
    /// resolve to it, and must not fall through to any other battlefield
    /// permanent (an inherited live parent target or an unrelated bystander).
    ///
    /// Paired with `resolved_targets_cost_paid_object_binds_referent_that_never_departed`,
    /// which proves this fixture reaches the arm at all — a bare negative here
    /// would still pass if the arm were never entered.
    #[test]
    fn resolved_targets_cost_paid_object_rejects_new_incarnation_after_round_trip() {
        use crate::types::ability::CostPaidObjectSnapshot;

        let mut state = GameState::new_two_player(42);
        let referent = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Referent".to_string(),
            Zone::Battlefield,
        );
        let parent_target = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Inherited Parent Target".to_string(),
            Zone::Battlefield,
        );
        let bystander = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Bystander".to_string(),
            Zone::Battlefield,
        );

        let referent_obj = state.objects.get(&referent).expect("referent exists");
        // Bind the PRE-departure incarnation so the reach-guard below compares
        // against what was actually captured, not against a hardcoded 0 that
        // would only discriminate incidentally.
        let incarnation_before = referent_obj.incarnation;
        let snapshot = CostPaidObjectSnapshot::capture(
            referent_obj,
            referent_obj.snapshot_public_characteristics(),
        );
        // A live inherited parent target is present, per the regression spec.
        let mut ability =
            make_resolved_with_targets(vec![TargetRef::Object(parent_target)], referent);
        ability.set_cost_paid_object_recursive(snapshot);

        // CR 400.7: battlefield -> graveyard -> battlefield. Two real zone
        // changes, so two incarnation bumps at the same ObjectId.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, referent, Zone::Graveyard, &mut events);
        crate::game::zones::move_to_zone(&mut state, referent, Zone::Battlefield, &mut events);

        let returned = state.objects.get(&referent).expect("row survives the move");
        assert_eq!(
            returned.zone,
            Zone::Battlefield,
            "fixture reach-guard: the referent id must be back on the battlefield, \
             or this test would pass for the wrong reason (nothing there to hit)"
        );
        assert!(
            returned.incarnation > incarnation_before,
            "fixture reach-guard: the round trip must have bumped the incarnation past the captured one ({} -> {})",
            incarnation_before,
            returned.incarnation
        );

        let result = resolved_targets(&ability, &TargetFilter::CostPaidObject, &state);

        assert!(
            result.is_empty(),
            "CR 400.7: the returned permanent is a new object, so the cost-paid \
             reference must resolve to nothing and must not fall through to the \
             inherited parent target or the bystander. Got {result:?}"
        );
        assert!(
            !result.contains(&TargetRef::Object(parent_target)),
            "the inherited live parent target must never be substituted"
        );
        assert!(
            !result.contains(&TargetRef::Object(bystander)),
            "the unrelated bystander must never be substituted"
        );
    }

    /// CR 608.2k: Paired positive for
    /// `resolved_targets_cost_paid_object_rejects_new_incarnation_after_round_trip`.
    /// Same fixture shape, same live parent target and bystander, but the
    /// referent never departs — so the arm IS reached and DOES bind it. Without
    /// this, the negative above would be vacuous.
    #[test]
    fn resolved_targets_cost_paid_object_binds_referent_that_never_departed() {
        use crate::types::ability::CostPaidObjectSnapshot;

        let mut state = GameState::new_two_player(42);
        let referent = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Referent".to_string(),
            Zone::Battlefield,
        );
        let parent_target = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Inherited Parent Target".to_string(),
            Zone::Battlefield,
        );
        let _bystander = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Bystander".to_string(),
            Zone::Battlefield,
        );

        let referent_obj = state.objects.get(&referent).expect("referent exists");
        let snapshot = CostPaidObjectSnapshot::capture(
            referent_obj,
            referent_obj.snapshot_public_characteristics(),
        );
        let mut ability =
            make_resolved_with_targets(vec![TargetRef::Object(parent_target)], referent);
        ability.set_cost_paid_object_recursive(snapshot);

        let result = resolved_targets(&ability, &TargetFilter::CostPaidObject, &state);

        assert_eq!(
            result,
            vec![TargetRef::Object(referent)],
            "CR 608.2k: an undeparted cost-paid referent still binds, and the \
             inherited parent target does not displace it"
        );
    }

    /// CR 400.7: A referent that left and did NOT come back is equally stale.
    /// Distinct from the round-trip case: here nothing occupies the id on the
    /// battlefield, so this pins the "no fall-through to the untargeted pool"
    /// half of the guard.
    #[test]
    fn resolved_targets_cost_paid_object_rejects_departed_referent() {
        use crate::types::ability::CostPaidObjectSnapshot;

        let mut state = GameState::new_two_player(42);
        let referent = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Referent".to_string(),
            Zone::Battlefield,
        );
        let bystander = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bystander".to_string(),
            Zone::Battlefield,
        );

        let referent_obj = state.objects.get(&referent).expect("referent exists");
        let snapshot = CostPaidObjectSnapshot::capture(
            referent_obj,
            referent_obj.snapshot_public_characteristics(),
        );
        let mut ability = make_resolved_with_targets(vec![], referent);
        ability.set_cost_paid_object_recursive(snapshot);

        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, referent, Zone::Exile, &mut events);

        let result = resolved_targets(&ability, &TargetFilter::CostPaidObject, &state);

        assert!(
            result.is_empty(),
            "CR 400.7: an exiled referent is a new object; got {result:?}"
        );
        assert!(
            !result.contains(&TargetRef::Object(bystander)),
            "must not fall through to the untargeted battlefield pool"
        );
    }

    /// CR 400.7: A pre-migration save carries no captured incarnation. It
    /// deserializes to `LEGACY_INCARNATION`, which no live object can match, so
    /// such a record is treated as stale (fail-closed) rather than silently
    /// naming whatever object now occupies that id.
    #[test]
    fn resolved_targets_cost_paid_object_legacy_save_is_fail_closed() {
        use crate::types::ability::CostPaidObjectSnapshot;

        let mut state = GameState::new_two_player(42);
        let referent = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Referent".to_string(),
            Zone::Battlefield,
        );

        let lki = state
            .objects
            .get(&referent)
            .expect("referent exists")
            .snapshot_public_characteristics();
        // Exactly what a legacy record deserializes to: no `incarnation` key.
        let legacy: CostPaidObjectSnapshot = serde_json::from_value(serde_json::json!({
            "object_id": referent,
            "lki": lki,
        }))
        .expect("legacy shape must still deserialize");

        assert_eq!(
            legacy.incarnation,
            crate::types::identifiers::LEGACY_INCARNATION,
            "an absent incarnation must bind the sentinel, not 0 — 0 would \
             silently match a freshly created object"
        );

        let mut ability = make_resolved_with_targets(vec![], referent);
        ability.set_cost_paid_object_recursive(legacy);

        let result = resolved_targets(&ability, &TargetFilter::CostPaidObject, &state);

        assert!(
            result.is_empty(),
            "a legacy record cannot prove which incarnation it bound, so it must \
             not act on the object now at that id; got {result:?}"
        );
    }

    /// CR 800.4a + CR 608.2b: a `SpecificPlayer` that a delayed install bound in place of a
    /// declared group names that player while they are in the game and no one afterwards, at
    /// every authority that reads a declared group.
    #[test]
    fn a_bound_specific_player_names_no_one_once_eliminated() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let ability = ResolvedAbility::new(
            crate::types::ability::Effect::Draw {
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SpecificPlayer { id: PlayerId(1) },
            },
            vec![],
            ObjectId(7),
            PlayerId(0),
        );
        let bound = TargetFilter::SpecificPlayer { id: PlayerId(1) };
        let read = |state: &GameState| {
            (
                resolve_effect_player_ref(state, &ability, &bound),
                crate::game::ability_utils::collect_player_targets(state, &ability, &bound),
                crate::game::effects::resolve_player_for_context_ref(state, &ability, &bound),
            )
        };
        assert_eq!(
            read(&state),
            (Some(PlayerId(1)), vec![PlayerId(1)], Some(PlayerId(1)))
        );
        crate::game::elimination::eliminate_player(
            &mut state,
            PlayerId(1),
            crate::types::events::LossReason::Conceded,
            &mut Vec::new(),
        );
        assert_eq!(read(&state), (None, vec![], None));
    }

    /// M2 — CAPTURE. Repeated IDs keep distinct pins: slot 0's stale pin and
    /// slot 1's current pin for the same object capture positionally, and the
    /// node's own pins align the same way. First-match pin lookup would
    /// collapse both slots to slot 0's stale pin.
    #[test]
    fn capture_parked_slot_context_keeps_repeated_id_pins_distinct() {
        use super::capture_parked_slot_context;
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::TargetRef;
        use crate::types::identifiers::ObjectIncarnationRef;
        use crate::types::zones::Zone;

        let mut scenario = GameScenario::new();
        let brute = scenario.add_creature(P0, "Brute", 2, 2).id();
        let roller = scenario.add_creature(P0, "Roller", 1, 1).id();
        let mut runner = scenario.build();
        let parsed = crate::parser::parse_oracle_text(
            "Destroy target nonblack creature.",
            "Doom Blade",
            &[],
            &["Instant".to_string()],
            &[],
        );
        let def = parsed.abilities.first().expect("Doom Blade parses");
        let mut ability = crate::game::ability_utils::build_resolved_from_def_with_targets(
            def,
            roller,
            P0,
            vec![TargetRef::Object(brute), TargetRef::Object(brute)],
        );
        ability.announce_target_pins(runner.state());
        let stale = ability.target_pin_at(0).expect("pin announced");
        // Force the incarnation break through a real exit and return.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(runner.state_mut(), brute, Zone::Exile, &mut events);
        crate::game::zones::move_to_zone(runner.state_mut(), brute, Zone::Battlefield, &mut events);
        let current = ObjectIncarnationRef::from_object(
            runner.state().objects.get(&brute).expect("brute returned"),
        );
        assert_ne!(stale, current, "reach guard: divergent pins required");
        // Retarget-shaped divergence via the production occurrence writer.
        ability.replace_target_occurrences(vec![
            (TargetRef::Object(brute), Some(stale)),
            (TargetRef::Object(brute), Some(current)),
        ]);

        let captured = capture_parked_slot_context(runner.state(), &ability);
        assert_eq!(
            captured.declared_targets,
            vec![TargetRef::Object(brute), TargetRef::Object(brute)],
            "both occurrences are declared positions"
        );
        assert_eq!(
            captured.declared_pins,
            vec![Some(stale), Some(current)],
            "each occurrence keeps its OWN pin"
        );
        assert_eq!(captured.declared_ahead, 0, "no modal base: zero offset");
        assert_eq!(
            captured.local_pins,
            vec![Some(stale), Some(current)],
            "the node's own pins align the same way"
        );
        assert!(
            captured.keyed_target_incarnations.is_empty(),
            "no delayed referents here: the keyed guard travels empty"
        );
    }

    /// M2 — CAPTURE (modal slot base + downstream offset). Mode 0 declares
    /// slot 0 (Condemned) and mode 1 declares slot 0 (Brute); with the mode-1
    /// ordinal resolving under a staged carrier, capture counts from the
    /// mode base with ahead 1 — exactly the numbering the live slot
    /// authority reads.
    #[test]
    fn capture_parked_slot_context_counts_modal_slots_from_the_mode_base() {
        use super::{capture_parked_slot_context, resolve_live_parent_slot_from_root};
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::TargetRef;
        use crate::types::game_state::{StackEntry, StackEntryKind};
        use crate::types::identifiers::CardId;

        let mut scenario = GameScenario::new();
        let condemned = scenario.add_creature(P0, "Condemned", 2, 2).id();
        let brute = scenario.add_creature(P0, "Brute", 5, 5).id();
        let roller = scenario.add_creature(P0, "Roller", 1, 1).id();
        let mut runner = scenario.build();
        let mode_def = || {
            crate::parser::parse_oracle_text(
                "Destroy target nonblack creature.",
                "Doom Blade",
                &[],
                &["Instant".to_string()],
                &[],
            )
            .abilities
            .into_iter()
            .next()
            .expect("Doom Blade parses")
        };
        let mut chain = crate::game::ability_utils::build_chained_resolved(
            &[mode_def(), mode_def()],
            &[0, 1],
            roller,
            P0,
        )
        .expect("two modes chain");
        assert_eq!(chain.modal_instruction_ordinal, Some(0));
        assert_eq!(
            chain
                .sub_ability
                .as_ref()
                .expect("second mode chained")
                .modal_instruction_ordinal,
            Some(1)
        );
        chain.set_unpinned_targets(vec![TargetRef::Object(condemned)]);
        chain
            .sub_ability
            .as_mut()
            .expect("second mode")
            .set_unpinned_targets(vec![TargetRef::Object(brute)]);
        chain.announce_target_pins(runner.state());
        chain
            .sub_ability
            .as_mut()
            .expect("second mode")
            .announce_target_pins(runner.state());
        // Stage the carrier + ordinal exactly as modal resolution stamps them.
        runner.state_mut().resolving_stack_entry = Some(StackEntry {
            id: roller,
            source_id: roller,
            controller: P0,
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: Some(Box::new(chain.clone())),
                casting_variant: crate::types::game_state::CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        runner.state_mut().resolving_modal_instruction = Some(1);

        let mode1 = chain.sub_ability.as_ref().expect("second mode");
        let captured = capture_parked_slot_context(runner.state(), mode1);
        assert_eq!(
            captured.declared_targets,
            vec![TargetRef::Object(brute)],
            "mode-1 slot 0 names Brute, not the mode-0 Condemned"
        );
        assert_eq!(captured.declared_pins.len(), 1, "one entry carries one pin");
        assert_eq!(
            captured.declared_pins[0],
            mode1.target_pin_at(0),
            "the entry pin is the mode-1 occurrence pin"
        );
        assert_eq!(
            captured.declared_ahead, 1,
            "one mode-0 slot sits ahead of the base"
        );
        assert_eq!(
            captured.local_pins,
            vec![mode1.target_pin_at(0)],
            "local pins are the suspending node's own"
        );
        // The live authority agrees: Brute at base index 0.
        assert_eq!(
            resolve_live_parent_slot_from_root(runner.state(), mode1, 0),
            Some(TargetRef::Object(brute)),
        );
    }
}

#[cfg(test)]
mod attacked_referent_targeting_tests {
    use super::*;
    use crate::game::combat::{AttackTarget, AttackerInfo};
    use crate::game::zones::create_object;
    use crate::types::ability::{Effect, QuantityExpr};
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;
    use crate::types::zones::Zone;

    fn creature(state: &mut GameState, card: u64, controller: PlayerId) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            controller,
            format!("Creature {card}"),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        id
    }

    fn ability(targets: Vec<TargetRef>, source: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            targets,
            source,
            PlayerId(0),
        )
    }

    /// CR 506.3 + CR 115.10a + CR 608.2h: the combat authority's answer is the whole
    /// answer. An absent referent is the empty set; it does not fall through to
    /// propagated `ability.targets`, the source, or a controller.
    #[test]
    fn attacked_referent_resolved_targets_is_the_authority_alone() {
        let mut state = GameState::new_two_player(42);
        let attacker = creature(&mut state, 1, PlayerId(0));
        let bystander = creature(&mut state, 2, PlayerId(1));
        let referent = TargetFilter::AttackedPlayerOrPlaneswalker;
        let ability = ability(vec![TargetRef::Object(bystander)], attacker);

        // Not attacking: nothing, though `ability.targets` is non-empty.
        assert_eq!(resolved_targets(&ability, &referent, &state), vec![]);
        // Positive control: the same ability and a propagating filter do see the target.
        assert_eq!(
            resolved_targets(&ability, &TargetFilter::ParentTarget, &state),
            vec![TargetRef::Object(bystander)]
        );

        state
            .combat
            .get_or_insert_with(Default::default)
            .attackers
            .push(AttackerInfo::new(
                attacker,
                AttackTarget::Player(PlayerId(1)),
                PlayerId(1),
            ));
        assert_eq!(
            resolved_targets(&ability, &referent, &state),
            vec![TargetRef::Player(PlayerId(1))]
        );

        // Never a slot, never a pure event-context filter, and the event-and-state door
        // names no referent.
        assert!(!is_pure_event_context_filter(&referent));
        assert_eq!(
            resolve_event_context_target(&state, &referent, attacker),
            None
        );
    }
}

/// Tests relocated from `parser::oracle_effect`'s `exile_graveyard_origin_shape` test module.
#[cfg(test)]
mod parser_oracle_effect_tests {
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::parser::oracle_effect::parse_effect_chain;
    use crate::parser::oracle_effect::test_helpers::compose;
    use crate::parser::oracle_ir::context::ParseContext;
    use crate::types::ability::{AbilityKind, EffectScope, TargetFilter, TypedFilter};
    use crate::types::identifiers::ObjectId;
    use crate::types::TargetRef;

    #[test]
    fn shape_positive_zone_stays_outside_negated_class_and_enumerates_real_graveyard() {
        let mut s = GameScenario::new();
        let own = s
            .add_creature_to_graveyard(P0, "Own artifact", 2, 2)
            .as_artifact()
            .id();
        let wrong = s
            .add_creature_to_graveyard(P1, "Opponent artifact", 2, 2)
            .as_artifact()
            .id();
        let creature = s.add_creature_to_graveyard(P0, "Own creature", 2, 2).id();
        let battlefield = s
            .add_creature(P0, "Battlefield artifact", 2, 2)
            .as_artifact()
            .id();
        let class = TargetFilter::Not {
            filter: Box::new(TargetFilter::Typed(TypedFilter::creature())),
        };
        let (_, target) = compose(
            class,
            "target noncreature card from your graveyard",
            " from your graveyard",
            EffectScope::Single,
            &ParseContext::default(),
        );
        assert!(
            matches!(&target, TargetFilter::And { filters } if matches!(filters[0], TargetFilter::Not { .. }))
        );
        let r = s.build();
        let def = parse_effect_chain("Exile target creature.", AbilityKind::Spell);
        let ability = crate::game::ability_utils::build_resolved_from_def(&def, ObjectId(0), P0);
        let legal = crate::game::targeting::find_legal_targets_for_ability_with_controller(
            r.state(),
            &target,
            &ability,
            P0,
        );
        assert_eq!(legal, vec![TargetRef::Object(own)]);
        for id in [wrong, creature, battlefield] {
            assert!(!legal.contains(&TargetRef::Object(id)));
        }
    }
}

/// CR 400.7 + CR 608.2c: an untargeted anaphor (`ParentTarget` / `None`) whose
/// referent `resolved_targets` infers to be the ability's own source names it
/// only while the ability can still find it.
#[cfg(test)]
mod inferred_source_anaphor_tests {
    use super::*;
    use crate::game::zones::{create_object, move_to_zone};
    use crate::types::ability::{Effect, QuantityExpr};
    use crate::types::card_type::CoreType;
    use crate::types::game_state::{
        CastingVariant, ResolutionSourceRelatch, StackEntry, StackEntryKind,
    };
    use crate::types::identifiers::CardId;

    const INFERRED: [TargetFilter; 2] = [TargetFilter::ParentTarget, TargetFilter::None];

    fn creature(state: &mut GameState, card: u64) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            PlayerId(0),
            format!("Creature {card}"),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        id
    }

    fn untargeted(source: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        )
    }

    /// A triggered ability whose source was latched where it is now.
    fn triggered(state: &GameState, source: ObjectId) -> ResolvedAbility {
        let mut ability = untargeted(source);
        ability.trigger_source = Some(crate::game::triggers::trigger_source_context_for_latch(
            state,
            &state.objects[&source],
        ));
        ability
    }

    fn blink(state: &mut GameState, id: ObjectId) {
        let mut events = Vec::new();
        move_to_zone(state, id, Zone::Exile, &mut events);
        move_to_zone(state, id, Zone::Battlefield, &mut events);
    }

    fn referents(
        state: &GameState,
        ability: &ResolvedAbility,
        filter: &TargetFilter,
    ) -> Vec<TargetRef> {
        resolved_targets(ability, filter, state)
    }

    #[test]
    fn a_current_source_is_the_inferred_referent() {
        let mut state = GameState::new_two_player(7);
        let source = creature(&mut state, 1);
        let ability = triggered(&state, source);
        for filter in &INFERRED {
            assert_eq!(
                referents(&state, &ability, filter),
                vec![TargetRef::Object(source)],
                "{filter:?}"
            );
        }
    }

    #[test]
    fn a_departed_source_is_no_referent() {
        let mut state = GameState::new_two_player(7);
        let source = creature(&mut state, 1);
        let ability = triggered(&state, source);
        let mut events = Vec::new();
        move_to_zone(&mut state, source, Zone::Graveyard, &mut events);
        for filter in &INFERRED {
            assert_eq!(referents(&state, &ability, filter), vec![], "{filter:?}");
        }
    }

    #[test]
    fn a_same_id_return_is_no_referent() {
        let mut state = GameState::new_two_player(7);
        let source = creature(&mut state, 1);
        let ability = triggered(&state, source);
        blink(&mut state, source);
        assert_eq!(state.objects[&source].zone, Zone::Battlefield, "reach");
        for filter in &INFERRED {
            assert_eq!(referents(&state, &ability, filter), vec![], "{filter:?}");
        }
    }

    /// CR 400.7j: the object this ability's own resolution moved the source to.
    #[test]
    fn the_resolution_relatch_keeps_the_source() {
        let mut state = GameState::new_two_player(7);
        let source = creature(&mut state, 1);
        let ability = triggered(&state, source);
        let captured = state.objects[&source].incarnation;
        blink(&mut state, source);
        state.resolution_source_relatch = Some(ResolutionSourceRelatch {
            object_id: source,
            original_stamp: captured,
            current_incarnation: state.objects[&source].incarnation,
        });
        for filter in &INFERRED {
            assert_eq!(
                referents(&state, &ability, filter),
                vec![TargetRef::Object(source)],
                "{filter:?}"
            );
        }
    }

    /// CR 400.7: an activated ability captured its source incarnation at activation.
    #[test]
    fn an_activated_ability_reads_its_captured_incarnation() {
        let mut state = GameState::new_two_player(7);
        let source = creature(&mut state, 1);
        let mut ability = untargeted(source);
        ability.source_incarnation = Some(state.objects[&source].incarnation);
        for filter in &INFERRED {
            assert_eq!(
                referents(&state, &ability, filter),
                vec![TargetRef::Object(source)],
                "current: {filter:?}"
            );
        }
        blink(&mut state, source);
        for filter in &INFERRED {
            assert_eq!(referents(&state, &ability, filter), vec![], "{filter:?}");
        }
    }

    /// CR 603.2c + CR 400.7: the attack tier names every declared attacker, but
    /// the ability's own departed source is no longer one of them.
    #[test]
    fn the_attack_tier_drops_only_the_departed_source() {
        let mut state = GameState::new_two_player(7);
        let source = creature(&mut state, 1);
        let other = creature(&mut state, 2);
        let ability = triggered(&state, source);
        state.current_trigger_event = Some(GameEvent::AttackersDeclared {
            attacker_ids: vec![source, other],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: vec![],
        });
        assert_eq!(
            referents(&state, &ability, &TargetFilter::ParentTarget),
            vec![TargetRef::Object(source), TargetRef::Object(other)],
            "reach: both attackers"
        );
        let mut events = Vec::new();
        move_to_zone(&mut state, source, Zone::Graveyard, &mut events);
        assert_eq!(
            referents(&state, &ability, &TargetFilter::ParentTarget),
            vec![TargetRef::Object(other)]
        );
    }

    /// CR 603.2c + CR 400.7: Loki, God of Lies ("Whenever you cast a spell that
    /// targets only a single creature, gain control of that creature until end
    /// of turn. ..."): the spell-cast tier names the spell's target, but not
    /// Loki itself once Loki left and returned.
    #[test]
    fn the_spell_cast_tier_drops_a_departed_source() {
        let mut state = GameState::new_two_player(7);
        let loki = creature(&mut state, 1);
        let ability = triggered(&state, loki);
        let spell = create_object(
            &mut state,
            CardId(50),
            PlayerId(0),
            "Targeting Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: spell,
            source_id: spell,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(50),
                ability: Some(Box::new(ResolvedAbility::new(
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                    vec![TargetRef::Object(loki)],
                    spell,
                    PlayerId(0),
                ))),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        state.current_trigger_event = Some(GameEvent::SpellCast {
            card_id: CardId(50),
            controller: PlayerId(0),
            object_id: spell,
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });
        assert_eq!(
            referents(&state, &ability, &TargetFilter::ParentTarget),
            vec![TargetRef::Object(loki)],
            "reach: the spell's target"
        );
        blink(&mut state, loki);
        assert_eq!(
            referents(&state, &ability, &TargetFilter::ParentTarget),
            vec![]
        );
    }

    /// Puts a spell on the stack targeting `targets` and makes its cast the
    /// current trigger event, so the spell-cast tier infers those targets.
    fn cast_spell_targeting(state: &mut GameState, targets: Vec<TargetRef>) {
        let spell = create_object(
            state,
            CardId(50),
            PlayerId(0),
            "Targeting Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: spell,
            source_id: spell,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(50),
                ability: Some(Box::new(ResolvedAbility::new(
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                    targets,
                    spell,
                    PlayerId(0),
                ))),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        state.current_trigger_event = Some(GameEvent::SpellCast {
            card_id: CardId(50),
            controller: PlayerId(0),
            object_id: spell,
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });
    }

    /// CR 400.7 + CR 608.2c: the source referent is unbound only when the
    /// departed source was the inference's sole referent. No printed card puts
    /// the source and a second object in the spell-cast tier; the nearest,
    /// Loki, God of Lies, triggers only on a spell that "targets only a single
    /// creature" (the second half of this test). The first half pins the
    /// predicate's contract for a two-referent inference after the source is
    /// blinked.
    #[test]
    fn the_source_referent_is_unbound_only_when_admission_empties_the_inference() {
        let mut state = GameState::new_two_player(7);
        let loki = creature(&mut state, 1);
        let other = creature(&mut state, 2);
        let ability = triggered(&state, loki);
        cast_spell_targeting(
            &mut state,
            vec![TargetRef::Object(loki), TargetRef::Object(other)],
        );
        assert!(
            !inferred_source_referent_is_unbound(&state, &ability, &TargetFilter::ParentTarget),
            "reach: a current source is bound"
        );
        blink(&mut state, loki);
        assert_eq!(
            referents(&state, &ability, &TargetFilter::ParentTarget),
            vec![TargetRef::Object(other)]
        );
        assert!(!inferred_source_referent_is_unbound(
            &state,
            &ability,
            &TargetFilter::ParentTarget
        ));

        let mut state = GameState::new_two_player(7);
        let loki = creature(&mut state, 1);
        let ability = triggered(&state, loki);
        cast_spell_targeting(&mut state, vec![TargetRef::Object(loki)]);
        blink(&mut state, loki);
        assert!(inferred_source_referent_is_unbound(
            &state,
            &ability,
            &TargetFilter::ParentTarget
        ));
    }

    fn became_blocked(state: &GameState, attacker: ObjectId) -> GameEvent {
        GameEvent::AttackerBecameBlocked {
            attacker,
            attacker_incarnation: Some(state.objects[&attacker].incarnation),
        }
    }

    /// CR 400.7 + CR 608.2k: only an event that stamped an object the ability can
    /// no longer find makes an untargeted parent referent unfindable.
    #[test]
    fn an_untargeted_parent_referent_is_unfindable_only_when_its_stamped_object_is_gone() {
        let mut state = GameState::new_two_player(7);
        let source = creature(&mut state, 1);
        let attacker = creature(&mut state, 2);
        let ability = triggered(&state, source);
        let unfindable =
            |state: &GameState| untargeted_parent_referent_is_unfindable(state, &ability);
        assert!(!unfindable(&state), "no event");

        state.current_trigger_event = Some(became_blocked(&state, attacker));
        assert!(!unfindable(&state), "the attacker is still that object");
        blink(&mut state, attacker);
        assert!(unfindable(&state), "the attacker is a new object");

        state.current_trigger_event = Some(GameEvent::AttackerBecameBlocked {
            attacker,
            attacker_incarnation: None,
        });
        assert!(!unfindable(&state), "an unstamped event proves nothing");

        state.current_trigger_event = Some(became_blocked(&state, source));
        assert!(!unfindable(&state), "the live source as the attacker");

        // An event naming no object for `ParentTarget`: the attached host answers.
        state.objects.get_mut(&source).unwrap().attached_to =
            Some(crate::game::game_object::AttachTarget::Object(attacker));
        state.current_trigger_event = Some(GameEvent::AttackersDeclared {
            attacker_ids: vec![attacker],
            defending_player: PlayerId(1),
            attacks: Vec::new(),
            declaration_records: Vec::new(),
        });
        assert!(!unfindable(&state), "a live attached host");
    }

    /// CR 603.2c + CR 400.7: a batch is unfindable only when every member is.
    #[test]
    fn a_batch_with_one_findable_member_is_not_unfindable() {
        let mut state = GameState::new_two_player(7);
        let source = creature(&mut state, 1);
        let entrants = [2, 3].map(|card| creature(&mut state, card));
        let ability = triggered(&state, source);
        let mut events = Vec::new();
        for id in entrants {
            move_to_zone(&mut state, id, Zone::Exile, &mut events);
            move_to_zone(&mut state, id, Zone::Battlefield, &mut events);
        }
        let entries: Vec<GameEvent> = events
            .into_iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged {
                        to: Zone::Battlefield,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(entries.len(), 2, "reach guard: both entries are recorded");
        state.current_trigger_event = entries.first().cloned();
        state.current_trigger_events = entries;

        assert!(!untargeted_parent_referent_is_unfindable(&state, &ability));
        blink(&mut state, entrants[0]);
        assert!(
            !untargeted_parent_referent_is_unfindable(&state, &ability),
            "one stale, one findable"
        );
        blink(&mut state, entrants[1]);
        assert!(
            untargeted_parent_referent_is_unfindable(&state, &ability),
            "both stale"
        );
    }
}

#[cfg(test)]
mod counter_event_amount_tests {
    use super::{extract_amount_from_event, extract_amount_from_event_exact};
    use crate::types::ability::TargetRef;
    use crate::types::counter::CounterType;
    use crate::types::events::GameEvent;
    use crate::types::identifiers::ObjectId;
    use crate::types::player::PlayerId;

    fn removed(count: u32) -> GameEvent {
        GameEvent::CounterRemoved {
            object_id: ObjectId(1),
            counter_type: CounterType::Generic("charge".to_string()),
            count,
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        }
    }

    fn added(count: u32) -> GameEvent {
        GameEvent::CounterAdded {
            object_id: ObjectId(1),
            counter_type: CounterType::Plus1Plus1,
            count,
            actor: PlayerId(0),
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        }
    }

    /// CR 122.1 + CR 107.1: "that many" over a counter event above `i32::MAX`
    /// is `i32::MAX`, never a wrapped negative amount.
    #[test]
    fn counter_event_amounts_saturate_at_i32_max() {
        assert_eq!(extract_amount_from_event(&removed(1 << 31)), Some(i32::MAX));
        assert_eq!(extract_amount_from_event(&added(u32::MAX)), Some(i32::MAX));
        assert_eq!(extract_amount_from_event(&removed(7)), Some(7));
        assert_eq!(extract_amount_from_event(&added(7)), Some(7));
    }

    fn damage_dealt(amount: u32) -> GameEvent {
        GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(10),
            target: TargetRef::Player(PlayerId(1)),
            amount,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        }
    }

    /// CR 107.1 + CR 603.2c: every u32 event amount is whole in the exact
    /// reading and i32::MAX in the i32 reading; at or below i32::MAX they agree.
    #[test]
    fn wide_event_amounts_are_whole_in_the_exact_reading() {
        const W: u32 = 3_000_000_000;
        let wide = [
            damage_dealt(W),
            GameEvent::DamagePrevented {
                damage_batch_id: Default::default(),
                source_id: ObjectId(10),
                target: TargetRef::Player(PlayerId(1)),
                amount: W,
                hits: Default::default(),
                is_combat: Default::default(),
            },
            added(W),
            removed(W),
            GameEvent::CardsDrawn {
                player_id: PlayerId(0),
                count: W,
                hand_slot: None,
            },
            GameEvent::CombatDamageDealtToPlayer {
                player_id: PlayerId(1),
                source_amounts: vec![(ObjectId(10), W)],
                total_damage: W,
                source_incarnations: vec![],
            },
        ];
        for event in &wide {
            assert_eq!(
                extract_amount_from_event_exact(event),
                Some(3_000_000_000),
                "{event:?}"
            );
            assert_eq!(
                extract_amount_from_event(event),
                Some(i32::MAX),
                "{event:?}"
            );
        }

        // In range, both readings agree.
        assert_eq!(extract_amount_from_event_exact(&damage_dealt(7)), Some(7));
        assert_eq!(extract_amount_from_event(&damage_dealt(7)), Some(7));

        // CR 119.3: the amount of a life change is its magnitude.
        let life_changed = GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: i32::MIN,
            new_total: Default::default(),
            damage_source: Default::default(),
        };
        assert_eq!(
            extract_amount_from_event_exact(&life_changed),
            Some(2_147_483_648)
        );
        assert_eq!(extract_amount_from_event(&life_changed), Some(i32::MAX));
    }
}
