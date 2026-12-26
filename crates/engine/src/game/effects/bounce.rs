use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::zone_pipeline::{
    self, BatchMoveResult, MoveActors, PausedMoveOwner, SimultaneousMoveResult,
    StagedChangeZoneOutcome, ZoneMoveRequest, ZoneMoveResult,
};
use crate::types::ability::{
    BounceSelection, ControllerRef, Effect, EffectError, EffectKind, EffectResolutionResult,
    FilterProp, InstructionJoin, ResolvedAbility, TargetChoiceTiming, TargetFilter, TargetRef,
    TypedFilter,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    change_zone_settled_facts, BatchCompletion, CastingVariant, ChangeZoneArrangementPlan,
    ChangeZoneBatchTail, ChangeZoneCountPolicy, GameState, OwnExileLinkSettlement,
    PausedZonePublication, PendingPlayerScopeChoice, StackEntryKind, WaitingFor,
    ZoneChangeAnnouncement,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// CR 608.2c + CR 608.2d + CR 109.4 (issue #534): Resolve the *selecting
/// player* for a non-targeted graveyard-return `Bounce` whose filter scopes
/// ownership to a chosen player. Walks the filter for the first
/// `FilterProp::Owned { controller: ChosenPlayer { index } }` (and falls back
/// to a top-level `TypedFilter.controller` for symmetry), then indexes
/// `ability.chosen_players` — populated by the preceding `Choose` clause —
/// to recover the concrete `PlayerId`. Returns `None` when the filter is not
/// chosen-scoped, signalling the caller to fall back to `ability.controller`.
fn chosen_player_for_filter(ability: &ResolvedAbility, filter: &TargetFilter) -> Option<PlayerId> {
    fn find_index(filter: &TargetFilter) -> Option<u8> {
        match filter {
            TargetFilter::Typed(tf) => {
                if let Some(ControllerRef::ChosenPlayer { index }) = tf.controller {
                    return Some(index);
                }
                tf.properties.iter().find_map(|prop| match prop {
                    FilterProp::Owned {
                        controller: ControllerRef::ChosenPlayer { index },
                    } => Some(*index),
                    _ => None,
                })
            }
            TargetFilter::And { filters } | TargetFilter::Or { filters } => {
                filters.iter().find_map(find_index)
            }
            TargetFilter::Not { filter } => find_index(filter),
            _ => None,
        }
    }
    let index = find_index(filter)?;
    ability.chosen_players.get(index as usize).copied()
}

/// True iff the filter constrains matching cards to a specific zone.
fn filter_targets_zone(filter: &TargetFilter, zone: Zone) -> bool {
    match filter {
        TargetFilter::Typed(tf) => tf
            .properties
            .iter()
            .any(|prop| matches!(prop, FilterProp::InZone { zone: z } if *z == zone)),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(|f| filter_targets_zone(f, zone))
        }
        TargetFilter::Not { filter } => filter_targets_zone(filter, zone),
        _ => false,
    }
}

fn filter_uses_scoped_player(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(filter) => filter.controller == Some(ControllerRef::ScopedPlayer),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(filter_uses_scoped_player)
        }
        TargetFilter::Not { filter } => filter_uses_scoped_player(filter),
        _ => false,
    }
}

/// CR 608.2d: the battlefield permanents an untargeted "return a [filter]"
/// instruction may choose from, evaluated in the resolving ability's context.
fn untargeted_battlefield_pool(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> Vec<ObjectId> {
    let ctx = crate::game::filter::FilterContext::from_ability(ability);
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| crate::game::filter::matches_target_filter(state, *id, filter, &ctx))
        .collect()
}

/// Finds a spell's casting variant while it is on the stack or resolving.
///
/// Resolving spells leave `GameState::stack` before their chained instructions
/// run, so the resolution carrier is also an authoritative source.
fn stack_spell_casting_variant(
    state: &GameState,
    obj_id: crate::types::identifiers::ObjectId,
) -> Option<CastingVariant> {
    state
        .stack
        .iter()
        .find_map(|entry| match &entry.kind {
            StackEntryKind::Spell {
                casting_variant, ..
            } if entry.id == obj_id => Some(*casting_variant),
            _ => None,
        })
        .or_else(|| {
            // CR 608.2m + CR 608.2n: resolving spells are popped from the live
            // stack before their effect chain runs, but their casting variant stays
            // authoritative in the resolution carrier until the chain completes.
            state
                .resolving_stack_entry
                .as_ref()
                .and_then(|entry| match &entry.kind {
                    StackEntryKind::Spell {
                        casting_variant, ..
                    } if entry.id == obj_id => Some(*casting_variant),
                    _ => None,
                })
        })
}

/// CR 400.3 + CR 112.1: the moves that return `targets` to `destination`. An object
/// on the battlefield or in a graveyard moves there; a spell on the stack moves to
/// a hand, or to exile when its casting variant says so. Anything else is skipped.
fn return_requests(
    state: &GameState,
    source_id: ObjectId,
    targets: Vec<ObjectId>,
    destination: Zone,
) -> Vec<ZoneMoveRequest> {
    targets
        .into_iter()
        .filter_map(|obj_id| {
            // CR 114.5: Emblems cannot be bounced
            if state.objects.get(&obj_id).is_some_and(|o| o.is_emblem) {
                return None;
            }
            let current_zone = state.objects.get(&obj_id).map(|o| o.zone);
            let move_dest = if matches!(current_zone, Some(Zone::Battlefield | Zone::Graveyard)) {
                Some(destination)
            } else if current_zone == Some(Zone::Stack) && destination == Zone::Hand {
                stack_spell_casting_variant(state, obj_id).map(|casting_variant| {
                    if casting_variant.exiles_when_leaving_stack_for_any_reason() {
                        Zone::Exile
                    } else {
                        destination
                    }
                })
            } else {
                None
            };
            move_dest.map(|move_dest| ZoneMoveRequest::effect(obj_id, move_dest, source_id))
        })
        .collect()
}

/// One "return" whose targets are listed separately ("return target A and target B
/// to their owners' hands"), lowered as a head node and its `ListSlot` nodes.
pub(super) struct JoinedReturnRun {
    /// The last bound slot; the chain continues from its sub-ability.
    pub(super) tail_anchor: Box<ResolvedAbility>,
    pub(super) requests: Vec<ZoneMoveRequest>,
}

/// The node after `parent`, when it is a further slot of `parent`'s target list.
fn next_list_slot(parent: &ResolvedAbility) -> Option<&ResolvedAbility> {
    parent
        .sub_ability
        .as_deref()
        .filter(|next| next.instruction_join == Some(InstructionJoin::ListSlot))
}

/// CR 608.2f + CR 101.4 + CR 616.1: "return target A and target B to their owners'
/// hands" is one action on two objects. When both moves offer their owners a choice
/// (CR 903.9b), the choices are made in APNAP order and then both objects move. So
/// the slots are bound and their moves are collected here, before any of them
/// happens, instead of resolving node by node.
///
/// `None` leaves the node-by-node path unchanged. The join is all or nothing: a
/// list with a slot that is not admitted (`return_slot_requests`) is not joined in
/// part, because that slot's owner would still be asked late. The same holds for a
/// merged commander (`has_commander_component`). With fewer than two objects left to
/// move there is nothing to join.
#[inline(never)]
pub(super) fn prepare_joined_return_run(
    state: &GameState,
    head: &ResolvedAbility,
) -> Option<JoinedReturnRun> {
    // A `ListSlot` head is the rest of a list that was not joined at its first slot.
    if head.instruction_join == Some(InstructionJoin::ListSlot) {
        return None;
    }
    next_list_slot(head)?;
    let mut requests = return_slot_requests(state, head)?;
    let mut tail_anchor: Option<Box<ResolvedAbility>> = None;
    let mut missing_referent = state.last_parent_target_missing_reason;
    loop {
        let parent = tail_anchor.as_deref().unwrap_or(head);
        let Some(next) = next_list_slot(parent) else {
            break;
        };
        if next.condition.is_some()
            || next.source_id != head.source_id
            || next.controller != head.controller
        {
            return None;
        }
        let mut bound = Box::new(next.clone());
        if super::should_propagate_parent_targets(parent, next) {
            bound.replace_target_occurrences(super::inherited_parent_occurrences(parent, next));
        }
        // Only the first hand-off receives the pending relay, as in a joined damage run.
        super::bind_parent_chain_context(&mut bound, parent, None, missing_referent, state);
        missing_referent = None;
        requests.extend(return_slot_requests(state, &bound)?);
        tail_anchor = Some(bound);
    }
    let tail_anchor = tail_anchor?;
    // CR 608.2c: whether an "instead" tail replaces the last slot is decided on
    // entry to that slot, which a joined run does not enter.
    if tail_anchor
        .sub_ability
        .as_deref()
        .is_some_and(super::is_instead_override)
    {
        return None;
    }
    // CR 601.2c: two instances of "target" may name one object. It moves once.
    let mut seen = std::collections::HashSet::new();
    requests.retain(|request| seen.insert(request.object_id));
    if requests.len() < 2
        || requests
            .iter()
            .any(|request| has_commander_component(state, request.object_id))
    {
        return None;
    }
    Some(JoinedReturnRun {
        tail_anchor,
        requests,
    })
}

/// CR 903.9c: whether `id` is a merged or melded permanent with a commander among
/// its components (`merged_components` lists every card, the surviving object
/// included). Its owner's choice (CR 903.9b) belongs to that component and is asked
/// while the permanent is being delivered. In a joined run it would come after every
/// other owner's choice, even when its owner is the active player (CR 101.4).
fn has_commander_component(state: &GameState, id: ObjectId) -> bool {
    state.format_config.command_zone
        && state.objects.get(&id).is_some_and(|object| {
            object.merged_components.iter().any(|component| {
                state
                    .objects
                    .get(component)
                    .is_some_and(|card| card.uses_command_zone_rules())
            })
        })
}

/// The moves of one slot of a joined return, or `None` when the slot is not a
/// plain return to hand of an announced target or of the source itself. An
/// announced slot without an object, declined (CR 115.6) or removed as illegal
/// (CR 608.2b), and a source that became a new object (CR 400.7) move nothing.
fn return_slot_requests(state: &GameState, slot: &ResolvedAbility) -> Option<Vec<ZoneMoveRequest>> {
    let target = match &slot.effect {
        Effect::Bounce {
            target,
            destination: None | Some(Zone::Hand),
            selection: BounceSelection::Targeted,
        }
        | Effect::ChangeZone {
            target,
            destination: Zone::Hand,
            ..
        } => target,
        _ => return None,
    };
    if !super::is_plain_instruction(slot)
        || slot.optional_player.is_some()
        || slot.declares_chosen_group.is_some()
        || slot.duration.is_some()
        || slot.else_ability.is_some()
        || slot.declares_return_result.is_some()
        || slot.reads_return_result.is_some()
        || slot.target_choice_timing == TargetChoiceTiming::Resolution
        || super::fails_shared_quality(state, slot)
    {
        return None;
    }
    if !matches!(target, TargetFilter::SelfRef) {
        if !crate::game::ability_utils::node_has_stack_target_declaration(slot) {
            return None;
        }
        if !slot
            .targets
            .iter()
            .any(|target| matches!(target, TargetRef::Object(_)))
        {
            return Some(Vec::new());
        }
    }
    let requests: Vec<ZoneMoveRequest> = if matches!(slot.effect, Effect::ChangeZone { .. }) {
        super::change_zone::return_to_hand_slot_requests(state, slot)
    } else {
        let targets = crate::game::targeting::resolved_targets(slot, target, state)
            .into_iter()
            .filter_map(|target| match target {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            })
            .collect();
        return_requests(state, slot.source_id, targets, Zone::Hand)
            .into_iter()
            .map(|request| {
                // CR 608.2c: the controller performs the return. A saved ChangeZone
                // population must name the performer of every member. The ownership
                // input stays unset, as in `resolve`.
                request.actors(MoveActors {
                    performed_by: Some(slot.controller),
                    ownership_actor: None,
                })
            })
            .collect()
    };
    requests
        .iter()
        .all(|request| request.to == Zone::Hand)
        .then_some(requests)
}

/// CR 608.2f + CR 101.4 + CR 603.10a: deliver a joined return as one staged zone
/// change. Every owner's choice is made before any object moves, and the
/// departures are one event. `None` when the population paused for a choice; its
/// completion then publishes the result.
#[inline(never)]
pub(super) fn resolve_joined_return_run(
    state: &mut GameState,
    head: &ResolvedAbility,
    requests: Vec<ZoneMoveRequest>,
    events: &mut Vec<GameEvent>,
) -> Option<EffectResolutionResult> {
    let announced: Vec<ZoneChangeAnnouncement> = requests
        .iter()
        .map(|request| ZoneChangeAnnouncement {
            object_id: request.object_id,
            to: request.to,
        })
        .collect();
    let group = crate::game::triggers::allocate_logical_zone_change_group(state, &announced);
    let count = ChangeZoneCountPolicy::TargetedArrivals {
        selected: requests.iter().map(|request| request.object_id).collect(),
    };
    let tail = ChangeZoneBatchTail {
        group_id: group.logical_group_id,
        effect_kind: EffectKind::from(&head.effect),
        source_id: head.source_id,
        controller: head.controller,
        destination: Zone::Hand,
        arrangement: ChangeZoneArrangementPlan::OrdinaryDelivery,
        count: count.clone(),
        pending_return_result_producer: None,
        own_exile_links: OwnExileLinkSettlement::Retain,
        entry_collector: Default::default(),
    };
    match zone_pipeline::deliver_staged_change_zone_batch(
        state, requests, group, tail, None, events,
    ) {
        StagedChangeZoneOutcome::Paused => None,
        StagedChangeZoneOutcome::Settled { group, members } => {
            let settled = change_zone_settled_facts(&group, &members, &count, Zone::Hand);
            state.last_effect_count = Some(settled.policy_count);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&head.effect),
                source_id: head.source_id,
                subject: None,
            });
            super::this_way_cause_for_zone(Zone::Hand).map(|cause| EffectResolutionResult {
                cause,
                count: settled.arrival_count,
            })
        }
    }
}

/// CR 400.6: Zone change — return target object to the destination zone
/// (default: its owner's hand).
///
/// Also handles LTB self-return triggers (CR 603.10) such as Rancor: when the
/// trigger resolves, the source is already in its owner's graveyard, so the
/// resolver must accept graveyard as a valid from-zone in addition to the
/// battlefield.
///
/// Honors `Effect::Bounce.destination` symmetrically with `BounceAll` below.
/// Today's parser always emits `destination: None` (the canonical "return ...
/// to ... hand" Oracle phrasing); the explicit unwrap default keeps the field
/// meaningful so future parser branches that target other zones (e.g., library
/// top) don't need a separate resolver. CR 608.2c makes the printed destination
/// part of the effect's instructions — silently ignoring a non-null destination
/// would be a rules bug.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // CR 608.2c + 603.10: Delegate target resolution to the unified
    // 3-tier dispatch (`resolved_targets`) so this resolver picks up the
    // same self-ref / event-context / chosen-targets handling that ChangeZone
    // and other zone-change resolvers use. `resolved_targets` short-circuits
    // `SelfRef` to `ability.source_id` regardless of `ability.targets` — this
    // is what makes chained "Exile ~"-style sub-abilities (Treasured Find,
    // Arc Blade, etc.) target the source object rather than inheriting the
    // parent's chosen targets via the chain target-propagation in
    // `effects::mod.rs`.
    let (target_filter, destination, non_targeting) = match &ability.effect {
        Effect::Bounce {
            target,
            destination,
            selection,
        } => (
            target,
            // CR 608.2c: Default to owner's hand — mirrors `BounceAll`'s
            // `destination.unwrap_or(Zone::Hand)` and the canonical Oracle
            // phrasing "return ... to ... hand". Honoring the field makes
            // `Effect::Bounce` symmetric with `Effect::BounceAll` so future
            // parser branches that route through `Bounce` with non-`Hand`
            // destinations don't need a separate resolver.
            destination.unwrap_or(Zone::Hand),
            matches!(selection, BounceSelection::AtResolution),
        ),
        _ => (&TargetFilter::None, Zone::Hand, false),
    };

    // CR 608.2c + CR 609.3: the immediate parent handed this "that card" return
    // nothing (a Dig of an empty library, an empty ChooseFromZone, a failed
    // search). Resolve as a no-op before `resolved_targets`, whose unresolved
    // `ParentTarget` inference would otherwise name the ability's own source —
    // a zero-target Wake to Slaughter would return itself to its owner's hand.
    // Mirrors `change_zone::resolve`'s missing-referent guard.
    if matches!(target_filter, TargetFilter::ParentTarget)
        && ability.parent_target_missing_reason.is_some()
    {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    let effective_targets = crate::game::targeting::resolved_targets(ability, target_filter, state);
    let targets: Vec<_> = effective_targets
        .iter()
        .filter_map(|t| {
            if let TargetRef::Object(id) = t {
                Some(*id)
            } else {
                None
            }
        })
        .collect();

    // CR 115.6 + CR 601.2c + CR 608.2b: "Return up to one target ... " (Wrenn
    // and Six +1, and every "up to N target" bounce). Such a bounce *requires
    // targets* but allows zero to be chosen at stack time; per CR 115.6 it is
    // targeted only if one or more targets were chosen. When the controller
    // declined (chose zero), `targets` is empty by the player's choice — the
    // effect resolves doing nothing. Without this guard the empty-target set
    // falls through to the resolution-time zone-scan branches below, which
    // re-prompt for a graveyard/battlefield card the player already declined.
    // Mirrors the `ChangeZone` short-circuit in `change_zone.rs` (same CR 115.6
    // class). `target_choice_timing == Resolution` is the genuinely-untargeted
    // case (Skullwinder-class "that player returns a card"): targets are empty
    // because no choice has been made *yet*, so it must reach the zone-scan.
    if targets.is_empty()
        && !non_targeting
        && ability.targeting_is_optional()
        && !matches!(ability.target_choice_timing, TargetChoiceTiming::Resolution)
    {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 115.1 + Whitemane Lion ruling (issue #563): Non-targeted
    // controller-scoped *battlefield* bounce. Oracle text like "return a
    // creature you control to its owner's hand" parses to a
    // `Bounce { selection: AtResolution, target: Typed{Creature, controller:You}, .. }`.
    // The targeting pipeline does NOT create target slots for non-targeted
    // effects (`extract_target_filter_from_effect` returns `None`), so
    // `targets` is empty here. Enumerate the eligible permanents on the
    // battlefield matching the filter and either fizzle (0), auto-move (1),
    // or surface an `EffectZoneChoice` scoped to the ability controller so
    // they pick which permanent returns (multiple). Mirrors the
    // non-targeted graveyard branch below and the non-targeted
    // `Effect::Sacrifice` resolver path.
    //
    // The graveyard-scope guard below this block excludes graveyard-scoped
    // filters from this branch — they continue to flow into the existing
    // chosen-player graveyard branch which has different selecting-player
    // semantics (Skullwinder-class).
    if non_targeting && targets.is_empty() && !filter_targets_zone(target_filter, Zone::Graveyard) {
        let eligible = untargeted_battlefield_pool(state, ability, target_filter);

        match eligible.len() {
            0 => {
                // CR 608.2d: empty pool — the effect does nothing.
            }
            1 => {
                // CR 614.6: route through the pipeline so destination redirects
                // fire. A single applicable redirect never prompts; a CR 616.1
                // ordering choice (two simultaneous redirects) is parked by
                // `move_object` itself — bail and let the replacement-choice
                // resume path deliver the paused move.
                let req = ZoneMoveRequest::effect(eligible[0], destination, ability.source_id);
                if let ZoneMoveResult::NeedsChoice(_) | ZoneMoveResult::NeedsAuraAttachmentChoice =
                    zone_pipeline::move_object(state, req, events)
                {
                    return Ok(());
                }
            }
            _ => {
                // CR 608.2c + CR 608.2d: surface card selection scoped to the
                // ability controller. `EffectKind::ChangeZone` routes through
                // the existing `EffectZoneChoice` intake
                // (`engine_resolution_choices.rs`) which honors `destination`
                // for the battlefield → hand move.
                state.set_waiting_for(WaitingFor::EffectZoneChoice {
                    prior_choices: Default::default(),
                    performed_by: None,
                    player: ability.controller,
                    cards: eligible,
                    count: 1,
                    min_count: 1,
                    up_to: false,
                    source_id: ability.source_id,
                    effect_kind: EffectKind::ChangeZone,
                    zone: Zone::Battlefield,
                    destination: Some(destination),
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enter_transformed: false,
                    enters_under_player: None,
                    enters_attacking: false,
                    owner_library: false,
                    track_exiled_by_source: false,
                    face_down_in_exile: crate::types::ability::ExileConcealment::Public,
                    // CR 708.2a: bounce returns cards face up; no face-down entry.
                    face_down_profile: None,
                    with_entry_effect: None,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    count_param: 0,
                    library_position: None,
                    library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
                    mass_library_order: None,
                    is_cost_payment: false,
                    enters_modified_if: None,
                    duration: None,
                    privacy_zones: None,
                });
                return Ok(());
            }
        }

        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 608.2c + CR 608.2d + CR 109.4 (issue #534): Non-targeted
    // graveyard-return branch. Skullwinder-class effects ("That player
    // returns a card from their graveyard to their hand") parse to a
    // non-targeted `Bounce` whose filter carries
    // `FilterProp::InZone { Graveyard }` and `Owned { ChosenPlayer { index } }`
    // (or `ScopedPlayer` for a pre-`Choose` scope). With no targets and a
    // graveyard-scoped filter, `resolved_targets` returns empty and the
    // standard loop is a no-op — instead, enumerate the selecting player's
    // graveyard against the filter and either move the sole match or surface
    // an `EffectZoneChoice` scoped to that player so they (not the caster)
    // pick which card returns.
    if targets.is_empty() && filter_targets_zone(target_filter, Zone::Graveyard) {
        // The selecting player is the chosen opponent when the filter is
        // chosen-scoped; otherwise fall back to the ability controller
        // (covers same-controller graveyard returns when no `Choose` precedes).
        let selecting_player =
            chosen_player_for_filter(ability, target_filter).unwrap_or(ability.controller);

        let ctx = crate::game::filter::FilterContext::from_ability(ability);
        let matching: Vec<_> = state
            .players
            .iter()
            .find(|p| p.id == selecting_player)
            .map(|p| state.graveyard_of(p.id).iter().copied().collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|id| {
                crate::game::filter::matches_target_filter(state, *id, target_filter, &ctx)
            })
            .collect();

        match matching.len() {
            0 => {
                // CR 608.2d: empty pool — the chosen player can't make an
                // impossible choice. Card ruling: "You may choose an opponent
                // with no cards in their graveyard. In that case, they will
                // not get to return anything."
            }
            1 => {
                // CR 614.6: route through the pipeline so destination redirects
                // fire. A single applicable redirect never prompts; a CR 616.1
                // ordering choice (two simultaneous redirects) is parked by
                // `move_object` itself — bail and let the replacement-choice
                // resume path deliver the paused move.
                let req = ZoneMoveRequest::effect(matching[0], destination, ability.source_id);
                if let ZoneMoveResult::NeedsChoice(_) | ZoneMoveResult::NeedsAuraAttachmentChoice =
                    zone_pipeline::move_object(state, req, events)
                {
                    return Ok(());
                }
            }
            _ => {
                // CR 608.2d: surface the card selection scoped to the chosen
                // opponent — `player` is the selecting player, NOT the caster.
                // `EffectKind::ChangeZone` routes through the existing
                // `EffectZoneChoice` intake (`engine_resolution_choices.rs`)
                // which honors `destination` for the graveyard → hand move.
                state.set_waiting_for(WaitingFor::EffectZoneChoice {
                    prior_choices: Default::default(),
                    performed_by: None,
                    player: selecting_player,
                    cards: matching,
                    count: 1,
                    min_count: 1,
                    up_to: false,
                    source_id: ability.source_id,
                    effect_kind: EffectKind::ChangeZone,
                    zone: Zone::Graveyard,
                    destination: Some(destination),
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enter_transformed: false,
                    enters_under_player: None,
                    enters_attacking: false,
                    owner_library: false,
                    track_exiled_by_source: false,
                    face_down_in_exile: crate::types::ability::ExileConcealment::Public,
                    // CR 708.2a: bounce returns cards face up; no face-down entry.
                    face_down_profile: None,
                    with_entry_effect: None,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    count_param: 0,
                    library_position: None,
                    library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
                    mass_library_order: None,
                    is_cost_payment: false,
                    enters_modified_if: None,
                    duration: None,
                    privacy_zones: None,
                });
                return Ok(());
            }
        }

        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 400.3: each returned object goes to its owner's corresponding zone. All
    // targets are handed to the zone-change pipeline as one batch. Battlefield is
    // the usual origin; graveyard covers LTB self-return triggers (Rancor class).
    // CR 112.1 also lets return-to-hand effects move targeted spell objects off
    // the stack; activated and triggered ability stack entries are not cards and
    // are intentionally excluded here.
    //
    // CR 614.6 + CR 903.9b: each move is proposed separately, so a replacement
    // can redirect it (for example a commander's owner choosing the command zone
    // over their hand). A choice on one target parks the batch, and the remaining
    // targets are delivered after the answer. The moves of ONE node's targets to
    // a hand are not approved as a group (`zone_pipeline::staged_batch_admission`),
    // so choices are asked in target order and earlier targets have already moved
    // by then. A list of separately announced targets is normally joined and
    // approved as a group before it reaches this resolver
    // (`prepare_joined_return_run`). A batch that pauses returns before
    // `EffectResolved`.
    let reqs = return_requests(state, ability.source_id, targets, destination);

    if !reqs.is_empty() {
        match zone_pipeline::move_objects_simultaneously(state, reqs, events) {
            SimultaneousMoveResult::Done => {}
            SimultaneousMoveResult::NeedsChoice(owner) => {
                // CR 608.2c + CR 616.1: The paused batch drains the events of
                // targets already moved, so the producer's "this way" outcome
                // must be published from the settled member records once every
                // target has finished, before the following instruction reads it.
                zone_pipeline::defer_completion_on_paused_move(
                    state,
                    PausedMoveOwner::Batch(owner),
                    BatchCompletion::PublishPausedZoneResult {
                        publication: if super::resolution_next_needs_tracked_set(state, ability) {
                            PausedZonePublication::TrackedSet {
                                effect_kind: EffectKind::from(&ability.effect),
                                destination,
                            }
                        } else {
                            PausedZonePublication::LedgerOnly { destination }
                        },
                        settled_records: None,
                    },
                );
                return Ok(());
            }
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 101.4 + CR 608.2d: whether a `player_scope` fan-out of `ability` is an
/// untargeted battlefield return ("each player returns a permanent they control
/// to its owner's hand") whose per-player choices must all be made before any
/// chosen permanent moves.
///
/// Only the bare instruction is collected. A per-player rider the generic
/// fan-out evaluates for each seat — an unless-cost ("… unless they pay 2
/// life", CR 118.12a), an optional or "may" grant (CR 608.2d), a repeat, a
/// condition or its "otherwise" branch (CR 608.2c), or a published return result — keeps the generic per-seat route, which owns
/// those prompts.
pub(super) fn should_collect_player_scope_choices(ability: &ResolvedAbility) -> bool {
    matches!(
        &ability.effect,
        Effect::Bounce {
            target,
            selection: BounceSelection::AtResolution,
            ..
        } if !filter_targets_zone(target, Zone::Graveyard)
    ) && ability.sub_ability.is_none()
        && ability.else_ability.is_none()
        && ability.unless_pay.is_none()
        && !ability.optional
        && ability.optional_for.is_none()
        && ability.optional_player.is_none()
        && ability.condition.is_none()
        && ability.repeat_for.is_none()
        && ability.repeat_until.is_none()
        && ability.declares_return_result.is_none()
}

enum ScopedBounceStep {
    Noop,
    Auto(ObjectId),
    Prompt {
        player: PlayerId,
        cards: Vec<ObjectId>,
    },
}

pub(crate) enum PendingPlayerScopeBounceOutcome {
    WaitingForNextChoice,
    /// A CR 616.1 replacement choice parked the batch; the replacement-choice
    /// resume path finishes it and then drains the continuation.
    PausedForReplacement,
    Completed {
        events_before: usize,
        events_after: usize,
    },
}

fn scoped_bounce_step(
    state: &GameState,
    template: &ResolvedAbility,
    original_controller: PlayerId,
    seat: PlayerId,
) -> ScopedBounceStep {
    let scoped = super::bind_scoped_seat(template, original_controller, seat);
    let Effect::Bounce { target, .. } = &scoped.effect else {
        return ScopedBounceStep::Noop;
    };
    let mut pool = untargeted_battlefield_pool(state, &scoped, target);
    match pool.len() {
        // CR 608.2d: an empty pool leaves this player with nothing to choose.
        0 => ScopedBounceStep::Noop,
        1 => ScopedBounceStep::Auto(pool.remove(0)),
        _ => ScopedBounceStep::Prompt {
            player: seat,
            cards: pool,
        },
    }
}

/// CR 400.7: pin a chosen permanent to the object it is now, with its chooser.
pub(super) fn selection_for(
    state: &GameState,
    chooser: PlayerId,
    id: ObjectId,
) -> Option<(PlayerId, ObjectIncarnationRef)> {
    state
        .objects
        .get(&id)
        .map(|object| (chooser, ObjectIncarnationRef::from_object(object)))
}

/// CR 400.7: the chosen permanent is still that object on the battlefield.
fn selection_is_on_battlefield(state: &GameState, pin: &ObjectIncarnationRef) -> bool {
    pin.is_current(state)
        && state
            .objects
            .get(&pin.object_id)
            .is_some_and(|object| object.zone == Zone::Battlefield)
}

fn set_scoped_bounce_waiting_for(
    state: &mut GameState,
    template: &ResolvedAbility,
    player: PlayerId,
    cards: Vec<ObjectId>,
) {
    let destination = match &template.effect {
        Effect::Bounce { destination, .. } => destination.unwrap_or(Zone::Hand),
        _ => Zone::Hand,
    };
    // "a permanent": exactly one when anything is eligible; an emptied pool
    // (a departure took everything, CR 800.4a) admits only the empty answer.
    let count = cards.len().min(1);
    state.set_waiting_for(WaitingFor::EffectZoneChoice {
        prior_choices: Default::default(),
        player,
        cards,
        count,
        min_count: count,
        up_to: false,
        source_id: template.source_id,
        effect_kind: EffectKind::Bounce,
        zone: Zone::Battlefield,
        destination: Some(destination),
        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
        enter_transformed: false,
        enters_under_player: None,
        enters_attacking: false,
        owner_library: false,
        track_exiled_by_source: false,
        face_down_in_exile: crate::types::ability::ExileConcealment::Public,
        // CR 400.7: a returned permanent is a new object; it enters no face-down profile.
        face_down_profile: None,
        with_entry_effect: None,
        enter_with_counters: vec![],
        conditional_enter_with_counters: vec![],
        count_param: 0,
        library_position: None,
        library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
        mass_library_order: None,
        is_cost_payment: false,
        enters_modified_if: None,
        duration: None,
        performed_by: None,
        privacy_zones: None,
    });
}

/// CR 101.4: deliver every announced return as ONE simultaneous batch through
/// the zone-change pipeline (CR 614.6 redirects fire; CR 603.10a co-departure).
/// CR 400.7: a pick that left the battlefield since it was chosen is a new
/// object; it is not moved from wherever it is now.
fn deliver_scoped_bounces(
    state: &mut GameState,
    template: &ResolvedAbility,
    selections: Vec<(PlayerId, ObjectIncarnationRef)>,
    events: &mut Vec<GameEvent>,
) -> PendingPlayerScopeBounceOutcome {
    let destination = match &template.effect {
        Effect::Bounce { destination, .. } => destination.unwrap_or(Zone::Hand),
        _ => Zone::Hand,
    };
    let events_before = events.len();
    let reqs: Vec<ZoneMoveRequest> = selections
        .into_iter()
        .filter(|(_, pin)| selection_is_on_battlefield(state, pin))
        .map(|(_, pin)| ZoneMoveRequest::effect(pin.object_id, destination, template.source_id))
        .collect();
    state.last_effect_count = Some(reqs.len() as i32);
    if !reqs.is_empty() {
        if let BatchMoveResult::NeedsChoice =
            zone_pipeline::move_objects_simultaneously_then(state, reqs, None, events)
        {
            return PendingPlayerScopeBounceOutcome::PausedForReplacement;
        }
    }
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&template.effect),
        source_id: template.source_id,
        subject: None,
    });
    PendingPlayerScopeBounceOutcome::Completed {
        events_before,
        events_after: events.len(),
    }
}

/// CR 101.4: walk `players` in APNAP order, collecting each one's return choice
/// without moving anything. Parks on the first multi-candidate pool; otherwise
/// delivers the batch.
fn collect_scoped_bounce_choices(
    state: &mut GameState,
    template: &ResolvedAbility,
    original_controller: PlayerId,
    mut remaining: Vec<PlayerId>,
    mut selections: Vec<(PlayerId, ObjectIncarnationRef)>,
    events: &mut Vec<GameEvent>,
) -> PendingPlayerScopeBounceOutcome {
    while !remaining.is_empty() {
        let seat = remaining.remove(0);
        match scoped_bounce_step(state, template, original_controller, seat) {
            ScopedBounceStep::Noop => {}
            ScopedBounceStep::Auto(id) => selections.extend(selection_for(state, seat, id)),
            ScopedBounceStep::Prompt { player, cards } => {
                state.pending_player_scope_choice = Some(PendingPlayerScopeChoice {
                    ability: Box::new(template.clone()),
                    remaining_players: remaining,
                    selections,
                    announced_discarders: Default::default(),
                });
                set_scoped_bounce_waiting_for(state, template, player, cards);
                return PendingPlayerScopeBounceOutcome::WaitingForNextChoice;
            }
        }
    }
    deliver_scoped_bounces(state, template, selections, events)
}

/// Entry from the `player_scope` fan-out for an untargeted scoped return.
pub(super) fn start_player_scope_choices(
    state: &mut GameState,
    template: &ResolvedAbility,
    original_controller: PlayerId,
    matching_players: &[PlayerId],
    after_scope: Option<Box<ResolvedAbility>>,
    events: &mut Vec<GameEvent>,
    depth: u32,
) -> Result<super::ResolutionProgress, EffectError> {
    match collect_scoped_bounce_choices(
        state,
        template,
        original_controller,
        matching_players.to_vec(),
        Vec::new(),
        events,
    ) {
        // The unscoped tail runs once, after the whole simultaneous return.
        PendingPlayerScopeBounceOutcome::Completed { .. } => match after_scope {
            Some(after_scope) => {
                super::resolve_ability_chain_step(state, &after_scope, events, depth + 1)
            }
            None => Ok(super::ResolutionProgress::Complete),
        },
        // A prompt or replacement pause resumes the tail through the
        // continuation queue once the batch has been delivered.
        PendingPlayerScopeBounceOutcome::WaitingForNextChoice
        | PendingPlayerScopeBounceOutcome::PausedForReplacement => {
            super::append_to_pending_continuation(state, after_scope);
            Ok(super::ResolutionProgress::Waiting)
        }
    }
}

/// CR 101.4: record `chooser`'s answer and continue the APNAP walk.
pub(crate) fn advance_pending_player_scope_bounce_choice(
    state: &mut GameState,
    chooser: PlayerId,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> PendingPlayerScopeBounceOutcome {
    let Some(mut pending) = state.pending_player_scope_choice.take() else {
        return PendingPlayerScopeBounceOutcome::WaitingForNextChoice;
    };
    let answered: Vec<_> = chosen
        .iter()
        .filter_map(|id| selection_for(state, chooser, *id))
        .collect();
    pending.selections.extend(answered);
    let original_controller = pending.ability.controller;
    collect_scoped_bounce_choices(
        state,
        &pending.ability,
        original_controller,
        pending.remaining_players,
        pending.selections,
        events,
    )
}

/// What a departure did to an open player-scope return
/// (`reconcile_player_scope_bounce`).
pub(crate) enum PlayerScopeBounceReconciliation {
    /// No carrier, or its open prompt still stands for a living player with the
    /// same choices, or the carrier was only pruned.
    Unchanged,
    /// The current chooser's prompt was republished over what they control now.
    Prompted(PlayerId),
    /// The current chooser's prompt was republished with the only answer it
    /// admits; answering it with `cards` continues the instruction.
    Settle {
        chooser: PlayerId,
        cards: Vec<ObjectId>,
    },
    /// The carrier binds no open prompt and its acting player left; nothing
    /// can continue it, so it is dropped without completion.
    Retired,
}

/// CR 800.4a + CR 101.4: prune a return carrier to the players and picks still
/// in the game. A departed player makes no further choice and returns nothing;
/// a pick that left the battlefield (with its departed owner, CR 800.4a) is a
/// new object the instruction no longer finds (CR 400.7).
fn prune_player_scope_bounce_carrier(state: &GameState, pending: &mut PendingPlayerScopeChoice) {
    pending
        .remaining_players
        .retain(|player| crate::game::players::is_alive(state, *player));
    pending.selections.retain(|(chooser, pin)| {
        crate::game::players::is_alive(state, *chooser) && selection_is_on_battlefield(state, pin)
    });
}

/// CR 800.4a + CR 101.4 + CR 608.2m: reconcile an open player-scope return with
/// the players and objects still in the game after a departure. The only
/// departure authority for the carrier and its prompt: departed players and
/// picks that left are pruned, and the current chooser's prompt is re-derived
/// through `scoped_bounce_step` and continued, settled or republished. A
/// departed current chooser's part does nothing, and the instruction continues
/// for the players still in the game.
pub(crate) fn reconcile_player_scope_bounce(
    state: &mut GameState,
) -> PlayerScopeBounceReconciliation {
    // The carrier is shared with player-scope discards; only a return carrier
    // is this reconciler's to prune (its picks are on the battlefield, a
    // discard's are in hand).
    let Some(mut pending) = state
        .pending_player_scope_choice
        .take_if(|pending| matches!(pending.ability.effect, Effect::Bounce { .. }))
    else {
        return PlayerScopeBounceReconciliation::Unchanged;
    };
    let source_id = pending.ability.source_id;
    let open = match &state.waiting_for {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            source_id: prompt_source,
            effect_kind: EffectKind::Bounce,
            is_cost_payment: false,
            ..
        } if *prompt_source == source_id => Some((*player, cards.clone())),
        _ => None,
    };
    prune_player_scope_bounce_carrier(state, &mut pending);
    let Some((chooser, open_cards)) = open else {
        let actor_departed = state
            .waiting_for
            .acting_player()
            .is_some_and(|player| !crate::game::players::is_alive(state, player));
        if actor_departed {
            return PlayerScopeBounceReconciliation::Retired;
        }
        state.pending_player_scope_choice = Some(pending);
        return PlayerScopeBounceReconciliation::Unchanged;
    };

    let template = (*pending.ability).clone();
    state.pending_player_scope_choice = Some(pending);
    if !crate::game::players::is_alive(state, chooser) {
        // CR 800.4a: a player who has left the game makes no choice.
        set_scoped_bounce_waiting_for(state, &template, chooser, vec![]);
        return PlayerScopeBounceReconciliation::Settle {
            chooser,
            cards: vec![],
        };
    }
    // CR 101.4: the chooser who has not yet chosen chooses among what they
    // control now; `scoped_bounce_step` is the single authority for that pool.
    match scoped_bounce_step(state, &template, template.controller, chooser) {
        ScopedBounceStep::Noop => {
            set_scoped_bounce_waiting_for(state, &template, chooser, vec![]);
            PlayerScopeBounceReconciliation::Settle {
                chooser,
                cards: vec![],
            }
        }
        ScopedBounceStep::Auto(id) => {
            set_scoped_bounce_waiting_for(state, &template, chooser, vec![id]);
            PlayerScopeBounceReconciliation::Settle {
                chooser,
                cards: vec![id],
            }
        }
        ScopedBounceStep::Prompt { cards, .. } if cards == open_cards => {
            PlayerScopeBounceReconciliation::Unchanged
        }
        ScopedBounceStep::Prompt { player, cards } => {
            set_scoped_bounce_waiting_for(state, &template, player, cards);
            PlayerScopeBounceReconciliation::Prompted(player)
        }
    }
}

/// CR 400.7: Mass-bounce — return every battlefield permanent
/// matching the filter to its owner's hand (default) or to the destination
/// zone if `Effect::BounceAll.destination` is set.
///
/// Mirrors `destroy::resolve_all` in shape: collect matching object IDs from
/// the battlefield via `crate::game::filter::matches_target_filter`, then move
/// each to the destination zone through the zone-change pipeline
/// (`zone_pipeline::move_objects_simultaneously`) so destination redirects fire.
///
/// CR 114.5: Emblems are not on the battlefield (they live in the command
/// zone), so the battlefield scan naturally excludes them — no extra guard
/// needed beyond the existing filter pipeline.
pub fn resolve_all(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (target_filter, destination, count_expr) = match &ability.effect {
        Effect::BounceAll {
            target,
            destination,
            count,
        } => (
            target.clone(),
            destination.unwrap_or(Zone::Hand),
            count.as_ref(),
        ),
        _ => (TargetFilter::None, Zone::Hand, None),
    };

    // A `TargetFilter::None` lands here when the parser
    // didn't supply a class filter. Default to "all creatures" — the
    // historically dominant mass-bounce shape — to match `destroy::resolve_all`.
    let effective_filter = if matches!(target_filter, TargetFilter::None) {
        TargetFilter::Typed(TypedFilter {
            type_filters: vec![crate::types::ability::TypeFilter::Creature],
            controller: None,
            properties: vec![],
        })
    } else {
        crate::game::effects::resolved_object_filter(state, ability, &target_filter)
    };
    let scoped_ability;
    let ability = if filter_uses_scoped_player(&effective_filter) && ability.scoped_player.is_none()
    {
        if let Some(player) = ability.targets.iter().find_map(|target| match target {
            TargetRef::Player(player) => Some(*player),
            TargetRef::Object(_) => None,
        }) {
            scoped_ability = {
                let mut scoped = ability.clone();
                scoped.set_scoped_player_recursive(player);
                scoped
            };
            &scoped_ability
        } else {
            ability
        }
    } else {
        ability
    };

    // CR 107.3a + CR 601.2b: Filter evaluation runs in the ability's
    // resolution context (controller, target slots already filled).
    let ctx = crate::game::filter::FilterContext::from_ability(ability);
    let matching: Vec<_> = if ability.reads_chosen_group.is_some() {
        ability
            .targets
            .iter()
            .enumerate()
            .filter_map(|(position, target)| match target {
                TargetRef::Object(id)
                    if state.battlefield.contains(id)
                        && ability.target_pin_is_current(*id, state)
                        && ability.target_occurrence_is_current(position, state)
                        && crate::game::filter::matches_target_filter(
                            state,
                            *id,
                            &effective_filter,
                            &ctx,
                        ) =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .collect()
    } else {
        state
            .battlefield
            .iter()
            .filter(|id| {
                crate::game::filter::matches_target_filter(state, **id, &effective_filter, &ctx)
            })
            .copied()
            .collect()
    };

    if let Some(count_expr) = count_expr {
        let count = crate::game::quantity::resolve_quantity_with_targets(state, count_expr, ability)
            .max(0) as usize;
        if count == 0 {
            state.last_effect_count = Some(0);
            if let Some(crate::types::ability::InstructionResultDeclaration::ZoneChanges(
                result_id,
            )) = ability.declares_return_result
            {
                let occurrence = state.active_return_result_occurrence.ok_or_else(|| {
                    EffectError::MissingParam("return result occurrence".to_string())
                })?;
                super::publish_return_result(state, occurrence, result_id, Vec::new())?;
            }
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(());
        }

        if matching.len() > count {
            state.set_waiting_for(crate::types::game_state::WaitingFor::EffectZoneChoice {
                prior_choices: Default::default(),
                performed_by: None,
                player: ability.controller,
                cards: matching,
                count,
                min_count: count,
                up_to: false,
                source_id: ability.source_id,
                effect_kind: EffectKind::BounceAll,
                zone: Zone::Battlefield,
                destination: Some(destination),
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enter_transformed: false,
                enters_under_player: None,
                enters_attacking: false,
                owner_library: false,
                track_exiled_by_source: false,
                face_down_in_exile: crate::types::ability::ExileConcealment::Public,
                // CR 708.2a: bounce returns cards face up; no face-down entry.
                face_down_profile: None,
                with_entry_effect: None,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                count_param: 0,
                library_position: None,
                library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
                mass_library_order: None,
                is_cost_payment: false,
                enters_modified_if: None,
                duration: None,
                privacy_zones: None,
            });
            return Ok(());
        }
    }

    // CR 400.3 + CR 400.7 + CR 614.6: Route each matching permanent through the
    // zone-change pipeline (the shared `move_objects_simultaneously` batch
    // entry), not a raw `zones::move_to_zone`. The raw move never proposed a
    // per-object ZoneChange, so `Moved` redirects watching the bounce
    // destination ("if a creature would be returned to a hand, ..." /
    // "would leave the battlefield, ..." class) silently never fired
    // (PLAN §8 Risk #4). The previous justification — "mass-bounce events are
    // not destruction events (CR 614.6 doesn't apply here)" — was wrong by
    // citation: CR 614.6 governs replacement semantics generally and CR 614.1
    // replacements watch zone-change *events*, not only destruction. The batch
    // entry proposes each inner ZoneChange and consults those replacements
    // before delivery, then stamps CR 603.10a co-departure over the subset that
    // actually left the battlefield.
    //
    // CR 616.1: two simultaneous destination-redirects on one bounced permanent
    // surface an ordering choice. `move_objects_simultaneously` parks it and the
    // undelivered tail in the active `BatchDelivery` frame; the
    // replacement-choice resume path drains it. A single applicable redirect
    // never prompts (the realistic path), so the common mass bounce never
    // pauses. `state.last_effect_count` is set up front from the matched pool so
    // it is correct even if the batch pauses mid-delivery.
    state.last_effect_count = Some(matching.len() as i32);
    let reqs: Vec<ZoneMoveRequest> = matching
        .iter()
        .map(|&obj_id| ZoneMoveRequest::effect(obj_id, destination, ability.source_id))
        .collect();
    let completion =
        if let Some(crate::types::ability::InstructionResultDeclaration::ZoneChanges(result_id)) =
            ability.declares_return_result
        {
            Some(
                crate::types::game_state::BatchCompletion::RecordInstructionZoneResult {
                    occurrence_id: state.active_return_result_occurrence.ok_or_else(|| {
                        EffectError::MissingParam("return result occurrence".to_string())
                    })?,
                    result_id,
                    settled_records: None,
                },
            )
        } else {
            None
        };
    if let BatchMoveResult::NeedsChoice =
        zone_pipeline::move_objects_simultaneously_then(state, reqs, completion, events)
    {
        // CR 616.1: a redirect ordering choice paused mid-batch; the prompt is
        // parked and the tail stashed. Bail before `EffectResolved` so it is not
        // emitted over the parked prompt; the resume path finishes the batch.
        return Ok(());
    }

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
    use crate::game::effects::change_zone;
    use crate::game::object_reads::Reader;
    use crate::game::zones::create_object;
    use crate::types::card_type::CoreType;
    use crate::types::game_state::{CastingVariant, StackEntry};
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;

    fn scoped_return_template() -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Typed(crate::types::ability::TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Permanent],
                    controller: Some(ControllerRef::ScopedPlayer),
                    properties: vec![],
                }),
                destination: None,
                selection: BounceSelection::AtResolution,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    /// CR 101.4: the bare "each player returns a permanent they control" is the
    /// collector's whole domain; any per-seat gate keeps the generic route that
    /// owns it (CR 118.12a unless-cost, CR 608.2d optional, CR 608.2c condition
    /// and "otherwise" branch). Positive control first, then one negative per
    /// modifier so no admitted form can lose its gate.
    #[test]
    fn scoped_return_collector_admits_only_the_bare_mandatory_instruction() {
        use crate::types::ability::{
            AbilityCondition, AbilityCost, OpponentMayScope, QuantityExpr, RepeatContinuation,
            ReturnResultId, UnlessPayModifier,
        };

        assert!(should_collect_player_scope_choices(
            &scoped_return_template()
        ));

        type Gate = Box<dyn Fn(&mut ResolvedAbility)>;
        let gated: Vec<(&str, Gate)> = vec![
            (
                "unless_pay",
                Box::new(|a| {
                    a.unless_pay = Some(UnlessPayModifier {
                        kind: Default::default(),
                        cost: AbilityCost::PayLife {
                            amount: QuantityExpr::Fixed { value: 2 },
                        },
                        payer: TargetFilter::Controller,
                    })
                }),
            ),
            ("optional", Box::new(|a| a.optional = true)),
            (
                "optional_for",
                Box::new(|a| a.optional_for = Some(OpponentMayScope::AnyOpponent)),
            ),
            (
                "optional_player",
                Box::new(|a| a.optional_player = Some(TargetFilter::Controller)),
            ),
            (
                "condition",
                Box::new(|a| {
                    a.condition = Some(AbilityCondition::TriggerEventTargetDamagedBySourceThisTurn)
                }),
            ),
            (
                "else_ability",
                Box::new(|a| {
                    a.else_ability = Some(Box::new(scoped_return_template()));
                }),
            ),
            (
                "sub_ability",
                Box::new(|a| {
                    a.sub_ability = Some(Box::new(scoped_return_template()));
                }),
            ),
            (
                "repeat_for",
                Box::new(|a| a.repeat_for = Some(QuantityExpr::Fixed { value: 2 })),
            ),
            (
                "repeat_until",
                Box::new(|a| a.repeat_until = Some(RepeatContinuation::ControllerChoice)),
            ),
            (
                "declares_return_result",
                Box::new(|a| {
                    a.declares_return_result = Some(
                        crate::types::ability::InstructionResultDeclaration::ZoneChanges(
                            ReturnResultId(1),
                        ),
                    )
                }),
            ),
        ];
        for (modifier, apply) in gated {
            let mut ability = scoped_return_template();
            apply(&mut ability);
            assert!(
                !should_collect_player_scope_choices(&ability),
                "a `{modifier}` template must keep the generic per-seat route"
            );
        }
    }

    /// CR 608.2f + CR 101.4: which lists of single returns are joined, and what their
    /// moves carry. The two printed lists are Rise ("Return target creature card from a
    /// graveyard and target creature on the battlefield …") and Aether Tradewinds. The
    /// other lists are synthetic: each refused row is one change to a printed list, and
    /// most of the changed shapes have no printed card (Echoing Truth has the mass
    /// second slot).
    #[test]
    fn joined_return_run_admits_only_plain_announced_slots() {
        use crate::game::ability_utils::build_resolved_from_def_with_targets;
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::{
            AbilityCondition, AbilityCost, AbilityKind, ChosenGroupId, Duration,
            InstructionResultDeclaration, InstructionResultRead, OpponentMayScope, PlayerFilter,
            QuantityExpr, RepeatContinuation, ReturnResultId, SharedQuality, SharedQualityRelation,
            UnlessPayModifier,
        };

        const RISE: &str = "Return target creature card from a graveyard and target creature on the battlefield to their owners' hands.";
        const AETHER_TRADEWINDS: &str = "Return target permanent you control and target permanent you don't control to their owners' hands.";
        const CONTROLLER: PlayerId = PlayerId(0);

        fn sub(head: &mut ResolvedAbility) -> &mut ResolvedAbility {
            head.sub_ability.as_deref_mut().expect("the second slot")
        }
        fn aim(slot: &mut ResolvedAbility, objects: &[ObjectId]) {
            slot.replace_target_occurrences(
                objects
                    .iter()
                    .map(|&id| (TargetRef::Object(id), None))
                    .collect(),
            );
        }

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            CONTROLLER,
            "Source".to_string(),
            Zone::Battlefield,
        );
        let card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Graveyard,
        );
        let creature = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Walking Corpse".to_string(),
            Zone::Battlefield,
        );
        let list = |text: &str, first: ObjectId, second: ObjectId| {
            let def = parse_effect_chain(text, AbilityKind::Spell);
            let mut head = build_resolved_from_def_with_targets(&def, source, CONTROLLER, vec![]);
            aim(&mut head, &[first]);
            aim(sub(&mut head), &[second]);
            assert_eq!(
                sub(&mut head).instruction_join,
                Some(InstructionJoin::ListSlot),
                "reach-guard: {text}"
            );
            head
        };
        let rise = || list(RISE, card, creature);
        let joined = |head: &ResolvedAbility| {
            prepare_joined_return_run(&state, head).map(|run| {
                for request in &run.requests {
                    assert_eq!(request.to, Zone::Hand);
                    assert_eq!(request.mods.performed_by, Some(CONTROLLER));
                }
                run.requests
                    .iter()
                    .map(|request| request.object_id)
                    .collect::<Vec<_>>()
            })
        };

        // Admitted: ChangeZone + Bounce, Bounce + Bounce, Bounce + ChangeZone, and a
        // slot that names the source ("return this creature and target creature").
        assert!(matches!(rise().effect, Effect::ChangeZone { .. }));
        assert_eq!(joined(&rise()), Some(vec![card, creature]));
        let tradewinds = list(AETHER_TRADEWINDS, source, creature);
        assert!(matches!(tradewinds.effect, Effect::Bounce { .. }));
        assert_eq!(joined(&tradewinds), Some(vec![source, creature]));
        let mut reversed = rise();
        let mut second = reversed.sub_ability.take().expect("the second slot");
        std::mem::swap(&mut reversed.effect, &mut second.effect);
        reversed.sub_ability = Some(second);
        aim(&mut reversed, &[creature]);
        aim(sub(&mut reversed), &[card]);
        assert_eq!(joined(&reversed), Some(vec![creature, card]));
        let mut self_and_target = list(AETHER_TRADEWINDS, source, creature);
        self_and_target.effect = Effect::Bounce {
            target: TargetFilter::SelfRef,
            destination: None,
            selection: BounceSelection::Targeted,
        };
        aim(&mut self_and_target, &[]);
        assert_eq!(joined(&self_and_target), Some(vec![source, creature]));

        // The head's own condition was settled before dispatch.
        let mut conditional_head = rise();
        conditional_head.condition =
            Some(AbilityCondition::TriggerEventTargetDamagedBySourceThisTurn);
        assert_eq!(joined(&conditional_head), Some(vec![card, creature]));

        // Refused on either slot.
        type Change = Box<dyn Fn(&mut ResolvedAbility)>;
        let slot_changes: Vec<(&str, Change)> = vec![
            ("optional", Box::new(|a| a.optional = true)),
            (
                "optional_for",
                Box::new(|a| a.optional_for = Some(OpponentMayScope::AnyOpponent)),
            ),
            (
                "optional_player",
                Box::new(|a| a.optional_player = Some(TargetFilter::Controller)),
            ),
            (
                "unless_pay",
                Box::new(|a| {
                    a.unless_pay = Some(UnlessPayModifier {
                        kind: Default::default(),
                        cost: AbilityCost::PayLife {
                            amount: QuantityExpr::Fixed { value: 2 },
                        },
                        payer: TargetFilter::Controller,
                    })
                }),
            ),
            (
                "repeat_for",
                Box::new(|a| a.repeat_for = Some(QuantityExpr::Fixed { value: 2 })),
            ),
            (
                "repeat_until",
                Box::new(|a| a.repeat_until = Some(RepeatContinuation::ControllerChoice)),
            ),
            (
                "player_scope",
                Box::new(|a| a.player_scope = Some(PlayerFilter::Opponent)),
            ),
            ("forward_result", Box::new(|a| a.forward_result = true)),
            (
                "modal_instruction_ordinal",
                Box::new(|a| a.modal_instruction_ordinal = Some(0)),
            ),
            (
                "reads_chosen_group",
                Box::new(|a| a.reads_chosen_group = Some(ChosenGroupId(1))),
            ),
            (
                "declares_chosen_group",
                Box::new(|a| a.declares_chosen_group = Some(ChosenGroupId(1))),
            ),
            (
                "duration",
                Box::new(|a| a.duration = Some(Duration::UntilEndOfTurn)),
            ),
            (
                "else_ability",
                Box::new(|a| a.else_ability = Some(Box::new(scoped_return_template()))),
            ),
            (
                "declares_return_result",
                Box::new(|a| {
                    a.declares_return_result =
                        Some(InstructionResultDeclaration::ZoneChanges(ReturnResultId(1)))
                }),
            ),
            (
                "reads_return_result",
                Box::new(|a| {
                    a.reads_return_result = Some((ReturnResultId(1), InstructionResultRead::Amount))
                }),
            ),
            (
                "target_choice_timing",
                Box::new(|a| a.target_choice_timing = TargetChoiceTiming::Resolution),
            ),
            (
                "another destination",
                Box::new(|a| {
                    a.effect = Effect::Bounce {
                        target: TargetFilter::Typed(TypedFilter::creature()),
                        destination: Some(Zone::Library),
                        selection: BounceSelection::Targeted,
                    }
                }),
            ),
            (
                "a choice at resolution",
                Box::new(|a| {
                    a.effect = Effect::Bounce {
                        target: TargetFilter::Typed(TypedFilter::creature()),
                        destination: None,
                        selection: BounceSelection::AtResolution,
                    }
                }),
            ),
            (
                "a mass return",
                Box::new(|a| {
                    a.effect = Effect::BounceAll {
                        target: TargetFilter::Typed(TypedFilter::creature()),
                        destination: None,
                        count: None,
                    }
                }),
            ),
            (
                "a referent that was not announced",
                Box::new(|a| {
                    a.effect = Effect::Bounce {
                        target: TargetFilter::ParentTarget,
                        destination: None,
                        selection: BounceSelection::Targeted,
                    }
                }),
            ),
        ];
        for (change, apply) in &slot_changes {
            let mut head = rise();
            apply(&mut head);
            assert_eq!(joined(&head), None, "first slot: {change}");
            let mut head = rise();
            apply(sub(&mut head));
            assert_eq!(joined(&head), None, "second slot: {change}");
        }

        // Refused for the list as a whole.
        let run_changes: Vec<(&str, Change)> = vec![
            (
                "a condition on the second slot",
                Box::new(|a| {
                    sub(a).condition =
                        Some(AbilityCondition::TriggerEventTargetDamagedBySourceThisTurn)
                }),
            ),
            (
                "another source",
                Box::new(move |a| sub(a).source_id = creature),
            ),
            (
                "another controller",
                Box::new(|a| sub(a).controller = PlayerId(1)),
            ),
            (
                "a head that is itself a further slot",
                Box::new(|a| a.instruction_join = Some(InstructionJoin::ListSlot)),
            ),
            ("one legal target left", Box::new(|a| aim(sub(a), &[]))),
            (
                "one object named twice",
                Box::new(move |a| aim(sub(a), &[card])),
            ),
        ];
        for (change, apply) in &run_changes {
            let mut head = rise();
            apply(&mut head);
            assert_eq!(joined(&head), None, "{change}");
        }

        // CR 608.2c: an ordinary tail follows the list; an "instead" tail refuses it.
        let mut with_tail = rise();
        sub(&mut with_tail).sub_ability = Some(Box::new(scoped_return_template()));
        let run = prepare_joined_return_run(&state, &with_tail).expect("an ordinary tail");
        assert!(run.tail_anchor.sub_ability.is_some());
        assert!(run.tail_anchor.effect == sub(&mut with_tail).effect);
        sub(sub(&mut with_tail)).condition = Some(AbilityCondition::AdditionalCostPaidInstead);
        assert_eq!(joined(&with_tail), None, "an \"instead\" tail");

        // CR 608.2b: two targets of one slot that must (not) share a name.
        for (relation, expected) in [
            (
                SharedQualityRelation::DoesNotShare,
                Some(vec![source, creature, card]),
            ),
            (SharedQualityRelation::Shares, None),
        ] {
            let mut head = list(AETHER_TRADEWINDS, source, card);
            head.effect = Effect::Bounce {
                target: TargetFilter::Typed(TypedFilter {
                    properties: vec![FilterProp::SharesQuality {
                        quality: SharedQuality::Name,
                        reference: None,
                        relation,
                    }],
                    ..TypedFilter::permanent()
                }),
                destination: None,
                selection: BounceSelection::Targeted,
            };
            aim(&mut head, &[source, creature]);
            assert_eq!(joined(&head), expected, "{relation:?}");
        }

        // CR 903.9c: a merged permanent is joined unless one of its cards, here the one
        // underneath, is a commander in a game with a command zone.
        for (command_zone, commander, joins) in [
            (true, false, true),
            (true, true, false),
            (false, true, true),
        ] {
            let mut state = state.clone();
            state.format_config.command_zone = command_zone;
            let underneath = create_object(
                &mut state,
                CardId(4),
                PlayerId(1),
                "Gemrazer".to_string(),
                Zone::Battlefield,
            );
            crate::game::zones::absorb_component(&mut state, underneath, Some(Zone::Battlefield));
            state
                .objects
                .get_mut(&underneath)
                .expect("the component exists")
                .is_commander = commander;
            state
                .objects
                .get_mut(&creature)
                .expect("the merged permanent exists")
                .merged_components = vec![creature, underneath];
            assert_eq!(
                prepare_joined_return_run(&state, &rise()).is_some(),
                joins,
                "command zone: {command_zone}, commander: {commander}"
            );
        }

        // CR 702.34a: a spell cast with flashback is exiled instead of returned.
        for (casting_variant, joins) in [
            (CastingVariant::Normal, true),
            (CastingVariant::Flashback, false),
        ] {
            let mut state = state.clone();
            let spell = create_object(
                &mut state,
                CardId(4),
                PlayerId(1),
                "Spell".to_string(),
                Zone::Stack,
            );
            state.stack.push_back(StackEntry {
                id: spell,
                source_id: spell,
                controller: PlayerId(1),
                kind: StackEntryKind::Spell {
                    card_id: CardId(4),
                    ability: None,
                    casting_variant,
                    actual_mana_spent: 0,
                },
            });
            let head = list(AETHER_TRADEWINDS, source, spell);
            assert_eq!(
                prepare_joined_return_run(&state, &head).is_some(),
                joins,
                "{casting_variant:?}"
            );
        }
    }

    #[test]
    fn test_bounce_moves_permanent_to_hand() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Any,
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.battlefield.contains(&obj_id));
        assert!(state.players[1].hand.contains(&obj_id));
    }

    /// Fix-1 discriminating test (CR 614.1c): a self-scoped as-enters
    /// replacement ("~ enters with a +1/+1 counter on it") must NOT match the
    /// permanent's own battlefield DEPARTURE. Pre-fix the parsed def carried no
    /// `destination_zone`, so a bounce to hand folded the counter into the
    /// ZoneChange and applied phantom counters (+ CounterAdded) to the card in
    /// its owner's hand.
    #[test]
    fn bounce_does_not_apply_own_enters_with_counter_replacement() {
        use crate::types::counter::CounterType;

        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Giada".to_string(),
            Zone::Battlefield,
        );
        let def = crate::parser::oracle_replacement::parse_replacement_line(
            "Giada, Font of Hope enters with a +1/+1 counter on it.",
            "Giada, Font of Hope",
        )
        .expect("enters-with-counter must parse to a replacement");
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .replacement_definitions
            .push(def);

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Any,
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.players[1].hand.contains(&obj_id),
            "bounce delivers to hand"
        );
        assert_eq!(
            state.objects[&obj_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            0,
            "no phantom +1/+1 counters on the bounced card — the as-enters def must not match a departure"
        );
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::CounterAdded { object_id, .. } if *object_id == obj_id
            )),
            "no CounterAdded event for the bounced card"
        );
    }

    #[test]
    fn test_bounce_moves_stack_spell_to_hand() {
        let mut state = GameState::new_two_player(42);
        let spell_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::StackSpell,
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![TargetRef::Object(spell_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.stack.is_empty());
        assert_eq!(state.objects.get(&spell_id).unwrap().zone, Zone::Hand);
        assert!(state.players[1].hand.contains(&spell_id));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Stack),
                to: Zone::Hand,
                ..
            } if *object_id == spell_id
        )));
    }

    #[test]
    fn test_bounce_exiles_flashback_stack_spell() {
        let mut state = GameState::new_two_player(42);
        let spell_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Flashback Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Flashback,
                actual_mana_spent: 0,
            },
        });

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::StackSpell,
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![TargetRef::Object(spell_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.stack.is_empty());
        assert_eq!(state.objects.get(&spell_id).unwrap().zone, Zone::Exile);
        assert!(state.exile.contains(&spell_id));
        assert!(!state.players[1].hand.contains(&spell_id));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Stack),
                to: Zone::Exile,
                ..
            } if *object_id == spell_id
        )));
    }

    #[test]
    fn test_bounce_does_not_move_stack_ability_to_hand() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Ability Source".to_string(),
            Zone::Battlefield,
        );
        let stack_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Stack Ability".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: stack_id,
            source_id,
            controller: PlayerId(1),
            kind: StackEntryKind::TriggeredAbility {
                source_id,
                ability: Box::new(ResolvedAbility::new(
                    Effect::Draw {
                        count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                    vec![],
                    source_id,
                    PlayerId(1),
                )),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: "Ability Source".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::StackAbility {
                    controller: None,
                    tag: None,
                    kind: None,
                },
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![TargetRef::Object(stack_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.stack.len(), 1);
        assert_eq!(state.stack[0].id, stack_id);
        assert_eq!(state.objects.get(&stack_id).unwrap().zone, Zone::Stack);
        assert!(!state.players[1].hand.contains(&stack_id));
    }

    #[test]
    fn test_bounce_self() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Ninja".to_string(),
            Zone::Battlefield,
        );

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::None,
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![],
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.battlefield.contains(&obj_id));
        assert!(state.players[0].hand.contains(&obj_id));
    }

    #[test]
    fn test_bounce_emits_zone_changed() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Battlefield,
        );

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Any,
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::ZoneChanged {
                from: Some(Zone::Battlefield),
                to: Zone::Hand,
                ..
            }
        )));
    }

    /// CR 608.2c: Single-target `Bounce` honors `destination`, mirroring
    /// `BounceAll`. `Some(Zone::Library)` covers hypothetical "return target
    /// creature to the top of its owner's library" patterns; the resolver
    /// shape is destination-agnostic so future parser branches can route
    /// through it without forking the resolver.
    #[test]
    fn test_bounce_destination_override_routes_to_specified_zone() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Any,
                destination: Some(Zone::Library),
                selection: BounceSelection::Targeted,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.battlefield.contains(&obj_id));
        assert!(
            state.players[0].library.contains(&obj_id),
            "destination=Some(Library) must route to the library, not the hand"
        );
        assert!(!state.players[0].hand.contains(&obj_id));
    }

    /// CR 608.2c default: `destination: None` resolves to `Zone::Hand` — the
    /// canonical Oracle phrasing "return ... to ... hand". Building-block
    /// regression: every parser-emitted `Effect::Bounce` carries `None` today,
    /// so this default underpins the entire bounce corpus.
    #[test]
    fn test_bounce_default_destination_is_hand() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Any,
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.players[1].hand.contains(&obj_id));
    }

    /// CR 603.10 / Rancor class: LTB self-return triggers fire after the source
    /// has moved to the graveyard. The parsed effect is
    /// `Bounce { target: ParentTarget }` with empty `ability.targets`; the
    /// resolver must treat that as "return the source object from the graveyard
    /// to its owner's hand."
    #[test]
    fn test_bounce_ltb_self_return_from_graveyard() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Rancor".to_string(),
            Zone::Graveyard,
        );

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::ParentTarget,
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![],
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.players[0].graveyard.contains(&obj_id));
        assert!(state.players[0].hand.contains(&obj_id));
    }

    #[test]
    fn test_bounce_ltb_self_ref_from_graveyard() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Spirit Loop".to_string(),
            Zone::Graveyard,
        );

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::SelfRef,
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![],
            obj_id,
            PlayerId(1),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.players[1].graveyard.contains(&obj_id));
        assert!(state.players[1].hand.contains(&obj_id));
    }

    /// End-to-end Rancor-class pipeline test: battlefield → graveyard emits
    /// `ZoneChanged`, `process_triggers` picks up the graveyard-zone trigger,
    /// the triggered ability resolves, and the Aura ends up in its owner's hand.
    #[test]
    fn test_rancor_ltb_pipeline_returns_to_owner_hand() {
        use crate::game::stack::resolve_top;
        use crate::game::triggers::process_triggers;
        use crate::types::ability::{AbilityDefinition, AbilityKind, TriggerDefinition};
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let rancor_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Rancor".to_string(),
            Zone::Battlefield,
        );

        // Mirror the shape emitted by the parser for Rancor's LTB trigger.
        let mut trigger = TriggerDefinition::new(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Battlefield);
        trigger.destination = Some(Zone::Graveyard);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.trigger_zones = vec![Zone::Graveyard];
        trigger.execute = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Bounce {
                target: TargetFilter::ParentTarget,
                destination: None,
                selection: BounceSelection::Targeted,
            },
        )));
        state
            .objects
            .get_mut(&rancor_id)
            .unwrap()
            .trigger_definitions
            .push(trigger);

        // Destroy Rancor (move battlefield → graveyard), then run the trigger pipeline.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, rancor_id, Zone::Graveyard, &mut events);
        assert!(state.players[0].graveyard.contains(&rancor_id));

        process_triggers(&mut state, &events);
        assert_eq!(
            state.stack.len(),
            1,
            "Rancor LTB trigger did not reach stack"
        );

        // Resolve the triggered ability and confirm Rancor landed in its owner's hand.
        let mut resolve_events = Vec::new();
        resolve_top(&mut state, &mut resolve_events);
        assert!(
            state.players[0].hand.contains(&rancor_id),
            "Rancor should return to owner's hand; actual zones: hand={:?} graveyard={:?}",
            state.players[0].hand,
            state.players[0].graveyard
        );
        assert!(!state.players[0].graveyard.contains(&rancor_id));
    }

    /// CR 400.7: Mass-bounce iterates every battlefield permanent
    /// matching the filter. Mixed match/no-match population: only matching
    /// permanents move to their owners' hands; non-matching permanents stay.
    #[test]
    fn test_bounce_all_creatures_filters_non_creatures() {
        use crate::types::ability::TypeFilter;

        let mut state = GameState::new_two_player(42);
        // Three creatures (P0 owns 2, P1 owns 1) and one artifact owned by P0.
        let bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grizzly Bear".to_string(),
            Zone::Battlefield,
        );
        let dragon = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Shivan Dragon".to_string(),
            Zone::Battlefield,
        );
        let elf = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );
        let totem = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Pithing Needle".to_string(),
            Zone::Battlefield,
        );
        // Stamp creature/artifact card_types onto each object so the filter
        // evaluator can classify them.
        for (id, core_types) in [
            (bear, vec![CoreType::Creature]),
            (dragon, vec![CoreType::Creature]),
            (elf, vec![CoreType::Creature]),
            (totem, vec![CoreType::Artifact]),
        ] {
            let obj = state.objects.get_mut(&id).unwrap();
            let card_type = crate::types::card_type::CardType {
                core_types,
                ..Default::default()
            };
            obj.card_types = card_type.clone();
            obj.base_card_types = card_type;
        }

        let creature_filter = TargetFilter::Typed(TypedFilter {
            type_filters: vec![TypeFilter::Creature],
            controller: None,
            properties: vec![],
        });
        let ability = ResolvedAbility::new(
            Effect::BounceAll {
                target: creature_filter,
                destination: None,
                count: None,
            },
            vec![],
            ObjectId(999),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        // All three creatures move to their respective owners' hands.
        assert!(!state.battlefield.contains(&bear), "bear left battlefield");
        assert!(
            !state.battlefield.contains(&dragon),
            "dragon left battlefield"
        );
        assert!(!state.battlefield.contains(&elf), "elf left battlefield");
        assert!(state.players[0].hand.contains(&bear));
        assert!(state.players[0].hand.contains(&dragon));
        assert!(state.players[1].hand.contains(&elf));

        // The artifact stays on the battlefield (filter mismatch).
        assert!(
            state.battlefield.contains(&totem),
            "non-creature totem stays on battlefield"
        );
        assert!(!state.players[0].hand.contains(&totem));
    }

    /// CR 400.7: Destination override threads through `Effect::BounceAll`.
    /// `Some(Zone::Library)` covers hypothetical top-of-library mass-return
    /// patterns (no current corpus card, but the type-system shape mirrors
    /// `Effect::Bounce.destination`).
    #[test]
    fn test_bounce_all_destination_library() {
        use crate::types::ability::TypeFilter;

        let mut state = GameState::new_two_player(42);
        let bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grizzly Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&bear).unwrap();
            let card_type = crate::types::card_type::CardType {
                core_types: vec![CoreType::Creature],
                ..Default::default()
            };
            obj.card_types = card_type.clone();
            obj.base_card_types = card_type;
        }

        let ability = ResolvedAbility::new(
            Effect::BounceAll {
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                destination: Some(Zone::Library),
                count: None,
            },
            vec![],
            ObjectId(999),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert!(!state.battlefield.contains(&bear));
        assert!(
            state.players[0].library.contains(&bear),
            "bear moved to library when destination override is set"
        );
        assert!(!state.players[0].hand.contains(&bear));
    }

    #[test]
    fn counted_bounce_all_prompts_controller_for_subset() {
        use crate::types::ability::{ControllerRef, QuantityExpr, QuantityRef};

        let mut state = GameState::new_two_player(42);
        let opp_bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Bear".to_string(),
            Zone::Battlefield,
        );
        let opp_dragon = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Dragon".to_string(),
            Zone::Battlefield,
        );
        let own_elf = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Controller Elf".to_string(),
            Zone::Battlefield,
        );

        for id in [opp_bear, opp_dragon, own_elf] {
            let obj = state.objects.get_mut(&id).unwrap();
            let card_type = crate::types::card_type::CardType {
                core_types: vec![CoreType::Creature],
                ..Default::default()
            };
            obj.card_types = card_type.clone();
            obj.base_card_types = card_type;
        }

        let target =
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::ScopedPlayer));
        let ability = ResolvedAbility::new(
            Effect::BounceAll {
                target: target.clone(),
                destination: None,
                count: Some(QuantityExpr::DivideRounded {
                    inner: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount { filter: target },
                    }),
                    divisor: 2,
                    rounding: crate::types::ability::RoundingMode::Up,
                }),
            },
            vec![crate::types::ability::TargetRef::Player(PlayerId(1))],
            ObjectId(999),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        match state.waiting_for {
            crate::types::game_state::WaitingFor::EffectZoneChoice {
                player,
                count,
                cards,
                effect_kind: EffectKind::BounceAll,
                zone: Zone::Battlefield,
                destination: Some(Zone::Hand),
                ..
            } => {
                assert_eq!(player, PlayerId(0));
                assert_eq!(count, 1);
                assert!(cards.contains(&opp_bear));
                assert!(cards.contains(&opp_dragon));
                assert!(!cards.contains(&own_elf));
            }
            ref other => panic!("expected BounceAll EffectZoneChoice, got {other:?}"),
        }
    }

    /// CR 115.1 + Whitemane Lion ruling (issue #563): Non-targeted
    /// controller-scoped bounce with a single eligible permanent auto-moves
    /// without prompting. Mirrors the graveyard branch's single-match path.
    #[test]
    fn test_bounce_non_targeting_controller_scope_single_eligible_auto_moves() {
        use crate::types::ability::TypeFilter;
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        // P0 controls one creature; P1 controls a creature too but the filter
        // is `controller: You` so only P0's creature is eligible.
        let own_bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let opp_bear = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Bear".to_string(),
            Zone::Battlefield,
        );
        for id in [own_bear, opp_bear] {
            let obj = state.objects.get_mut(&id).unwrap();
            let card_type = crate::types::card_type::CardType {
                core_types: vec![CoreType::Creature],
                ..Default::default()
            };
            obj.card_types = card_type.clone();
            obj.base_card_types = card_type;
        }

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::You),
                ),
                destination: None,
                selection: BounceSelection::AtResolution,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // P0's creature moved to hand; P1's creature stayed on battlefield.
        assert!(state.players[0].hand.contains(&own_bear));
        assert!(!state.battlefield.contains(&own_bear));
        assert!(state.battlefield.contains(&opp_bear));
        // No prompt — single-eligible auto-move path.
        assert!(matches!(
            state.waiting_for,
            crate::types::game_state::WaitingFor::Priority { .. }
        ));
    }

    /// CR 115.1 + Whitemane Lion ruling (issue #563): Non-targeted
    /// controller-scoped bounce with multiple eligible permanents surfaces an
    /// `EffectZoneChoice` so the controller picks. Mirrors the graveyard
    /// branch's multi-match path.
    #[test]
    fn test_bounce_non_targeting_controller_scope_multiple_eligible_prompts_choice() {
        use crate::types::ability::TypeFilter;
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        let own_bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let own_dragon = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Dragon".to_string(),
            Zone::Battlefield,
        );
        for id in [own_bear, own_dragon] {
            let obj = state.objects.get_mut(&id).unwrap();
            let card_type = crate::types::card_type::CardType {
                core_types: vec![CoreType::Creature],
                ..Default::default()
            };
            obj.card_types = card_type.clone();
            obj.base_card_types = card_type;
        }

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::You),
                ),
                destination: None,
                selection: BounceSelection::AtResolution,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Both creatures still on battlefield; controller prompted to choose
        // one via EffectZoneChoice.
        assert!(state.battlefield.contains(&own_bear));
        assert!(state.battlefield.contains(&own_dragon));
        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                min_count,
                effect_kind: EffectKind::ChangeZone,
                zone: Zone::Battlefield,
                destination: Some(Zone::Hand),
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 1);
                assert_eq!(*min_count, 1);
                assert!(cards.contains(&own_bear));
                assert!(cards.contains(&own_dragon));
            }
            other => panic!("expected EffectZoneChoice for non-targeted bounce, got {other:?}"),
        }
    }

    /// CR 115.6 + CR 601.2c (issue #2389): A *targeted* "up to one target ...
    /// from your graveyard" bounce (Wrenn and Six +1) whose controller chose
    /// ZERO targets at stack time resolves doing nothing — it must NOT fall
    /// through to the resolution-time graveyard zone-scan and re-prompt the
    /// player who already declined. The discriminator vs the genuinely
    /// non-targeted Skullwinder-class branch (which still prompts) is
    /// `targeting_is_optional()`: true here (`multi_target.min == 0`), false for
    /// Skullwinder's mandatory "target player" form.
    #[test]
    fn targeted_up_to_one_graveyard_bounce_declined_resolves_to_nothing() {
        use crate::types::ability::{FilterProp, MultiTargetSpec, QuantityExpr, TypeFilter};
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        let land = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mountain".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&land).unwrap();
            let card_type = crate::types::card_type::CardType {
                core_types: vec![CoreType::Land],
                ..Default::default()
            };
            obj.card_types = card_type.clone();
            obj.base_card_types = card_type;
        }

        // Targeted "up to one target land card from your graveyard" with an
        // empty target list — the controller declined during target selection.
        let mut ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Land)
                        .controller(ControllerRef::You)
                        .properties(vec![FilterProp::InZone {
                            zone: Zone::Graveyard,
                        }]),
                ),
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.multi_target = Some(MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 1 }));
        assert!(
            ability.targeting_is_optional(),
            "up-to-one targeting must be optional"
        );
        let mut events = Vec::new();

        let waiting_before = state.waiting_for.clone();
        resolve(&mut state, &ability, &mut events).unwrap();

        // No re-prompt: waiting_for is unchanged by the resolver.
        assert_eq!(
            state.waiting_for, waiting_before,
            "declining the up-to-one target must NOT surface an EffectZoneChoice"
        );
        // The land stays in the graveyard — nothing was returned.
        assert_eq!(
            state.objects.get(&land).map(|o| o.zone),
            Some(Zone::Graveyard),
            "no card returned when zero targets were chosen"
        );
        assert!(!state.players[0].hand.contains(&land));
    }

    /// Issue #3257: Macabre Waltz — chosen graveyard creature must return to hand.
    #[test]
    fn targeted_up_to_two_graveyard_bounce_moves_chosen_creature() {
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::{
            AbilityKind, FilterProp, MultiTargetSpec, QuantityExpr, TypeFilter,
        };
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        let bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Graveyard Bear".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&bear).unwrap();
            let card_type = crate::types::card_type::CardType {
                core_types: vec![CoreType::Creature],
                ..Default::default()
            };
            obj.card_types = card_type.clone();
            obj.base_card_types = card_type;
        }

        let def = parse_effect_chain(
            "Return up to two target creature cards from your graveyard to your hand, then discard a card.",
            AbilityKind::Spell,
        );
        let Effect::ChangeZone {
            origin,
            destination,
            target,
            ..
        } = def.effect.as_ref()
        else {
            panic!("expected ChangeZone head");
        };
        assert_eq!(*origin, Some(Zone::Graveyard));
        assert_eq!(*destination, Zone::Hand);
        assert_eq!(
            def.multi_target,
            Some(MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 2 }))
        );
        let TargetFilter::Typed(tf) = target else {
            panic!("expected typed ChangeZone filter");
        };
        assert!(tf.type_filters.contains(&TypeFilter::Creature));
        assert!(tf.properties.contains(&FilterProp::InZone {
            zone: Zone::Graveyard
        }));

        let mut ability = ResolvedAbility::new(
            def.effect.as_ref().clone(),
            vec![TargetRef::Object(bear)],
            ObjectId(100),
            PlayerId(0),
        );
        ability.multi_target = def.multi_target.clone();
        let mut events = Vec::new();
        change_zone::resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&bear).map(|o| o.zone),
            Some(Zone::Hand),
            "chosen graveyard creature must return to hand"
        );
    }

    /// CR 115.1 + CR 608.2c: the zero-target short-circuit is only for
    /// targeted "up to N target ..." bounce. Non-targeted at-resolution bounce
    /// must still enumerate legal permanents even if it happens to carry
    /// optional multi-target metadata.
    #[test]
    fn non_targeted_optional_bounce_still_prompts_at_resolution() {
        use crate::types::ability::{MultiTargetSpec, QuantityExpr, TypeFilter};
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        let own_bear = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let own_dragon = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Dragon".to_string(),
            Zone::Battlefield,
        );
        for id in [own_bear, own_dragon] {
            let obj = state.objects.get_mut(&id).unwrap();
            let card_type = crate::types::card_type::CardType {
                core_types: vec![CoreType::Creature],
                ..Default::default()
            };
            obj.card_types = card_type.clone();
            obj.base_card_types = card_type;
        }

        let mut ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::You),
                ),
                destination: None,
                selection: BounceSelection::AtResolution,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.multi_target = Some(MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 1 }));
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                min_count,
                effect_kind: EffectKind::ChangeZone,
                zone: Zone::Battlefield,
                destination: Some(Zone::Hand),
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 1);
                assert_eq!(*min_count, 1);
                assert!(cards.contains(&own_bear));
                assert!(cards.contains(&own_dragon));
            }
            other => panic!("expected EffectZoneChoice for non-targeted bounce, got {other:?}"),
        }
    }

    /// CR 115.1 + Whitemane Lion ruling (issue #563): When no eligible
    /// permanent matches the filter (empty pool), the effect fizzles —
    /// emits `EffectResolved` without crashing or prompting. Models the
    /// Whitemane Lion case where the controller has no other creatures.
    #[test]
    fn test_bounce_non_targeting_controller_scope_empty_eligible_fizzles() {
        use crate::types::ability::TypeFilter;

        let mut state = GameState::new_two_player(42);
        // No creatures on the battlefield — the filter yields an empty pool.

        let ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::You),
                ),
                destination: None,
                selection: BounceSelection::AtResolution,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // No prompt; EffectResolved event emitted.
        assert!(matches!(
            state.waiting_for,
            crate::types::game_state::WaitingFor::Priority { .. }
        ));
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::EffectResolved { .. })));
    }
}

#[cfg(test)]
mod dandan_read_sweep_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::TypeFilter;
    use crate::types::format::FormatConfig;
    use crate::types::identifiers::{CardId, ObjectId};

    /// CR 608.2d + CR 400.1: "their graveyard" is the one shared pile, so the
    /// chosen player picks among every card in it, whoever owns it.
    #[test]
    fn chosen_non_canonical_player_returns_a_card_from_the_shared_pile_graveyard() {
        let mut state = GameState::new(FormatConfig::dandan(), 2, 42);
        let own = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Own".into(),
            Zone::Graveyard,
        );
        let theirs = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Theirs".into(),
            Zone::Graveyard,
        );
        let chosen = ControllerRef::ChosenPlayer { index: 0 };
        let mut ability = ResolvedAbility::new(
            Effect::Bounce {
                target: TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Card)
                        .controller(chosen.clone())
                        .properties(vec![
                            FilterProp::Owned { controller: chosen },
                            FilterProp::InZone {
                                zone: Zone::Graveyard,
                            },
                        ]),
                ),
                destination: None,
                selection: BounceSelection::AtResolution,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.chosen_players = vec![PlayerId(1)];

        resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        match &state.waiting_for {
            crate::types::game_state::WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(1));
                let mut offered = cards.clone();
                offered.sort();
                assert_eq!(offered, vec![own, theirs]);
            }
            other => panic!("expected EffectZoneChoice over the pile, got {other:?}"),
        }

        crate::game::engine::apply(
            &mut state,
            PlayerId(1),
            crate::types::actions::GameAction::SelectCards {
                cards: vec![theirs],
            },
        )
        .unwrap();

        assert!(state.players[1].hand.contains(&theirs));
        assert_eq!(
            state
                .graveyard_of(PlayerId(0))
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![own]
        );
    }
}
