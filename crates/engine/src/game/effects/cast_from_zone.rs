use crate::game::zone_pipeline::{self, BatchMoveResult, ZoneMoveRequest};
use crate::types::ability::{
    graveyard_destination_rider, is_graveyard_exile_rider_subability, AbilityCondition,
    AbilityCost, CardPlayMode, CastPermissionConstraint, CastingPermission, Duration, Effect,
    EffectError, EffectKind, LingeringCastBudget, QuantityExpr, ResolutionCastWindow,
    ResolvedAbility, SpellStackToGraveyardReplacement, TargetFilter, TargetRef, ThisWayCause,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{BatchCompletion, GameState, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::mana::ManaCost;
use crate::types::player::PlayerId;
use crate::types::statics::CastFrequency;
use crate::types::zones::{EtbTapState, Zone};
use std::collections::HashSet;

pub(crate) fn stack_spell_copy_cast_ledger_error(
    error: crate::types::resolved_commands::ResolvedLedgerEditReplayInvariantError,
) -> EffectError {
    EffectError::InvalidParam(format!("failed to record stack spell copy cast: {error}"))
}

/// CR 400.1/400.2: Recursively extract a filter's own `controller` axis,
/// looking through the composed forms (`Not`/`And`/`Or`) a real card's target
/// filter may be built from rather than only matching a bare `Typed`. `And`/
/// `Or` return the first branch that carries a controller axis — composed
/// filters in this codebase don't mix two different explicit player axes on
/// the same object filter, so first-found is unambiguous.
fn extract_controller_ref(filter: &TargetFilter) -> Option<&crate::types::ability::ControllerRef> {
    match filter {
        TargetFilter::Typed(tf) => tf.controller.as_ref(),
        TargetFilter::Not { filter } => extract_controller_ref(filter),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().find_map(extract_controller_ref)
        }
        _ => None,
    }
}

/// CR 701.20e + CR 400.2: A private self-library peek keeps its looked-at
/// cards in the controller's library while publishing their identities only
/// through the resolving effect's `last_revealed_ids` window. CR 400.1 as a
/// shared-library format modifies it: a card is in that library when its
/// owner's library is the controller's, so the shared pile holds every owner's.
pub(crate) fn looked_at_controller_library_cards(
    state: &GameState,
    controller: crate::types::player::PlayerId,
) -> Vec<ObjectId> {
    state
        .last_revealed_ids
        .iter()
        .copied()
        .filter(|id| {
            state.objects.get(id).is_some_and(|object| {
                state.object_in_players_zone(object, Zone::Library, controller)
            })
        })
        .collect()
}

/// CR 400.7j + CR 608.2g: "the discarded card" names the public arrival
/// of this discard. Both the offer and the cast must use that exact card.
/// An empty binding bars fallback to another card from the chain.
pub(super) fn bind_discarded_cast(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<Box<ResolvedAbility>> {
    use crate::game::game_object::ObjectIncarnationRefExt;
    use crate::types::identifiers::{ObjectIncarnationRef, TrackedSetId};

    let Effect::CastFromZone {
        target:
            TargetFilter::TrackedSetFiltered {
                id: TrackedSetId(0),
                filter,
                caused_by: Some(ThisWayCause::Discarded),
            },
        driver,
        ..
    } = &ability.effect
    else {
        return None;
    };
    if !driver.is_during_resolution()
        || !is_free_immediate_cast(&ability.effect)
        || **filter != TargetFilter::Any
    {
        return None;
    }

    // CR 400.2 + CR 400.7: even a revealed library is hidden. Check the
    // successor of the hand departure so a later move invalidates the cast.
    let card = super::settled_discard_departure(state).and_then(|record| {
        let arrival = record.recorded_zone_change_successor()?;
        let object = state.objects.get(&arrival.object_id)?;
        (object.zone == record.to_zone
            && !object.face_down
            && ObjectIncarnationRef::from_object(object) == arrival)
            .then_some(TargetRef::Object(arrival.object_id))
    });
    Some(super::rebound_ability(ability, |bound| {
        *bound
            .effect
            .target_filter_mut()
            .expect("CastFromZone filter") = TargetFilter::ParentTarget;
        bound.set_unpinned_targets(card.into_iter().collect());
    }))
}

/// CR 608.2c + CR 115.1: Bind a tracked-set cast anaphor ("you may cast the
/// exiled cards this turn") from the published set ITSELF, not from
/// `ability.targets`.
///
/// A tracked-set filter is a LINKED reference, never a target (CR 115.1): its
/// members were established by an earlier instruction in the same resolution,
/// so nothing was declared on announcement. `ability.targets`, by contrast, can
/// carry whatever the chain seam injected upstream (for Sanar, the whole
/// reveal window), which is how "exile two of the revealed cards" turned into
/// "exile and grant a cast permission to all 76 revealed cards".
///
/// The authority for turning the parser's `TrackedSetId(0)` sentinel into a
/// concrete set is `targeting::resolve_tracked_set_sentinel` — the same call
/// `change_zone::resolve` makes for the identical filter shape. Its ladder has
/// four rungs, and all four are safe here:
///   1. the active chain set (`chain_tracked_set_id`) — a tracked-set shape;
///   2. the combat-damage source filter (CR 510.2) — yields `SpecificObject`
///      or `Or` for a bare `TrackedSet`, and `And { [source_filter, filter] }`
///      for the `TrackedSetFiltered` shape all 51 of these cards actually use.
///      The `match` below rejects every one of those, so a combat-damage
///      anaphor casts nothing rather than something arbitrary;
///   3. the latest non-empty published set — a tracked-set shape;
///   4. no set at all: the sentinel `TrackedSetId(0)` is returned unchanged. It
///      passes the shape check but indexes a key that can never exist, because
///      `GameState::next_tracked_set_id` initialises to `1`. Fail-closed.
///
/// Deduplication is required, not cosmetic: `publish_tracked_set` EXTENDS the
/// set, so a chain that publishes the same object twice stores it twice (12
/// entries observed for 6 objects). Granting the same card two permissions and
/// queueing two zone moves for it is a real defect, so members are deduplicated
/// on first appearance, preserving publication order.
fn tracked_set_cast_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    window_bounds: Option<ResolutionCastWindow>,
) -> Vec<ObjectId> {
    // CR 712.8c: bind membership and producer provenance before looking at
    // spell characteristics. The cast window tests the chosen face instead.
    let membership_filter = match target_filter {
        TargetFilter::TrackedSetFiltered { id, caused_by, .. } if window_bounds.is_some() => {
            TargetFilter::TrackedSetFiltered {
                id: *id,
                filter: Box::new(TargetFilter::Any),
                caused_by: *caused_by,
            }
        }
        filter => filter.clone(),
    };
    let bound = crate::game::targeting::resolve_tracked_set_sentinel(state, membership_filter);
    let (id, caused_by) = match &bound {
        TargetFilter::TrackedSet { id } => (*id, None),
        TargetFilter::TrackedSetFiltered { id, caused_by, .. } => (*id, caused_by.as_ref()),
        // Every other shape names no tracked set: nothing to cast.
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::Opponent
        | TargetFilter::SelfRef
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::Typed(..)
        | TargetFilter::Not { .. }
        | TargetFilter::Or { .. }
        | TargetFilter::And { .. }
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::CastingSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::PlayerMatching { .. }
        | TargetFilter::Neighbor { .. }
        | TargetFilter::ScopedPlayer
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::ChoiceResult
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::EventTarget
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::OriginalSource
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => return Vec::new(),
    };
    if !state.tracked_object_sets.contains_key(&id) {
        return Vec::new();
    }
    // CR 731.3c: the members, then the components this cast reader finds (D2, D7, D4).
    let members =
        crate::game::merge::tracked_set_found_objects(state, id, Some(ability), caused_by);
    let mut seen = HashSet::new();
    let deduped: Vec<ObjectId> = members
        .iter()
        .copied()
        .filter(|obj_id| seen.insert(*obj_id))
        .collect();
    // CR 607.2a + CR 608.2c: bind the filter's object-scope reads to exactly the
    // published set, mirroring the two `ExiledBySource` sites below. Building the
    // context from `ability` directly would carry `ability.targets` — for Sanar,
    // the whole reveal window the chain seam injected — so a residual leg that
    // reads object scope (a `ParentTarget`-relative comparison, a same-name or
    // shares-a-type leg) would evaluate against the injected window rather than
    // the members actually published. Latent today (all 51 cards bind
    // `filter: Any`, which reads no object scope) and closed here so it stays that
    // way.
    let mut scoped_ability = ability.clone();
    scoped_ability.set_unpinned_targets(deduped.iter().copied().map(TargetRef::Object).collect());
    let ctx = crate::game::filter::FilterContext::from_ability(&scoped_ability);
    // CR 607.2a: a pile filter's direct ExiledBySource membership reads the link store once for this scan, not per candidate;
    // nested quantity reads inside the filter (a Cmc threshold, OwnedLinkedExileCard) still look up per candidate, as on main.
    let pile = crate::game::filter::scan_linked_pile(state, &bound, &ctx);
    let ctx = ctx.scoped_to(&pile);
    deduped
        .into_iter()
        .filter(|obj_id| crate::game::filter::matches_target_filter(state, *obj_id, &bound, &ctx))
        .collect()
}

/// CR 607.2a + CR 608.2g: restrict the linked cast reference to members
/// published by this resolving instruction.
///
/// Return the live source-linked exile members of the active resolution's
/// tracked set, preserving publication order and exact current membership.
///
/// CR 607.2a: restricted to the linked-exile ledger, which never records a
/// merged component (`ZoneMoveRequest::merged_component`), so a found component
/// could not pass.
fn resolution_window_linked_batch_candidates(
    state: &GameState,
    source_id: ObjectId,
) -> Option<Vec<ObjectId>> {
    let set_id = state.chain_tracked_set_id?;
    let members = state.tracked_object_sets.get(&set_id)?;
    let linked = crate::game::players::linked_exile_cards_for_source(state, source_id);
    let linked_ids: HashSet<ObjectId> = linked.iter().map(|link| link.exiled_id).collect();
    // CR 608.2c: a current-resolution batch can be extended by a later
    // instruction that publishes a different population into the same chain
    // set. The action stamp identifies the cards exiled by this resolution;
    // cleanup cards (for example, Portent of Calamity's revealed cards put
    // into a graveyard) are not part of that cast window even though they share
    // the chain set. An unannotated mixed set remains ambiguous and must fall
    // through to the durable source-linked binding below.
    let batch = if members.iter().all(|id| linked_ids.contains(id)) {
        members.clone()
    } else {
        let causes = state.tracked_set_member_causes.get(&set_id)?;
        let exiled_members: Vec<ObjectId> = members
            .iter()
            .copied()
            .filter(|id| causes.get(id) == Some(&ThisWayCause::Exiled) && linked_ids.contains(id))
            .collect();
        exiled_members
    };
    let mut seen = HashSet::new();
    Some(
        batch
            .iter()
            .copied()
            .filter(|id| {
                seen.insert(*id)
                    && state
                        .objects
                        .get(id)
                        .is_some_and(|object| object.zone == Zone::Exile)
                    && linked.iter().any(|link| link.exiled_id == *id)
            })
            .collect(),
    )
}

/// CR 400.1/400.2 + CR 109.4: Eligible hand-pick pool for a private-zone
/// `CastFromZone` — the cards in `source_zone` belonging to the filter-scoped
/// player (Buster-Sword-class "your hand" filters keep the caster; Silent-Blade
/// Oni's `ControllerRef::TriggeringPlayer` scopes a different hand, issue #5240)
/// that satisfy the cast filter; for a graveyard, the cards of every graveyard
/// the filter admits. Single authority shared by the selection opener
/// (`open_private_zone_cast_selection`) and the feasibility predicates
/// (`hand_pick_eligible_is_empty`, `graveyard_pick_eligible_is_empty`) so the
/// "which cards can be cast" logic never
/// diverges between "open the prompt" and "is the prompt possible". Recurses
/// through `Not`/`And`/`Or` (`extract_controller_ref`) so a composed filter isn't
/// silently treated as caster-scoped. A missing scoped player yields an empty
/// pool (the opener's empty branch and the predicate both handle that).
fn compute_hand_pick_eligible(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    source_zone: Zone,
) -> Vec<ObjectId> {
    let ctx = crate::game::filter::FilterContext::from_ability(ability);
    // CR 400.1 + CR 400.3: each player has their own graveyard, holding only
    // that player's cards. "From your graveyard", "from that player's graveyard",
    // "from an opponent's graveyard" and "from a graveyard" differ only in the
    // filter's controller/owner legs, so the pool is every graveyard and the
    // filter (frozen, carried into each candidate's cast request) decides.
    if source_zone == Zone::Graveyard {
        let projection = crate::game::casting::ResolutionCastProjection::new(state);
        return state
            .players
            .iter()
            .flat_map(|player| player.graveyard.iter().copied())
            .filter(|id| resolution_cast_is_possible(&projection, ability, *id))
            .collect();
    }
    let hand_owner = extract_controller_ref(target_filter)
        .and_then(|cref| {
            crate::game::filter::controller_ref_player(
                state,
                ability.source_id,
                Some(ability.controller),
                Some(ability),
                cref,
            )
        })
        .unwrap_or(ability.controller);
    let Some(player) = state.players.iter().find(|p| p.id == hand_owner) else {
        return Vec::new();
    };
    let cards: Vec<ObjectId> = match source_zone {
        Zone::Hand => player.hand.iter().copied().collect(),
        Zone::Library => looked_at_controller_library_cards(state, ability.controller),
        _ => {
            unreachable!("private CastFromZone selection supports only hand, library and graveyard")
        }
    };
    let remapped_library_filter = (source_zone == Zone::Library)
        .then(|| crate::game::filter::remap_exiled_by_source_for_looked_cards(target_filter));
    let target_filter = remapped_library_filter.as_ref().unwrap_or(target_filter);
    let constraint = match &ability.effect {
        Effect::CastFromZone {
            constraint: Some(constraint),
            ..
        } => Some(constraint.clone()),
        _ => effective_cast_from_zone_constraint(ability),
    };
    // CR 601.2 vs CR 305.1: a land is never *cast* — it is played. A "cast a
    // permanent spell from your hand" pick (Kellan, the Kid) carries a broad
    // `Permanent` type filter that a land in hand would otherwise satisfy, so the
    // Cast-mode pool must exclude lands. `Play` mode (a "play a card" grant) keeps
    // them, since a land played that way is legal.
    let cast_mode_excludes_lands = matches!(
        &ability.effect,
        Effect::CastFromZone {
            mode: crate::types::ability::CardPlayMode::Cast,
            ..
        }
    );
    let face_policy = crate::types::ability::ResolutionCastFacePolicy::new(
        freeze_resolution_cast_filter(state, ability, target_filter.clone(), None),
        ability.source_id,
        ability.controller,
        constraint.clone(),
    );
    let private_immediate_cast = matches!(
        &ability.effect,
        Effect::CastFromZone {
            mode: crate::types::ability::CardPlayMode::Cast,
            driver,
            ..
        } if driver.is_during_resolution()
    );
    // The private pick scans a complete card pool.  Build one immutable,
    // layer-flushed baseline for the whole immediate-cast traversal; every
    // candidate request and elected face receives an isolated clone from it.
    let projection =
        private_immediate_cast.then(|| crate::game::casting::ResolutionCastProjection::new(state));
    cards
        .into_iter()
        .filter(|id| {
            if cast_mode_excludes_lands {
                // A private pick that will be cast while the ability resolves
                // must preview the exact candidate-specific request.  Deferred
                // grants and "play" choices intentionally keep the structural
                // eligibility check: their later permission/land route is not
                // this immediate resolution-cast transaction.
                if private_immediate_cast {
                    return projection.as_ref().is_some_and(|projection| {
                        resolution_cast_is_possible(projection, ability, *id)
                    });
                }
                return crate::game::casting::resolution_spell_face_admission(
                    state,
                    *id,
                    &face_policy,
                )
                .printed_face_count()
                    != 0;
            }
            crate::game::filter::matches_target_filter(state, *id, target_filter, &ctx)
                && state.objects.get(id).is_some_and(|object| {
                    crate::game::casting::cast_permission_constraint_allows_cast(
                        state,
                        object,
                        &constraint,
                        None,
                    )
                })
        })
        .collect()
}

/// CR 608.2d: A player can't choose an impossible option. When an optional
/// hand-pick `CastFromZone` ("you may cast a permanent spell … from your hand")
/// has no eligible card, the cast can't happen, so the outer optional must be
/// treated as declined — routing any `Not(OptionalEffectPerformed)` fallback
/// (Kellan, the Kid's "If you don't, put a land") through the decline authority
/// with the performed flag false — rather than prompting for a choice that can
/// select nothing. Returns `Some(is_empty)` for a hand-scoped pick with no
/// pre-bound object targets; `None` when this ability is not such a pick (an
/// untargeted free graveyard pick is decided by
/// `graveyard_pick_eligible_is_empty`; the caller keeps its whole-ability
/// dry-run for the exile/`LastRevealed` classes).
pub(crate) fn hand_pick_eligible_is_empty(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<bool> {
    let Effect::CastFromZone { target, .. } = &ability.effect else {
        return None;
    };
    if ability
        .targets
        .iter()
        .any(|t| matches!(t, TargetRef::Object(_)))
    {
        return None;
    }
    let source_zone = target.extract_in_zone().filter(|z| *z == Zone::Hand)?;
    Some(compute_hand_pick_eligible(state, ability, target, source_zone).is_empty())
}

/// CR 608.2c + CR 608.2d + CR 614.1a: An empty selection at a hand-pick
/// `CastFromZone`'s `EffectZoneChoice` means the player did not cast ("If you
/// don't, …"). Re-stash the granting ability's decline-branch continuation —
/// skipping consumed cast metadata (enters-with-counter, enters-modifications,
/// and the "if a spell cast this way would be put into a graveyard, exile it
/// instead" rider) — as the pending continuation so the resume tail's
/// `set_priority` + `resume_with_error_propagation` drains it, and reset
/// `optional_effect_performed` to false so its `Not(OptionalEffectPerformed)`
/// gate evaluates against *this* (declined) decision — the outer `Accept` had
/// latched the flag true via `set_optional_effect_performed_recursive(true)`.
/// Returns true when a fallback was stashed. A chain with only consumed cast
/// metadata (or a head that is not a decline branch) returns false, so a
/// subless or rider-only hand cast falls through to the caller's
/// consume-and-no-op path. (issue #5945)
pub(crate) fn stash_declined_cast_fallback(
    state: &mut GameState,
    ability: &ResolvedAbility,
) -> bool {
    let Some(first) = ability.sub_ability.as_ref() else {
        return false;
    };
    let Some(sub) = cast_continuation_after_metadata(ability, first) else {
        return false;
    };
    if !super::should_resolve_subability_on_optional_decline(sub) {
        return false;
    }
    let mut fallback = sub.as_ref().clone();
    if fallback.targets.is_empty() && !ability.targets.is_empty() {
        fallback.mirror_targets_from(ability);
    }
    super::apply_parent_chain_context(&mut fallback, ability, None, state);
    // Reset AFTER apply_parent_chain_context (which copies the parent's context,
    // carrying the Accept-latched `optional_effect_performed = true`).
    fallback.set_optional_effect_performed_recursive(false);
    // CR 608.2c: The land-drop's `Not(OptionalEffectPerformed)` gate has served
    // its purpose (we only reach here because the cast was declined). It is
    // itself optional ("you may put a land"); leaving the gate on would make its
    // own accept latch the flag and re-trip the gate, dropping the land drop.
    super::strip_consumed_decline_performed_gate(&mut fallback);
    crate::game::effects::append_to_pending_continuation(state, Some(Box::new(fallback)));
    true
}

/// CR 118.12 + CR 608.2c: once the picked card is cast during resolution, the
/// granting ability continues with its "If you do" instruction ("If you do,
/// Jarsyl intensifies by 1" — Jarsyl, Dark Age Scion). The pick stashed the
/// whole ability, so the instruction is re-stashed as the pending
/// continuation, unperformed: the commit-point latch in
/// `finalize_cast_with_phyrexian_choices_inner` marks it performed once the
/// spell is cast (CR 601.2i), and a cast that is undone (CR 734.1) or rejected
/// never reaches it. Consumed cast riders
/// before it (enters-with-counter, gains-modifications, the "exile it instead"
/// graveyard redirect) are skipped: they are cast metadata, not instructions.
/// Returns true when one was stashed; any other next node ("If you don't …" or
/// an independent instruction) is left as before, and so is a pick that grants
/// a later-window permission instead of casting.
pub(crate) fn stash_accepted_cast_if_you_do(
    state: &mut GameState,
    ability: &ResolvedAbility,
) -> bool {
    if !matches!(
        &ability.effect,
        Effect::CastFromZone { driver, .. } if driver.is_during_resolution()
    ) {
        return false;
    }
    let Some(first) = ability.sub_ability.as_ref() else {
        return false;
    };
    let Some(next) = cast_continuation_after_metadata(ability, first) else {
        return false;
    };
    if next.condition != Some(AbilityCondition::effect_performed()) {
        return false;
    }
    let mut tail = next.as_ref().clone();
    super::apply_parent_chain_context(&mut tail, ability, None, state);
    tail.set_optional_effect_performed_recursive(false);
    crate::game::effects::append_to_pending_continuation(state, Some(Box::new(tail)));
    true
}

/// CR 608.2c + CR 608.2d + CR 608.2g + CR 118.12: an accepted
/// `during-resolution` cast from a `player_scope` seat leg (`CastFromZone` with
/// `scoped_player`) has already consumed its cast metadata (the graveyard
/// destination rider), so the next generated seat leg (or the unscoped
/// after-scope tail) must remain the pending continuation. Returns false when
/// the first post-metadata node is a printed "If you do" gate (owned by
/// `stash_accepted_cast_if_you_do`, called first), when the gate is not a
/// scoped during-resolution cast, or when no continuation survives. A
/// decline-only `Not(OptionalEffectPerformed)` gate is skipped so acceptance
/// continues past its negative branch. The clone is kept intact (no
/// `apply_parent_chain_context`) so the next seat keeps its own
/// `controller`/`original_controller`/`scoped_player` binding.
pub(crate) fn stash_accepted_player_scope_cast_remainder(
    state: &mut GameState,
    ability: &ResolvedAbility,
) -> bool {
    if !matches!(
        &ability.effect,
        Effect::CastFromZone { driver, .. } if driver.is_during_resolution()
    ) || ability.scoped_player.is_none()
    {
        return false;
    }
    let Some(first) = ability.sub_ability.as_ref() else {
        return false;
    };
    let Some(mut next) = cast_continuation_after_metadata(ability, first) else {
        return false;
    };
    // CR 608.2c + CR 118.12: the exact positive "If you do" gate is owned by
    // `stash_accepted_cast_if_you_do` (called first); never double-park it.
    if next.condition == Some(AbilityCondition::effect_performed()) {
        return false;
    }
    while matches!(
        next.condition.as_ref(),
        Some(AbilityCondition::Not { condition }) if condition.is_optional_effect_performed()
    ) {
        let Some(after) = next.sub_ability.as_ref() else {
            return false;
        };
        let Some(descended) = cast_continuation_after_metadata(ability, after) else {
            return false;
        };
        next = descended;
    }
    crate::game::effects::append_to_pending_continuation(state, Some(next.clone()));
    true
}

/// CR 608.2c + CR 608.2d + CR 608.2g + CR 118.12: a declined or empty-selection
/// `during-resolution` cast from a `player_scope` seat leg (`CastFromZone` with
/// `scoped_player`) re-parks the next generated seat leg (or unscoped
/// after-scope tail) after skipping consumed cast metadata. Returns false when
/// the first post-metadata node is a printed decline branch (owned by
/// `stash_declined_cast_fallback`, called first), when the gate is not a
/// scoped during-resolution cast, or when no continuation survives. A
/// positive-only `IfYouDo` gate is skipped without running it, so the declined
/// seat still offers the next opponent instead of ending the fan-out. The
/// clone is kept intact (no `apply_parent_chain_context`) so the next seat
/// keeps its own `controller`/`original_controller`/`scoped_player` binding.
pub(crate) fn stash_declined_player_scope_cast_remainder(
    state: &mut GameState,
    ability: &ResolvedAbility,
) -> bool {
    if !matches!(
        &ability.effect,
        Effect::CastFromZone { driver, .. } if driver.is_during_resolution()
    ) || ability.scoped_player.is_none()
    {
        return false;
    }
    let Some(first) = ability.sub_ability.as_ref() else {
        return false;
    };
    let Some(mut next) = cast_continuation_after_metadata(ability, first) else {
        return false;
    };
    // CR 608.2c: the printed decline branch is owned by
    // `stash_declined_cast_fallback` (called first); never double-park it.
    if super::should_resolve_subability_on_optional_decline(next) {
        return false;
    }
    while next
        .condition
        .as_ref()
        .is_some_and(|condition| condition.is_optional_effect_performed())
        && !super::should_resolve_subability_on_optional_decline(next)
    {
        let Some(after) = next.sub_ability.as_ref() else {
            return false;
        };
        let Some(descended) = cast_continuation_after_metadata(ability, after) else {
            return false;
        };
        next = descended;
    }
    crate::game::effects::append_to_pending_continuation(state, Some(next.clone()));
    true
}

/// CR 608.2g: the exact free spell-cast shape — free, no alternative cost, no
/// duration, a cast rather than a play — is cast while the granting ability
/// resolves. A paid, durational, alternate-cost or play grant is a
/// later-window permission instead.
fn is_free_immediate_cast(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::CastFromZone {
            without_paying_mana_cost: true,
            alt_ability_cost: None,
            duration: None,
            mode: crate::types::ability::CardPlayMode::Cast,
            ..
        }
    )
}

/// CR 608.2g + CR 115.1: an untargeted free cast from a graveyard ("you may
/// cast an instant or sorcery spell from your graveyard without paying its mana
/// cost" — Diviner of Mist; "… from that player's graveyard" — Sorcerous Squall)
/// names no card, so the card is chosen and cast while the ability resolves.
/// The parser marks the untargeted shape (`TargetChoiceTiming::Resolution`); a
/// "target … card" cast (Diluvian Primordial's "up to one target") is chosen on
/// the stack, and choosing none of it casts nothing.
fn is_free_immediate_graveyard_pick(ability: &ResolvedAbility) -> bool {
    ability.target_choice_timing == crate::types::ability::TargetChoiceTiming::Resolution
        && is_free_immediate_cast(&ability.effect)
        && matches!(
            &ability.effect,
            Effect::CastFromZone { target, .. } if target.extract_in_zone() == Some(Zone::Graveyard)
        )
}

/// The zone a resolving spell's "you may cast a spell from ... without paying its
/// mana cost" picks its card from, when that card is chosen as the spell resolves
/// (Baral's Expertise, Sorcerous Squall). `None` for a spell that offers a specific
/// card (Knowledge Exploitation, Memory Plunder's target).
pub(crate) fn resolution_pick_zone(spell: &ResolvedAbility) -> Option<Zone> {
    std::iter::successors(Some(spell), |node| node.sub_ability.as_deref()).find_map(|node| {
        let Effect::CastFromZone { target, .. } = &node.effect else {
            return None;
        };
        let zone = target.extract_in_zone()?;
        let picks = match zone {
            Zone::Hand => is_free_immediate_cast(&node.effect),
            Zone::Graveyard => is_free_immediate_graveyard_pick(node),
            _ => false,
        };
        picks.then_some(zone)
    })
}

/// CR 109.5 + CR 608.2d: the cards an open pick offers its controller now. The
/// stashed instruction is the one [`open_private_zone_cast_selection`] raised the
/// prompt with.
pub(crate) fn current_pick_candidates(
    state: &GameState,
    stash: &ResolvedAbility,
    source_zone: Zone,
) -> Vec<ObjectId> {
    match &stash.effect {
        Effect::CastFromZone { target, .. } => {
            compute_hand_pick_eligible(state, stash, target, source_zone)
        }
        _ => Vec::new(),
    }
}

/// CR 608.2d: A player can't choose an impossible option. An optional
/// untargeted free graveyard pick ([`is_free_immediate_graveyard_pick`]) with
/// nothing castable can't cast, so the "you may" is declined: accepting it would
/// record a performed cast and run an "If you do" rider anyway (Jarsyl, Dark
/// Age Scion intensifying with no spell of its intensity in the graveyard).
/// Unlike a subless hand pick, which stays offerable, this declines whatever
/// follows: graveyards are public zones (CR 400.2), so declining reveals
/// nothing. `None` when this ability is not such a pick.
pub(crate) fn graveyard_pick_eligible_is_empty(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<bool> {
    let Effect::CastFromZone { target, .. } = &ability.effect else {
        return None;
    };
    if !is_free_immediate_graveyard_pick(ability)
        || ability
            .targets
            .iter()
            .any(|t| matches!(t, TargetRef::Object(_)))
    {
        return None;
    }
    let (stash, stored_filter) = private_zone_pick_stash(state, ability, target, Zone::Graveyard);
    Some(compute_hand_pick_eligible(state, &stash, &stored_filter, Zone::Graveyard).is_empty())
}

/// CR 115.1 + CR 601.2c: "You may cast a spell ... from your hand without paying
/// its mana cost" (Electrodominance, Baral's Expertise) has no "target" word —
/// the spell is chosen at resolution from the granting player's hand via
/// `EffectZoneChoice`, not stack-time targeting.
fn open_private_zone_cast_selection(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    source_zone: Zone,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (stash, stored_filter) =
        private_zone_pick_stash(state, ability, target_filter, source_zone);
    let eligible = compute_hand_pick_eligible(state, &stash, &stored_filter, source_zone);

    if eligible.is_empty() {
        if source_zone == Zone::Library {
            let looked_at = looked_at_controller_library_cards(state, ability.controller);
            let _ = crate::game::effects::cascade::shuffle_to_bottom(
                state,
                &looked_at,
                ability.source_id,
                None,
                events,
            );
        }
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CastFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 202.3 + CR 608.2h: The "equal or lesser mana value" gate (Kellan, the
    // Kid) references the triggering spell's mana value via a dynamic
    // `QuantityExpr` whose referent (the trigger-event source) is only in scope
    // WHILE THIS ABILITY RESOLVES. The pick is completed at a later
    // `EffectZoneChoice` resume, by which point `current_trigger_event` is
    // cleared and the reference would read 0 and reject every cast. Freeze the
    // gate to a `Fixed` on the stashed ability now, while the trigger context is
    // live, so the resume's finalize-time re-evaluation is correct.
    crate::game::effects::append_to_pending_continuation(state, Some(Box::new(stash)));
    state.set_waiting_for(WaitingFor::EffectZoneChoice {
        prior_choices: Default::default(),
        performed_by: None,
        player: ability.controller,
        cards: eligible,
        count: 1,
        min_count: 0,
        up_to: true,
        source_id: ability.source_id,
        effect_kind: EffectKind::CastFromZone,
        zone: source_zone,
        destination: None,
        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
        enter_transformed: false,
        enters_under_player: None,
        enters_attacking: false,
        owner_library: false,
        track_exiled_by_source: false,
        face_down_in_exile: crate::types::ability::ExileConcealment::Public,
        // CR 708.2a: cast-from-zone selection is not a face-down entry.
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
        entry_withheld: None,
    });
    Ok(())
}

/// The continuation a private-zone pick stashes, and the frozen filter it
/// offers cards under. Shared by the opener and the CR 608.2d feasibility
/// predicate, so both read the same pool.
fn private_zone_pick_stash(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    source_zone: Zone,
) -> (ResolvedAbility, TargetFilter) {
    let mut stash = ability.clone();
    // CR 202.3 + CR 608.2h: Freeze before filtering so the private prompt's
    // eligibility test and its later cast consume the same concrete ceiling.
    snapshot_cast_from_zone_constraint_into_effect(state, ability, &mut stash);
    // CR 608.2h: a private-zone choice resumes after the resolving ability's
    // trigger/event context has expired. Persist the complete cast policy now,
    // while that context is still live, rather than retaining a live anaphor on
    // the stashed ability. A look-then-cast chain keeps its cards in the
    // library, so its parser-provided `ExiledBySource` anaphor must become the
    // published `LastRevealed` window before it is frozen. On selection,
    // `freeze_resolution_cast_filter(..., Some(card))` binds that window to the
    // selected `SpecificObject` while retaining every other filter leg.
    let stored_filter = if source_zone == Zone::Library {
        crate::game::filter::remap_exiled_by_source_for_looked_cards(target_filter)
    } else {
        target_filter.clone()
    };
    let stored_filter =
        freeze_resolution_cast_filter(state, ability, stored_filter, None).normalized();
    // A hand selection is normally a lingering permission (including a play,
    // durational, or alternate-cost grant). The exact free spell-cast shape is
    // the one exception: it must be offered and cast while this ability
    // resolves. Store that mechanism on the continuation, rather than inferring
    // it later from the target zone.
    let during_resolution = matches!(source_zone, Zone::Hand | Zone::Graveyard)
        && is_free_immediate_cast(&stash.effect);
    if let Effect::CastFromZone { target, driver, .. } = &mut stash.effect {
        *target = stored_filter.clone();
        if during_resolution {
            *driver = crate::types::ability::CastFromZoneDriver::DuringResolution;
        }
    }
    stash.clear_targets();
    (stash, stored_filter)
}

/// CR 608.2d + CR 601.2b + CR 601.2h: whether `card` could be cast right now
/// by the immediate resolution cast `ability` describes, previewed on an
/// isolated clone of the projection's flushed baseline. Shared by every
/// resolution-time pick so a card the caster could not cast is never offered.
/// A required additional cost with no payable non-mana part cannot be paid, so
/// the cast is impossible and the card is not offered; nor is one cast for an
/// alternative cost, or for free, whose total mana can't be paid at the lowest X it
/// allows (`spell_face_legality`). A printed mana cost is left to payment.
fn resolution_cast_is_possible(
    projection: &crate::game::casting::ResolutionCastProjection,
    ability: &ResolvedAbility,
    card: ObjectId,
) -> bool {
    projection.with_flushed_baseline(|baseline| {
        crate::game::casting_costs::resolution_required_residual_passes_before_targets(
            baseline,
            ability.controller,
            card,
        ) && private_resolution_cast_request(baseline, ability, card).is_some_and(|request| {
            projection
                .spell_face_legality(ability.controller, card, &request)
                .count()
                != 0
        })
    })
}

/// CR 608.2d: whether the immediate resolution cast `ability` describes could
/// cast `card` right now, with the instruction's cap frozen as the cast will
/// read it. Covers both free and paid (`FullCost`/`Alternative`) immediate
/// casts; used by optional-effect feasibility probes and the paid single-card
/// offer so an impossible cast is never offered. A free cast [`resolve`] makes now
/// whatever the driver ([`free_cast_resolves_now`]) is judged as one made now.
pub(crate) fn immediate_resolution_cast_is_possible(
    state: &GameState,
    ability: &ResolvedAbility,
    card: ObjectId,
) -> bool {
    let mut stash = ability.clone();
    snapshot_cast_from_zone_constraint_into_effect(state, ability, &mut stash);
    if free_cast_resolves_now(ability, state.objects.get(&card)) {
        if let Effect::CastFromZone { driver, .. } = &mut stash.effect {
            *driver = crate::types::ability::CastFromZoneDriver::DuringResolution;
        }
    }
    let projection = crate::game::casting::ResolutionCastProjection::new(state);
    resolution_cast_is_possible(&projection, &stash, card)
}

/// CR 608.2g: whether a free instruction bound to the single card `object` casts it (or,
/// for a Play instruction, plays it) as the ability resolves: the `DuringResolution`
/// driver, and any instruction with no duration for a card in a graveyard. The one
/// routing authority of [`resolve`] and the optional-effect feasibility probe.
fn free_cast_resolves_now(
    ability: &ResolvedAbility,
    object: Option<&crate::game::game_object::GameObject>,
) -> bool {
    let Effect::CastFromZone {
        without_paying_mana_cost: true,
        alt_ability_cost: None,
        driver,
        duration,
        mode,
        ..
    } = &ability.effect
    else {
        return false;
    };
    let driver_free_cast = driver.is_during_resolution()
        && !(mode.is_play()
            && object.map(resolution_play_route)
                == Some(ResolutionPlayRoute::LingeringFaceElection));
    let immediate_graveyard_free_cast =
        duration.is_none() && object.is_some_and(|object| object.zone == Zone::Graveyard);
    driver_free_cast || immediate_graveyard_free_cast
}

/// CR 608.2d + CR 118.9d: whether `ability` would have its single bound `card` cast for
/// free now, and that cast can't be made: no legal target, a prohibition, or a total cost
/// (Sphere of Resistance) the player can't pay. The free casts [`resolve`] makes another
/// way answer `false`: a window or a private pick filters its own cards, and a copy
/// already on the stack isn't cast through a permission.
pub(crate) fn single_free_cast_is_impossible(
    state: &GameState,
    ability: &ResolvedAbility,
    card: ObjectId,
) -> bool {
    let (Effect::CastFromZone { target, driver, .. }, Some(object)) =
        (&ability.effect, state.objects.get(&card))
    else {
        return false;
    };
    let looked_at_pick = object.zone == Zone::Library && target.references_exiled_by_source();
    free_cast_resolves_now(ability, Some(object))
        && driver.window_bounds().is_none()
        && cast_slot_group(ability).is_empty()
        && !looked_at_pick
        && !is_stack_spell_copy(state, card)
        && !immediate_resolution_cast_is_possible(state, ability, card)
}

/// CR 310.12b + CR 608.2c: the card a self-referential instruction ("you may cast it")
/// binds when it has no object target: the ability's source (Suspend, a defeated Siege).
pub(crate) fn self_ref_card(
    state: &GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
) -> Option<ObjectId> {
    (matches!(target, TargetFilter::SelfRef) && ability.self_ref_is_current(state))
        .then_some(ability.source_id)
}

/// CR 607.2a + CR 608.2g: Offer one card of the source's linked exile for a
/// paid cast while the ability resolves. `pool` is already narrowed to the
/// linked cards the clause's own filter admits, so the stashed cast keeps only
/// that residual filter: the link is proven by the pool, and re-reading it at
/// the later resume would consult a different linked-exile snapshot. An empty
/// pick casts nothing and leaves the cards exiled. CR 608.2d: only cards that
/// could be cast right now are offered; with none, the ability offers nothing.
fn open_linked_exile_cast_selection(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    pool: Vec<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let mut stash = ability.clone();
    snapshot_cast_from_zone_constraint_into_effect(state, ability, &mut stash);
    let residual = target_filter
        .without_exile_anaphor()
        .unwrap_or(TargetFilter::Any);
    if let Effect::CastFromZone { target, .. } = &mut stash.effect {
        *target = freeze_resolution_cast_filter(state, ability, residual, None).normalized();
    }
    stash.targets.clear();
    let projection = crate::game::casting::ResolutionCastProjection::new(state);
    let pool: Vec<ObjectId> = pool
        .into_iter()
        .filter(|id| resolution_cast_is_possible(&projection, &stash, *id))
        .collect();
    // The instruction completes once, at its outcome: here when nothing is
    // castable; otherwise the selected cast or the decline handler reports it.
    if pool.is_empty() {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CastFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }
    crate::game::effects::append_to_pending_continuation(state, Some(Box::new(stash)));
    state.set_waiting_for(WaitingFor::EffectZoneChoice {
        prior_choices: Default::default(),
        performed_by: None,
        player: ability.controller,
        cards: pool,
        count: 1,
        min_count: 0,
        up_to: true,
        source_id: ability.source_id,
        effect_kind: EffectKind::CastFromZone,
        zone: Zone::Exile,
        destination: None,
        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
        enter_transformed: false,
        enters_under_player: None,
        enters_attacking: false,
        owner_library: false,
        track_exiled_by_source: false,
        face_down_in_exile: crate::types::ability::ExileConcealment::Public,
        // CR 708.2a: cast-from-zone selection is not a face-down entry.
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
        entry_withheld: None,
    });
    Ok(())
}

/// CR 601.2a + CR 118.9: Cast a card from a zone without paying its mana cost.
///
/// Grants a `CastingPermission::ExileWithAltCost` on the target card(s),
/// following the same pattern as Discover (CR 701.57a). If the card is not
/// already in exile, it is moved there first — the casting pipeline expects
/// cards with exile-cast permissions to be in the exile zone.
///
/// After granting the permission, the resolver returns and the player receives
/// priority. They can then cast the card via the normal `GameAction::CastSpell`
/// flow, which handles target selection (CR 601.2c), modal choices, X costs,
/// additional costs, and all other casting steps.
///
/// CR 109.5 + CR 608.2f + CR 608.2g: `caster` selects the player who performs
/// the cast. It is resolved once here, before any target/candidate routing; an
/// unresolvable or dead caster emits `EffectResolved` and returns `Ok(())`
/// without casting or prompting. A `player_scope` seat leg keeps only its
/// pool-owner binding (`scoped_player`) while the printed controller acts
/// (`OriginalController`).
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // CR 109.5 + CR 608.2f + CR 608.2g: resolve the printed cast actor once,
    // before any target/candidate routing.
    let caster_filter = match &ability.effect {
        Effect::CastFromZone { caster, .. } => caster.clone(),
        _ => return Err(EffectError::MissingParam("CastFromZone".to_string())),
    };
    let actor = crate::game::targeting::resolve_effect_player_ref(state, ability, &caster_filter)
        .filter(|&player| crate::game::players::is_alive(state, player));
    let Some(actor) = actor else {
        // CR 109.5 + CR 608.2f + CR 608.2g: fail closed — never cast as the
        // wrong player. Mirrors the no-target no-op event shape below.
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CastFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    };
    let bound = (actor != ability.controller).then(|| {
        // CR 109.5 + CR 608.2f + CR 608.2g: bind the cast actor on a working
        // copy; `scoped_player` is deliberately preserved because it binds the
        // iterated pool owner (`Owned { ScopedPlayer }`), not the cast actor.
        let mut working = ability.clone();
        working.controller = actor;
        if working.original_controller.is_some() && working.original_controller != Some(actor) {
            working.original_controller = Some(actor);
        }
        working
    });
    resolve_with_bound_actor(state, bound.as_ref().unwrap_or(ability), events)
}

fn resolve_with_bound_actor(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let discarded = bind_discarded_cast(state, ability);
    let ability = discarded.as_deref().unwrap_or(ability);
    let (
        target_filter,
        without_paying,
        mode,
        cast_transformed,
        alt_ability_cost,
        constraint,
        duration,
        driver,
        mana_spend_permission,
        additional_cost,
    ) = match &ability.effect {
        Effect::CastFromZone {
            target,
            without_paying_mana_cost,
            mode,
            cast_transformed,
            alt_ability_cost,
            constraint,
            duration,
            driver,
            mana_spend_permission,
            additional_cost,
            ..
        } => (
            target,
            *without_paying_mana_cost,
            *mode,
            *cast_transformed,
            alt_ability_cost.clone(),
            constraint.clone(),
            duration.clone(),
            *driver,
            *mana_spend_permission,
            additional_cost.clone(),
        ),
        _ => return Err(EffectError::MissingParam("CastFromZone".to_string())),
    };
    // CR 608.2h: a per-spell ceiling that reads the game ("mana value less
    // than or equal to this creature's power" — Dreadhorde Arcanist, Helmut
    // Zemo) is determined ONCE, as this effect is applied, and every route
    // below consumes the frozen value. The two during-resolution single-card
    // routes used to carry the live `Ref` onto the cast, where it was
    // re-read at finalization without the source context and resolved to 0 —
    // so a Bolt with a real mana cost was rejected and stayed in the
    // graveyard (issue #4943; the lingering route already froze it).
    let constraint = freeze_cast_permission_constraint(state, ability, constraint);
    let window_bounds = driver
        .window_bounds()
        .filter(|_| without_paying && alt_ability_cost.is_none());

    // Collect target object IDs. CR 115.1: a tracked-set filter is a linked
    // reference whose members the chain published, so it binds INTRINSICALLY
    // (`tracked_set_cast_candidates`) and must not read whatever the chain seam
    // injected into `ability.targets`. Every other filter shape is a genuine
    // target list and keeps the announcement-time targets.
    let mut target_ids: Vec<_> = match target_filter {
        TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. } => {
            tracked_set_cast_candidates(state, ability, target_filter, window_bounds)
        }
        // CR 400.7 + CR 603.7c: a delayed cast-from-zone whose pinned referent
        // became a new object casts nothing. This `_` arm is THE single read
        // through which a pinned referent flows into this resolver.
        //
        // The plan pre-flagged this file as a possible STOP because of its three
        // `scoped_ability.targets = …` assignments (`:112`, `:444`, `:517`) and
        // `fallback.targets = ability.targets.clone()` (`:257`). Re-read at the
        // source, none of those is a read of the pinned referent: all three
        // `scoped_ability` sites WRITE a freshly-derived id list onto a throwaway
        // clone purely to scope a `FilterContext`, and their inputs
        // (`deduped`, `candidate_ids`, `target_ids`) are already downstream of
        // this arm. `:257` is chain-context propagation onto a declined-optional
        // fallback ability, not a target resolution. So the flat substitution
        // does apply here, at exactly one site.
        _ => ability
            .live_object_targets(state)
            .iter()
            .filter_map(|t| {
                if let TargetRef::Object(id) = t {
                    Some(*id)
                } else {
                    None
                }
            })
            .collect(),
    };

    // CR 400.7 + CR 603.7c + CR 603.7b: the trigger fired and resolved; it cast
    // nothing. EARLY RETURN IS MANDATORY, and its placement immediately below
    // the read is load-bearing: EVERY branch between here and the end of this
    // function keys on `target_ids.is_empty()` and re-binds to a DIFFERENT set
    // of objects — the linked-exile scan (`:432`), the `last_revealed` library
    // scan (`:467`), and the `SelfRef` source fallback (`:570`). Letting the
    // substitution above empty the list without returning would hand the cast to
    // one of those pools instead of doing nothing.
    //
    // Mirrors the existing "No targets resolved — nothing to cast" exit below,
    // including its `EffectKind::CastFromZone` literal, so both no-op paths emit
    // the same event.
    if (discarded.is_some() && target_ids.is_empty())
        || ability.pinned_object_targets_all_stale(state)
    {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CastFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 601.2c + CR 608.2g: the head slot of a multi-slot free cast (Finale of
    // Promise) resolves every slot of its instruction as one cast window.
    let slot_links = cast_slot_group(ability);
    if !slot_links.is_empty() {
        return resolve_cast_slot_group(state, ability, target_ids, &slot_links, events);
    }

    // CR 701.20e + CR 608.2c: Look-then-cast chains (Kiora) inject the legal
    // looked-at library cards as targets at the chain seam
    // (`inject_last_revealed_targets`), already filtered through this cast
    // filter's `ExiledBySource`→`LastRevealed` remap. Explicitly-supplied
    // targets from ordinary CastFromZone paths (graveyard/exile free-cast,
    // Bring to Light, Urza) must NOT be re-filtered through that remap, which
    // would drop every target not in `last_revealed_ids`. The remap therefore
    // only applies on the empty-target fallback below.
    let mut used_last_revealed_library_fallback = false;
    // CR 607.2a: the pool below came from the source's linked exile, not from
    // a declared target — an untargeted "a card exiled with ~" is chosen at
    // resolution from that pool.
    let mut pool_is_linked_exile = false;
    if target_filter.references_exiled_by_source()
        && matches!(
            driver,
            crate::types::ability::CastFromZoneDriver::ResolutionWindow { .. }
        )
    {
        let exact_bound_batch = !target_ids.is_empty()
            && ability.targets.len() == ability.target_incarnations.len()
            && ability
                .targets
                .iter()
                .zip(&ability.target_incarnations)
                .all(
                    |(target, pin)| matches!(target, TargetRef::Object(id) if *id == pin.object_id),
                );
        // A paused producer such as ForEachCategory publishes its exact
        // resolution batch through the active chain set before this parked
        // cast continuation resumes. Consume that set instead of reopening the
        // source-wide exile ledger; permanent sources may retain older links.
        // An incarnation-pinned target batch was already bound at the consumer
        // seam and can span several player-scope publishes or follow a later
        // producer barrier, so it remains the stronger exact authority.
        if !exact_bound_batch {
            match resolution_window_linked_batch_candidates(state, ability.source_id) {
                Some(active_batch) => {
                    // CR 608.2c: an active producer owns even an empty batch;
                    // do not reopen an earlier linked-exile ledger in that case.
                    target_ids = active_batch;
                }
                None if matches!(
                    driver,
                    crate::types::ability::CastFromZoneDriver::ResolutionWindow {
                        bounds: crate::types::ability::ResolutionCastWindow {
                            pool: crate::types::ability::ResolutionCastPool::SourceLinked,
                            ..
                        }
                    }
                ) && target_ids.is_empty() =>
                {
                    // CR 607.2a + CR 608.2g: a source-anchored plural anaphor can
                    // open a one-card resolution window over the source's durable
                    // linked-exile ledger (Evercoat Ursine). Use that ledger only
                    // when no current-resolution batch was published.
                    if let ExiledBySourceBinding::LinkedExile(ids) =
                        exiled_by_source_fallback_binding(state, ability, target_filter)
                    {
                        target_ids = ids;
                    }
                }
                None => {}
            }
        }
    }
    if target_ids.is_empty()
        && target_filter.references_exiled_by_source()
        && !matches!(
            driver,
            crate::types::ability::CastFromZoneDriver::ResolutionWindow { .. }
        )
    {
        match exiled_by_source_fallback_binding(state, ability, target_filter) {
            ExiledBySourceBinding::LinkedExile(ids) => {
                pool_is_linked_exile = !ids.is_empty();
                target_ids = ids;
            }
            ExiledBySourceBinding::LookedAtLibrary(ids) => {
                used_last_revealed_library_fallback = true;
                target_ids = ids;
            }
        }
    }

    // CR 601.3: The exile-set anaphor ("… from among them", "…
    // from among the exiled cards") is a LINKED reference, never a targeted
    // one — its object ids reach this effect implicitly, forwarded by the
    // chain seam that resolved the exile step (`Effect::ExileTop`'s sub-ability
    // hand-off in `effects::resolve_ability_chain`). That seam forwards EVERY
    // exiled card, because it cannot know which of them this instruction
    // describes. The permission granted below is what "a rule or effect allows
    // that player to cast" (CR 601.3), so the clause's own filter — the card
    // type gate on "cast instant and sorcery spells" / "up to two sorcery
    // spells" / "a Vehicle or artifact creature spell" — must still be applied
    // to the forwarded set. Without this, the type leg the parser composes onto
    // the `ExiledBySource` anaphor is inert at runtime and every exiled card
    // becomes castable (issue #6960; the mana-value axis already survives via
    // the `CastPermissionConstraint`).
    //
    // Placed HERE, immediately after `target_ids` is final and ABOVE every
    // downstream router (the private-library one-shot, the per-opponent fanout
    // window, and the `driver_free_cast` / `immediate_graveyard_free_cast`
    // single-target casts), so the gate is universal rather than partial: those
    // routers return early, and `immediate_graveyard_free_cast` in particular
    // carries no driver requirement, so a set filtered only below them would
    // leave the type gate unapplied on whichever path fires first.
    //
    // Scoped to `references_exiled_by_source()` — the one filter class whose
    // ids are chain-forwarded rather than chosen. Explicitly targeted grants
    // (Emry, Bring to Light, Urza) were validated when their target was
    // declared and must not be re-filtered here. The no-target fallback above
    // populates `target_ids` from the live exile links and has already applied
    // the whole filter to them, so re-testing the residual here is idempotent.
    if !target_ids.is_empty() && target_filter.references_exiled_by_source() {
        // CR 607.2a + CR 608.2g: this filter denotes a source-linked pool,
        // including the exact batch forwarded by an earlier exile instruction.
        // Explicit chosen targets use their own target filter instead.
        pool_is_linked_exile = !used_last_revealed_library_fallback
            && target_ids.iter().all(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|object| object.zone == Zone::Exile)
            });
        // Apply the clause's OWN legs only. `without_exile_anaphor`
        // discharges the `ExiledBySource` leg the seam already satisfied and
        // returns what is left of the tree, preserving its `And`/`Or` structure
        // (Sanwell's `And[Or[Vehicle, artifact creature], ExiledBySource]`
        // residualizes to the bare `Or`). Re-evaluating the anaphor here would be
        // actively wrong: on a triggered ability `filter::ExiledBySource` reads
        // the trigger's `linked_exile_snapshot`, captured before this ability's
        // own exile step ran, so every forwarded id would be dropped and the
        // grant would become a total no-op. `None` means the filter was nothing
        // *but* the anaphor (Hellcarver Demon, Improvisation Capstone, and every
        // other bare-`ExiledBySource` row) — those keep the full forwarded set.
        if let Some(own_filter) = target_filter.without_exile_anaphor() {
            // The residual applies to the spell that will be cast, not its
            // unchosen front.  Projecting through this same policy admits a
            // back-only member while keeping a front-only or zero-face sibling
            // observable to the gate. CR 701.18b: a Play grant also admits a
            // member it may play as a land (Kayla's Music Box: "play cards you
            // own exiled with ~"), so the policy carries the instruction's mode
            // and the land leg keeps an exiled land the residual accepts. A
            // modal card's land back is admitted only where the downstream
            // grant keeps this frozen face policy (the resolution window, which
            // re-judges every face at election). A lingering permission cannot
            // confine itself to the land back, so admitting it there would
            // authorize the card's spell front too (CR 601.3: The Omenkeel's
            // land-only grant and Bala Ged Recovery); such routes admit only a
            // land card as it is.
            let face_policy = crate::types::ability::ResolutionCastFacePolicy::new(
                freeze_resolution_cast_filter(state, ability, own_filter, None),
                ability.source_id,
                ability.controller,
                freeze_cast_permission_constraint(state, ability, constraint.clone()),
            )
            .with_play_mode(mode);
            let land_admission = match driver {
                crate::types::ability::CastFromZoneDriver::ResolutionWindow { .. } => {
                    crate::game::casting::resolution_land_card_admission
                }
                crate::types::ability::CastFromZoneDriver::LingeringPermission { .. }
                | crate::types::ability::CastFromZoneDriver::DuringResolution => {
                    crate::game::casting::resolution_land_front_card_admission
                }
            };
            target_ids.retain(|id| {
                let spell =
                    crate::game::casting::resolution_spell_face_admission(state, *id, &face_policy);
                // CR 719.3: a grant for later doesn't offer the prototyped form, so
                // `LingeringPermission` must not admit a card for that form alone.
                // `DuringResolution` also grants for later when several cards are
                // bound (`single_resolution_card`). That grant keeps the mana value
                // limit, which still refuses a normal form over it.
                let castable = match driver {
                    crate::types::ability::CastFromZoneDriver::ResolutionWindow { .. }
                    | crate::types::ability::CastFromZoneDriver::DuringResolution => spell.count(),
                    crate::types::ability::CastFromZoneDriver::LingeringPermission { .. } => {
                        spell.printed_face_count()
                    }
                };
                castable != 0 || land_admission(state, *id, &face_policy)
            });
        }
    }

    // The usual no-target fallback above observes the raw chain shape. Optional
    // look-cast frames may instead arrive with the same looked-at cards already
    // injected as resolved targets; both forms carry exactly the private-library
    // candidate set and must use the same one-shot choice.
    let library_candidates_from_last_revealed = used_last_revealed_library_fallback
        || (target_filter.references_exiled_by_source()
            && !state.last_revealed_ids.is_empty()
            && !target_ids.is_empty()
            && target_ids.iter().all(|id| {
                state.last_revealed_ids.contains(id)
                    && state
                        .objects
                        .get(id)
                        .is_some_and(|object| object.zone == Zone::Library)
            }));

    // CR 608.2g: a self-library peek's "may cast one from among them" choice
    // is made during the resolving ability, from the exact private look window.
    // The library route snapshots the constraint while trigger context is live,
    // then uses the typed one-shot resolution-cast cleanup rather than granting
    // an exile permission.
    if driver.is_during_resolution()
        && without_paying
        && alt_ability_cost.is_none()
        && library_candidates_from_last_revealed
    {
        return open_private_zone_cast_selection(
            state,
            ability,
            target_filter,
            Zone::Library,
            events,
        );
    }

    // CR 608.2g + CR 202.3: the "… from among them" BATCH form. The
    // referent set was produced by an earlier instruction of this same
    // resolution and the casts happen inside it — "the currently resolving spell
    // or ability continues to resolve, which may include casting other spells
    // this way", and "no other spells can normally be cast … during resolution"
    // (CR 608.2g). There is therefore no later priority window in which a
    // lingering permission could be exercised, which is exactly what every
    // published ruling for this class says ("you can't wait to cast them later
    // in the turn"). Route it to the interactive free-cast window instead of
    // `grant_lingering_permissions`.
    //
    // Placed ABOVE `driver_free_cast` / `immediate_graveyard_free_cast`: those
    // gates fire on a SINGLE resolved target with no driver requirement, so a
    // batch that happens to have exactly one legal member would otherwise be
    // cast unconditionally instead of being offered through the window (and the
    // window's cast-count/budget bounds would be skipped).
    //
    // An EMPTY batch is deliberately excluded: the instruction produced nothing
    // to cast, and the established empty-target tail below (the hand /
    // `LastRevealed` selection fallbacks and the "No targets resolved" exit,
    // which emits `EffectKind::CastFromZone`) stays the single authority for
    // that case.
    if let Some(bounds) = window_bounds.filter(|_| !target_ids.is_empty()) {
        return open_resolution_cast_window(
            state,
            ability,
            target_filter,
            constraint.as_ref(),
            bounds,
            mode,
            target_ids,
            events,
        );
    }

    // CR 310.12b + CR 608.2c: "exile it, then you may cast it transformed" —
    // the SelfRef filter resolves to the source object itself. When
    // `ability.targets` is empty (no pre-selected target, as is typical for
    // Siege defeat and Suspend self-cast triggers), fall back to the source
    // directly so the card can be cast during resolution rather than silently
    // staying in exile.
    if target_ids.is_empty() {
        target_ids.extend(self_ref_card(state, ability, target_filter));
    }

    if target_ids.is_empty() {
        if let Some(source_zone) = target_filter.extract_in_zone() {
            // CR 608.2g: an untargeted free graveyard cast is picked while this
            // ability resolves, the way a free cast "from your hand" is.
            if source_zone == Zone::Hand || is_free_immediate_graveyard_pick(ability) {
                return open_private_zone_cast_selection(
                    state,
                    ability,
                    target_filter,
                    source_zone,
                    events,
                );
            }
        }
        // CR 701.20a + CR 608.2c: "Draw three cards and reveal them. You may cast
        // one of them" (Mad Wizard's Lair) leaves the revealed cards in hand;
        // `LastRevealed` must open a hand selection among them, not resolve to
        // `.first()` or filter them out via the library-only reveal injector.
        if matches!(target_filter, TargetFilter::LastRevealed)
            && state.last_revealed_ids.iter().any(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.zone == Zone::Hand)
            })
        {
            return open_private_zone_cast_selection(
                state,
                ability,
                target_filter,
                Zone::Hand,
                events,
            );
        }
        // No targets resolved — nothing to cast.
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CastFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 608.2g: A `DuringResolution` cast-from-zone casts the single resolved
    // target, for free, AS THE GRANTING ABILITY RESOLVES — the card goes onto
    // the stack immediately rather than being deferred to a lingering
    // permission the player acts on at a later priority window. Two producers
    // share this path:
    //
    //   - CR 702.62a + CR 702.62d: Suspend's last-time-counter ability casts
    //     the card it is attached to (the single resolved target IS the
    //     ability's source). Issue #1520: accepting the optional "cast it?"
    //     prompt appeared to do nothing because only a permission was stamped —
    //     the spell was never put on the stack, and a sorcery like Treasure
    //     Cruise was additionally blocked by the sorcery-speed timing gate at
    //     upkeep.
    //   - CR 701.23 + CR 608.2g (tutor-and-cast): Bring to Light tutors a card into the
    //     controller's OWN exile, then "you may cast it without paying its mana
    //     cost." The tutored card is NOT the source (target != source) and sits
    //     in the controller's own exile, so the Suspend-specific
    //     `target == source` defense and the foreign-graveyard defense below
    //     both miss it. Issue #2880: it fell to `grant_lingering_permissions`,
    //     which stamped an indefinite `ExileWithAltCost { duration: None }` —
    //     a free-cast permission that persists forever instead of being a
    //     one-shot resolution offer.
    //
    // Drive the cast immediately through the same cast-during-resolution
    // authority Cascade/Discover use (`initiate_cast_during_resolution`).
    //
    // The router reads the EXPLICIT `driver` discriminator
    // (`CastFromZoneDriver::DuringResolution`), NOT `duration`. `duration` is
    // CR 611.2a permission-expiry and says nothing about the casting mechanism;
    // routing on it conflated two axes. The structural-shape guard here
    // (`without_paying` + no alt-cost + single target) gates only the DIRECT
    // free-cast path: when it holds, the during-resolution cast of that single
    // card is free, since `initiate_cast_during_resolution` defaults a `None`
    // `alt_mana_cost` to zero. A `DuringResolution` body is NOT universally a
    // free cast, though — when the body carries an `alt_ability_cost` (The Face
    // of Boe's borrowed Suspend cost, CR 118.9 + CR 702.62a), this guard's
    // `alt_ability_cost.is_none()` clause fails and the cast is routed through
    // the resolution-time hand pick (`complete_hand_pick_cast_from_zone`), which
    // threads the resolved non-zero `alt_mana_cost` into
    // `initiate_cast_during_resolution`. The Suspend-era
    // `target == source` clause is intentionally dropped: every existing
    // `DuringResolution` producer (Suspend) uses `target: SelfRef`, so
    // `target == source` still holds for them, and the tutor-and-cast producer
    // (Bring to Light, `target != source` but in the controller's own exile)
    // must reach this path.
    //
    // CR 702.88a + CR 608.2g: Rebound's next-upkeep recast offer (issue
    // #6461) is a `DuringResolution` driver like Suspend's last-counter
    // cast — the "you may cast this card from exile" instruction names no
    // duration, so it executes AS the delayed trigger resolves. The
    // `UntilEndOfTurn` lingering permission this used to grant let the
    // recast happen at any later priority window, and left rebounding
    // SORCERY recasts to face the sorcery-speed gate at upkeep; both are
    // fixed by routing through this path (the CR 608.2g timing bypass is
    // armed by the resolution-cast cleanup marker).
    //
    // Nashi/Jeleva-style "you may cast [other] exiled cards" (target != source,
    // an `ExiledBySource` filter, or a stated duration) are also
    // `LingeringPermission`: the controller casts them during the granting
    // effect's own priority window. A duration-free paid cast with a non-mana
    // alternative cost (Amped Raptor) is `DuringResolution` and is offered below.
    //
    // CR 701.18b + CR 608.2g + CR 305.2a: a free, no-duration single-card PLAY
    // instruction (Hideaway's "you may play the exiled card without paying its
    // mana cost"; Djinn of Wishes' "you may play that card without paying its
    // mana cost") is a `DuringResolution` producer too: the card is played as
    // the ability resolves — cast if it is a spell, played as a land if it is a
    // land — never deferred to a later priority window ("You can't play it later
    // in the turn", Djinn of Wishes ruling). `resolution_play_route` picks the
    // route per card. CR 712.8b + CR 712.9: a spell//land modal card takes the
    // resolution-owned face election (`ResolutionPlayRoute::ElectFace`): the
    // player casts its spell face or plays its land face, each by its own
    // legality. A land//land modal card keeps the lingering grant
    // (`ResolutionPlayRoute::LingeringFaceElection`) until a resolution-owned
    // land//land election exists (follow-up); with this gate suppressed it
    // falls past the paid branch (`!without_paying`) and the per-opponent
    // fanout (`per_player_target_fanout_population`) to `grant_lingering_permissions`,
    // exactly as the lingering driver does.
    let single_card = single_resolution_card(&target_ids);
    let play_route = single_card
        .filter(|_| mode.is_play())
        .and_then(|id| state.objects.get(&id))
        .map(resolution_play_route);

    // CR 608.2g: A targeted immediate free-cast of a card in a graveyard must
    // be driven DURING resolution — the controller chooses whether to cast as
    // this effect resolves (Torrential Gearhulk / Memory Plunder / Toshiro
    // class). A lingering `ExileWithAltCost` grant is wrong here:
    //   - opponent-graveyard targets are inert on the graveyard cast surface
    //     (issue #2884 — accepting did nothing);
    //   - own-graveyard targets defer the cast to a later priority window,
    //     which violates CR 608.2g for resolution-time "you may cast" with no
    //     standing duration (issue #852).
    // Timed grants (`duration: Some(_)`) stay on the lingering permission path
    // (Emry, Urza-class deferred play). A PAID chosen graveyard card (Ogre
    // Battlecaster, Helmut Zemo, Toshiro Umezawa) is not routed by this guard:
    // its during-resolution offer is the paid branch below, reached through
    // the `DuringResolution` driver the parser now stamps on that shape
    // (issue #8775).
    //
    // `play_route` is never `LingeringFaceElection` here: this gate requires the
    // Graveyard, which `resolution_play_route` excludes from that route by
    // construction. Both gates (`driver_free_cast` and `immediate_graveyard_free_cast`)
    // live in `free_cast_resolves_now`.
    let free_cast_now =
        single_card.is_some_and(|id| free_cast_resolves_now(ability, state.objects.get(&id)));

    // CR 608.2g + CR 609.4b: paid during-resolution cast of a CHOSEN target. The
    // caster pays the real printed cost as the granting ability resolves; the mana
    // is any-type when `mana_spend_permission` is `Some` (Quistis Trepe, Tinybones
    // the Pickpocket) and NORMAL mana at the printed cost when it is `None`
    // (Conduit of Worlds: "Choose target nonland permanent card in your graveyard
    // … you may cast that card."). Both thread `ResolutionCastCost::FullCost`
    // through `initiate_cast_during_resolution`, which defaults a `None`
    // permission to normal mana. Offered accept/decline. Replaces the wrong
    // lingering-permission path (#2884: the offer was inert on opponent-graveyard
    // targets, and own-graveyard targets deferred the cast to a later priority
    // window instead of a resolution-time offer).
    //
    // CR 608.2g: during-resolution timing is a property of the resolving
    // INSTRUCTION (the `DuringResolution` driver, set by the parser from a paid
    // chosen-target "you may cast that card" with no lingering duration), NOT of
    // the chosen card's zone. This gate therefore accepts any castable
    // non-battlefield origin — graveyard (Conduit), hand, exile, or library — rather
    // than requiring `Zone::Graveyard`; `initiate_cast_during_resolution` casts
    // the card from whichever zone it currently occupies. Emry's "you may cast
    // that card THIS TURN" carries `duration: Some(_)` and is lowered to
    // `LingeringPermission` by the parser, so it never reaches this branch.
    // CR 607.2a + CR 608.2g: a PAID during-resolution cast of one card of the
    // source's linked exile ("you may cast an instant or sorcery card exiled
    // with this Saga, and mana of any type can be spent to cast that spell" —
    // Summon: Esper Valigarmanda). Nothing was targeted, so the caster picks
    // the card from that pool as the ability resolves (or picks none), then
    // pays its printed cost; it is never a lingering permission over the pool.
    if pool_is_linked_exile
        && !without_paying
        && driver.is_during_resolution()
        && alt_ability_cost.is_none()
        && duration.is_none()
        && !target_ids.is_empty()
    {
        return open_linked_exile_cast_selection(state, ability, target_filter, target_ids, events);
    }

    // CR 118.9: the paid offer also carries a non-mana alternative cost paid
    // instead of the printed cost (Amped Raptor, The Infamous Cruelclaw,
    // Bismuth Mindrender); a keyword-borrowed cost (The Face of Boe) is the
    // hand pick's.
    let paid_alternative_cost = alt_ability_cost
        .as_ref()
        .filter(|cost| !matches!(cost, AbilityCost::KeywordCostOfCastSpell { .. }));
    let paid_during_resolution_cast = !without_paying
        && driver.is_during_resolution()
        && (alt_ability_cost.is_none() || paid_alternative_cost.is_some())
        && duration.is_none()
        && target_ids.len() == 1
        && state.objects.get(&target_ids[0]).is_some_and(|o| {
            matches!(
                o.zone,
                Zone::Graveyard | Zone::Hand | Zone::Exile | Zone::Library
            )
        });
    if paid_during_resolution_cast {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CastFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        // CR 118.3 + CR 608.2g: an alternative cost the caster can't pay leaves
        // no cast to offer; the card stays where it is. CR 709.3a: a cost that
        // reads the spell's mana value is judged per electable face, so a split
        // card is offered when a half it may cast from here is payable.
        if paid_alternative_cost.is_some_and(|cost| {
            !crate::game::casting::resolution_spell_face_mana_values(state, target_ids[0])
                .into_iter()
                .any(|mana_value| {
                    crate::game::costs::can_pay(
                        state,
                        ability.controller,
                        target_ids[0],
                        &crate::game::casting_costs::concretize_spell_mana_value_cost(
                            cost, mana_value,
                        ),
                        &crate::game::costs::PaymentScope::Activation {
                            excluded_sources: &HashSet::new(),
                            ability_index: None,
                            grant_payment: None,
                        },
                    )
                })
        }) {
            return Ok(());
        }
        // CR 118.9d + CR 601.2f: `ResolutionCastCost::Alternative` has no slot for
        // an additional cost or a mana concession, so an offer pairing either with
        // a non-mana alternative cost would cast for less than the card says. No
        // printed card prints the pair; such an offer fails closed rather than
        // dropping a cost.
        if paid_alternative_cost.is_some()
            && (additional_cost.is_some() || mana_spend_permission.is_some())
        {
            return Ok(());
        }
        // CR 608.2d + CR 305.1 + CR 601.2c: A player can't choose an option that's
        // illegal or impossible. A land is never a spell, a spell with no legal target
        // or under a casting prohibition/restriction cannot be cast — so no offer
        // opens, the instruction casts nothing, and the chained "If you don't"
        // directive runs from the decline path. Probe on the same resolution-cast
        // projection the cast itself uses; paying the cost is judged at accept
        // (this does not test mana affordability, matching every paid offer).
        if !immediate_resolution_cast_is_possible(state, ability, target_ids[0]) {
            return Ok(());
        }
        // Mint before publishing the offer. The ID is cleanup authority, not a
        // presentation detail of the selected card/source.
        let offer_id = state.allocate_resolution_cast_offer_id();
        state.set_waiting_for(WaitingFor::CastOffer {
            player: ability.controller,
            kind: crate::types::game_state::CastOfferKind::GraveyardPaidCast {
                hit_card: target_ids[0],
                mana_spend_permission,
                graveyard_replacement: cast_from_zone_graveyard_destination(ability),
                // CR 608.2c + CR 611.2a: the gains-modifications rider rides
                // the offer → accept request → elected `ExileWithAltCost`
                // permission; `selected_exile_alt_cost_permission_enters_with_
                // modifications` is the single reader and the finalize
                // application (`casting_costs.rs`) is its only application
                // point.
                enters_with_modifications: cast_from_zone_enters_with_modifications(ability),
                cast_transformed,
                // CR 601.2b: "by paying {R}{R} in addition to its other costs"
                // rides the offer and is charged on accept (Ogre Battlecaster).
                additional_cost,
                alternative_cost: paid_alternative_cost.cloned(),
                cleanup: crate::types::ability::ResolutionCastCleanup {
                    source_id: ability.source_id,
                    offer_id: Some(offer_id),
                    face_policy: crate::types::ability::ResolutionCastFacePolicy::new(
                        freeze_resolution_cast_filter(
                            state,
                            ability,
                            target_filter.clone(),
                            Some(target_ids[0]),
                        ),
                        ability.source_id,
                        ability.controller,
                        constraint.clone(),
                    ),
                    exiled_misses: Vec::new(),
                    reject_action: crate::types::ability::ResolutionMvRejectAction::RemainExiled,
                    success_action:
                        crate::types::ability::ResolutionCastSuccessAction::BottomMisses,
                    delayed_trigger_receipts: Vec::new(),
                    // CR 603.2h + CR 601.2i: carried to the commit; spent only if the spell becomes cast.
                    indicated_action: crate::game::triggers::indicated_action_for(ability)
                        .map(Box::new),
                },
            },
        });
        return Ok(());
    }

    // CR 608.2g + CR 115.1a: A per-opponent fanout has already chosen its
    // player/object pairs as the trigger went on the stack. After resolution
    // revalidation only the surviving object ids remain, so hand them to the
    // existing free-cast window as an exact pool: do not rescan graveyards and
    // do not substitute another card from the same opponent. The window's
    // re-offer pipeline casts selected spells one at a time without priority.
    let is_per_opponent_fanout =
        crate::game::ability_utils::per_player_target_fanout_population(ability)
            == Some(&crate::types::ability::PlayerFilter::Opponent);
    let graveyard_destination = cast_from_zone_graveyard_destination(ability);
    // CR 608.2c + CR 611.2a: snapshot the gains-modifications rider from the
    // ORIGINAL ability — the clone's `sub_ability` is cleared below when the
    // destination rider is translated, so a snapshot taken after the clear
    // would drop the rider (Strago and Relm class).
    let enters_with_modifications = cast_from_zone_enters_with_modifications(ability);
    if driver.is_during_resolution()
        && without_paying
        && alt_ability_cost.is_none()
        && is_per_opponent_fanout
        && !target_ids.is_empty()
    {
        let count = u8::try_from(target_ids.len()).ok();
        let zones = vec![Zone::Graveyard];
        let face_policy = crate::types::ability::ResolutionCastFacePolicy::new(
            freeze_resolution_cast_filter(state, ability, target_filter.clone(), None),
            ability.source_id,
            ability.controller,
            freeze_cast_permission_constraint(state, ability, constraint.clone()),
        );
        let mut window = ability.clone();
        window.effect = Effect::FreeCastFromZones {
            // CR 608.2c: one cast per surviving pair, as printed ("for each
            // opponent, you may cast up to one target instant or sorcery card
            // from that player's graveyard"). `u8::try_from(..).ok()`
            // is not a lossy truncation here: a pool that does not fit a `u8`
            // maps to `None`, the unbounded form, whose only bound is the pool
            // itself — exactly the intended "cast one from each opponent"
            // semantics. The old `unwrap_or(u8::MAX)` would instead have capped
            // such a fanout at 255 casts.
            count,
            max_total_mv: None,
            filter: target_filter.clone(),
            zones: zones.clone(),
            // The CastFromZone rider is stored as a sequential ParentTarget
            // sub-ability; FreeCastWindow carries its exact destination as
            // per-cast metadata instead of installing a source-global effect.
            graveyard_replacement: graveyard_destination.clone(),
        };
        // The rider has been translated into the window's per-cast metadata;
        // retaining it would run a second destination move after the window.
        window.sub_ability = None;
        window.set_unpinned_targets(target_ids.drain(..).map(TargetRef::Object).collect());
        return super::free_cast_from_zones::resolve_with_face_policy(
            state,
            &window,
            super::free_cast_from_zones::FreeCastWindowRequest {
                count,
                max_total_mv: None,
                zones,
                graveyard_replacement: graveyard_destination,
                enters_with_modifications,
                face_policy,
            },
            events,
        );
    }

    if free_cast_now {
        // CR 608.2g: both gates require `alt_ability_cost.is_none()`, so the
        // pre-targeted free-cast path never carries a borrowed keyword cost —
        // The Face of Boe (alt=Some) reaches the hand-pick path instead.
        if is_stack_spell_copy(state, target_ids[0]) {
            return cast_stack_spell_copy_during_resolution(state, ability, target_ids[0], events);
        }
        return match play_route {
            // CR 701.18b + CR 305.9: a Play instruction plays a land card as a land.
            Some(ResolutionPlayRoute::PlayLand) => {
                play_land_during_resolution_instruction(state, ability, target_ids[0], events)
            }
            // CR 701.18b + CR 712.8b + CR 712.9: a spell//land modal card
            // elects its spell face or its land face under a Play policy.
            Some(ResolutionPlayRoute::ElectFace) => {
                let request =
                    resolution_play_request_for_single_target(state, ability, target_ids[0]);
                cast_resolution_request_during_resolution(
                    state,
                    ability,
                    target_ids[0],
                    request,
                    events,
                )
            }
            // CR 608.2g: everything else is cast under a Cast policy, which
            // never admits a land face. `LingeringFaceElection` never reaches
            // here: `driver_free_cast` excludes it, and
            // `immediate_graveyard_free_cast` requires the Graveyard, where
            // `resolution_play_route` never returns it.
            Some(ResolutionPlayRoute::CastSpell)
            | Some(ResolutionPlayRoute::LingeringFaceElection)
            | None => cast_single_target_during_resolution(
                state,
                ability,
                target_ids[0],
                constraint.clone(),
                cast_transformed,
                None,
                events,
            ),
        };
    }

    match grant_lingering_permissions(state, ability, &target_ids, events)? {
        LingeringPermissionGrantResult::Immediate => {
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::CastFromZone,
                source_id: ability.source_id,
                subject: None,
            });
        }
        LingeringPermissionGrantResult::ExileDeliveryComplete => {}
        // CR 614.1 + CR 616.1: A current-zone-to-Exile delivery may park for
        // replacement ordering. Its typed batch completion records the
        // permission and emits `EffectResolved` only after the delivery settles,
        // so this resolver must not run either tail early.
        LingeringPermissionGrantResult::NeedsChoice => {
            return Ok(());
        }
    }

    Ok(())
}

/// The cards an unbound "the exiled card" instruction binds, by authority.
pub(crate) enum ExiledBySourceBinding {
    /// CR 406.6 + CR 607.2a: the source's linked exiled cards (narrowed to this
    /// resolution's own exile when it produced one) that match the filter.
    LinkedExile(Vec<ObjectId>),
    /// CR 701.20e: a look-then-cast chain's looked-at library cards
    /// (`last_revealed_ids`), which the parser still binds to `ExiledBySource`.
    LookedAtLibrary(Vec<ObjectId>),
}

/// CR 406.6 + CR 607.2a + CR 608.2c (+ CR 701.20e for the look-cast library
/// form): the cards an unbound `ExiledBySource` cast/play instruction binds as
/// it resolves. The single binding authority read by [`resolve`] (no-target,
/// non-`ResolutionWindow` arm) and by the optional-effect feasibility probe, so
/// the probe asks about exactly the cards resolution would act on. Its empty
/// `LinkedExile` verdict is read through [`exiled_card_link_is_empty`].
pub(crate) fn exiled_by_source_fallback_binding(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
) -> ExiledBySourceBinding {
    let linked = crate::game::players::linked_exile_cards_for_source(state, ability.source_id);
    let current_linked_ids: Vec<_> = state
        .last_zone_changed_ids
        .iter()
        .copied()
        .filter(|id| linked.iter().any(|link| link.exiled_id == *id))
        .collect();
    let candidate_ids: Vec<_> = if current_linked_ids.is_empty() {
        linked.iter().map(|link| link.exiled_id).collect()
    } else {
        current_linked_ids
    };
    // CR 607.2a + CR 608.2c: For an immediately chained "exiled this way"
    // cast grant, bind the filter's object-scope reads to the current
    // resolution's linked cards, not the source's lifetime exile pile.
    let mut scoped_ability = ability.clone();
    scoped_ability.set_unpinned_targets(
        candidate_ids
            .iter()
            .copied()
            .map(TargetRef::Object)
            .collect(),
    );
    let ctx = crate::game::filter::FilterContext::from_ability(&scoped_ability);
    // CR 607.2a: a pile filter's direct ExiledBySource membership reads the link store once for this scan, not per candidate;
    // nested quantity reads inside the filter (a Cmc threshold, OwnedLinkedExileCard) still look up per candidate, as on main.
    let pile = crate::game::filter::scan_linked_pile(state, target_filter, &ctx);
    let ctx = ctx.scoped_to(&pile);
    let linked_ids: Vec<_> = candidate_ids
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| obj.zone == Zone::Exile)
                && crate::game::filter::matches_target_filter(state, *id, target_filter, &ctx)
        })
        .collect();
    // CR 607.2a + CR 608.2h: a free grant made by a resolving triggered ability
    // keeps the pool main gives it — the pile as that trigger latched it. This
    // deliberately does not widen the pool to cards the same resolution exiles:
    // that is main's behaviour, a pre-existing gap relative to CR 607.2a, not a
    // reading the rules require. The engine has no election seam between a free
    // grant and a card's own cast-from-exile permission. Paid grants and
    // non-trigger sources keep the live read.
    let linked_ids: Vec<_> = match (&ability.effect, ability.trigger_source.as_ref()) {
        (
            Effect::CastFromZone {
                without_paying_mana_cost: true,
                ..
            },
            Some(source),
        ) => {
            let latched: HashSet<_> =
                crate::game::players::linked_exile_pile_as_latched(state, source)
                    .into_iter()
                    .map(|snap| snap.exiled_id)
                    .collect();
            linked_ids
                .into_iter()
                .filter(|id| latched.contains(id))
                .collect()
        }
        _ => linked_ids,
    };
    // CR 701.20e + CR 608.2c: Look-then-cast chains (Kiora, Sovereign of
    // the Deep) leave the looked-at cards in the library. `Dig { keep_count:
    // 0 }` publishes them via `last_revealed_ids`, not exile links, but the
    // parser still binds the cast step to `ExiledBySource`.
    if linked_ids.is_empty() && !state.last_revealed_ids.is_empty() {
        return ExiledBySourceBinding::LookedAtLibrary(
            crate::game::filter::last_revealed_library_ids_matching(state, target_filter, &ctx),
        );
    }
    ExiledBySourceBinding::LinkedExile(linked_ids)
}

/// CR 406.6 + CR 607.2a + CR 400.7 + CR 608.2d + CR 609.3: an unbound singular
/// "the exiled card" instruction that resolves now (Hideaway: Mosswort Bridge,
/// Shelldock Isle, Fight Rigging; Smuggler's Buggy's cast) refers only to the
/// card its linked ability exiled that is still in exile. When the source's
/// linked exile binds no such card (Hideaway exiled nothing, or the hidden card
/// was already played and left exile), the instruction names nothing, so
/// `resolve` reaches its "nothing to cast" tail; choosing it is choosing an
/// impossible option. Mirrors exactly the guards under which `resolve` takes
/// the `ExiledBySource` fallback and reaches that tail: no object target, no
/// multi-slot group, a `DuringResolution` driver (never `ResolutionWindow`,
/// whose batch authority differs), and an exile-scoped filter (a hand/graveyard
/// scoped tail would open a pick instead). A looked-at-library binding (Kiora,
/// CR 701.20e) is a real private selection and is never empty-linked here.
/// `None` when this ability is not that shape.
pub(crate) fn exiled_card_link_is_empty(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<bool> {
    let Effect::CastFromZone { target, driver, .. } = &ability.effect else {
        return None;
    };
    if !driver.is_during_resolution()
        || !target.references_exiled_by_source()
        || target.extract_in_zone() != Some(Zone::Exile)
        || ability
            .targets
            .iter()
            .any(|t| matches!(t, TargetRef::Object(_)))
        || !cast_slot_group(ability).is_empty()
    {
        return None;
    }
    Some(matches!(
        exiled_by_source_fallback_binding(state, ability, target),
        ExiledBySourceBinding::LinkedExile(ids) if ids.is_empty()
    ))
}

/// CR 608.2g + CR 701.18b: the cardinality authority for a free
/// `DuringResolution` instruction. It executes as the ability resolves only for
/// exactly one bound card; any other binding of a free instruction (e.g. a
/// plural "them", or a linked exile holding several cards) takes
/// [`grant_lingering_permissions`]. Read by
/// both [`resolve`] and the optional-effect feasibility probe so they cannot
/// disagree about which route a binding takes.
pub(crate) fn single_resolution_card(target_ids: &[ObjectId]) -> Option<ObjectId> {
    match target_ids {
        [id] => Some(*id),
        _ => None,
    }
}

/// CR 701.18b: how a free single-card Play instruction executes for one card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResolutionPlayRoute {
    /// CR 608.2g: cast as a spell during resolution (CR 712.6a: by the face it
    /// has where it is).
    CastSpell,
    /// CR 305.2a + CR 305.9: played as a land during resolution.
    PlayLand,
    /// CR 701.18b + CR 712.8b + CR 712.9: a spell//land modal DFC (nonland
    /// front face, modal land back face), in any zone. The player elects the
    /// spell face (cast during resolution, CR 608.2g) or the land face (played
    /// during resolution, CR 305.2a), each by its own legality
    /// ([`resolution_play_face_legality`]).
    ElectFace,
    /// CR 712.9: a land//land modal DFC (front face and back face both lands),
    /// whose land face the player may choose, bound in any zone the lingering
    /// grant serves (exiled Hideaway card in place; library-revealed Djinn-class
    /// card delivered to exile by `grant_lingering_permissions`). The single-card
    /// route keeps the pre-existing lingering grant, whose PlayLand authority
    /// admits it (its front face is a Land) and opens `ModalFaceChoice`. The
    /// resolution-owned election (`casting::initiate_resolution_election`) can
    /// now elect either land face — the free-cast window uses it — so moving
    /// this route onto it is a follow-up. A spell//land MDFC is not this route: it takes
    /// [`ResolutionPlayRoute::ElectFace`]. Never returned for the Graveyard: base
    /// takes the immediate graveyard route there (`immediate_graveyard_free_cast`)
    /// and never lingers.
    LingeringFaceElection,
}

/// CR 701.18b + CR 712.6a + CR 712.9: the one per-card dispatch authority for a
/// free single-card Play instruction, read by both [`resolve`] and the
/// optional-effect feasibility probe so they cannot disagree.
pub(crate) fn resolution_play_route(
    obj: &crate::game::game_object::GameObject,
) -> ResolutionPlayRoute {
    let front_is_land = obj
        .card_types
        .core_types
        .contains(&crate::types::card_type::CoreType::Land);
    // CR 712.9: zone-independent except the Graveyard (see the variant doc),
    // and land//land only — the front face must also be a Land.
    if obj.zone != Zone::Graveyard
        && front_is_land
        && crate::game::engine::modal_land_face_election_available(obj)
    {
        ResolutionPlayRoute::LingeringFaceElection
    } else if front_is_land {
        ResolutionPlayRoute::PlayLand
    } else if crate::game::engine::modal_land_face_election_available(obj) {
        // CR 712.9: a nonland front with a modal land back face, in any zone.
        ResolutionPlayRoute::ElectFace
    } else {
        ResolutionPlayRoute::CastSpell
    }
}

/// CR 701.18b + CR 305.2a: execute a Play instruction for a land card by
/// playing it as the ability resolves. A refused play (CR 305.2b / CR 305.3)
/// is ignored; a pending entry choice becomes the resolution's prompt
/// (CR 614.12a).
fn play_land_during_resolution_instruction(
    state: &mut GameState,
    ability: &ResolvedAbility,
    card: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::CastFromZone,
        source_id: ability.source_id,
        subject: None,
    });
    let commit =
        crate::game::engine::play_land_during_resolution(state, ability.controller, card, events);
    adopt_resolution_land_play_commit(state, commit);
    Ok(())
}

/// CR 614.12a: a land play committed while an instruction resolves leaves the
/// resolution's prompt as the pending entry choice, if any. A refused play
/// (`None`, CR 305.2b / CR 305.3), an entered land and a prevented entry
/// (CR 614.1) let the resolving chain continue.
fn adopt_resolution_land_play_commit(
    state: &mut GameState,
    commit: Option<crate::game::engine::LandPlayCommit>,
) {
    match commit {
        None
        | Some(crate::game::engine::LandPlayCommit::Entered)
        | Some(crate::game::engine::LandPlayCommit::Prevented) => {}
        Some(crate::game::engine::LandPlayCommit::AwaitingEntryChoice(waiting_for)) => {
            state.set_waiting_for(*waiting_for);
        }
    }
}

/// CR 601.2c + CR 608.2g: the further target slots of one "you may cast up to
/// one target A and/or up to one target B … without paying their mana costs"
/// instruction (Finale of Promise), in printed order, when `ability` is that
/// instruction's head slot; empty otherwise.
///
/// The parser lowers each slot as its own free `CastFromZone` link so every slot
/// keeps its own filter and target count (CR 601.2c: each "target" is a separate
/// instance). They are still one instruction: the player casts the chosen cards
/// during the resolution, in either order, or declines any of them — so the head
/// resolves all of them through one cast window and the chain skips the slot
/// links that follow it.
pub(crate) fn cast_slot_group(ability: &ResolvedAbility) -> Vec<&ResolvedAbility> {
    fn is_free_cast_slot(link: &ResolvedAbility) -> bool {
        link.multi_target.is_some()
            && matches!(
                link.effect,
                Effect::CastFromZone {
                    without_paying_mana_cost: true,
                    alt_ability_cost: None,
                    duration: None,
                    ..
                }
            )
    }
    if !is_free_cast_slot(ability) {
        return Vec::new();
    }
    std::iter::successors(ability.sub_ability.as_deref(), |link| {
        link.sub_ability.as_deref()
    })
    .take_while(|link| is_free_cast_slot(link))
    .collect()
}

/// CR 608.2g + CR 601.2c: resolve a multi-slot free cast (see
/// [`cast_slot_group`]) as one free-cast window over exactly the cards chosen
/// for its slots. A card chosen for two slots (a split card that is both an
/// instant and a sorcery) is offered once: once cast, it can't be cast again.
/// Each candidate must still satisfy the filter of a slot it was chosen for,
/// frozen as the effect is applied (CR 608.2h), and the graveyard rider after
/// the last slot travels with every cast. The chosen cards are published as
/// the chain's tracked set, which is what a following "those spells" reads.
fn resolve_cast_slot_group(
    state: &mut GameState,
    head: &ResolvedAbility,
    head_targets: Vec<ObjectId>,
    slot_links: &[&ResolvedAbility],
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let mut pool = head_targets;
    for link in slot_links {
        for target in link.live_object_targets(state) {
            if let TargetRef::Object(id) = target {
                if !pool.contains(&id) {
                    pool.push(id);
                }
            }
        }
    }
    let filters = std::iter::once(head)
        .chain(slot_links.iter().copied())
        .filter_map(|link| match &link.effect {
            Effect::CastFromZone { target, .. } => Some(freeze_resolution_cast_filter(
                state,
                link,
                target.clone(),
                None,
            )),
            _ => None,
        })
        .collect();
    let filter = TargetFilter::Or { filters };
    super::publish_tracked_set(state, pool.clone());

    let mut zones: Vec<Zone> = Vec::new();
    for zone in pool
        .iter()
        .filter_map(|id| state.objects.get(id).map(|obj| obj.zone))
    {
        if !zones.contains(&zone) {
            zones.push(zone);
        }
    }
    let count = u8::try_from(pool.len()).ok();
    let graveyard_replacement = slot_links
        .last()
        .and_then(|last| cast_from_zone_graveyard_destination(last));
    let constraint = match &head.effect {
        Effect::CastFromZone { constraint, .. } => constraint.clone(),
        _ => None,
    };
    let face_policy = crate::types::ability::ResolutionCastFacePolicy::new(
        filter.clone(),
        head.source_id,
        head.controller,
        freeze_cast_permission_constraint(state, head, constraint),
    );
    // CR 608.2c + CR 611.2a: snapshot the gains-modifications rider from the
    // head slot before the clone's effect is replaced; every cast of the batch
    // window receives it through the per-cast request and the re-offer carrier.
    let enters_with_modifications = cast_from_zone_enters_with_modifications(head);
    let mut window = head.clone();
    window.effect = Effect::FreeCastFromZones {
        count,
        max_total_mv: None,
        filter,
        zones: zones.clone(),
        graveyard_replacement: graveyard_replacement.clone(),
    };
    window.sub_ability = None;
    window.targets = pool.into_iter().map(TargetRef::Object).collect();
    window.declared_player_target_slots.clear();
    super::free_cast_from_zones::resolve_with_face_policy(
        state,
        &window,
        super::free_cast_from_zones::FreeCastWindowRequest {
            count,
            max_total_mv: None,
            zones,
            graveyard_replacement,
            enters_with_modifications,
            face_policy,
        },
        events,
    )
}

/// CR 400.1 + CR 601.2a: The zones a resolution-scoped batch window may cast
/// from. CR 601.2a moves the card "from where it is to the stack", and a batch
/// produced by an exile / mill / reveal step lands in one of these four (exile
/// and the stack-adjacent private zones of CR 400.1). A batch member that has
/// already left one of them contributes no candidate, so the window's zone set
/// is derived from the surviving members rather than assumed.
const RESOLUTION_WINDOW_ORIGIN_ZONES: [Zone; 4] =
    [Zone::Exile, Zone::Graveyard, Zone::Library, Zone::Hand];

/// CR 608.2g + CR 202.3 + CR 608.2h: Convert a resolution-scoped
/// `CastFromZone` batch grant into the interactive free-cast window
/// (`Effect::FreeCastFromZones`) over exactly `pool`.
///
/// `pool` is THIS resolution's batch: the ids the chain seam forwarded from the
/// exile/mill/reveal step, already narrowed by the clause's own type gate in the
/// caller. Handing them to the window as its `member_pool` is what confines the
/// offer to the current resolution (CR 607.2a) — `TargetFilter::ExiledBySource`
/// alone reads the source's cumulative live linked-exile ledger, so a card a
/// PREVIOUS resolution of the same source left in exile would otherwise be
/// re-offered. For the same reason the anaphor leg is DISCHARGED from the
/// window's filter: it has already been satisfied by the pool, and re-evaluating
/// it inside a triggered ability reads the trigger's pre-exile
/// `linked_exile_snapshot` and would drop every member (the identical hazard the
/// caller's type-gate pass documents).
///
/// CR 608.2h: the per-spell mana-value ceiling ("mana value X or less" — Kotis,
/// Epic Experiment, Villainous Wealth) is information the effect requires, so it
/// is resolved ONCE here, while the trigger context that supplies X is still
/// live, and applied to the pool. It cannot ride on the window as a live
/// predicate: the window re-offers after each cast, by which time the trigger
/// context is gone and a dynamic `X` would re-resolve to 0. Evaluation goes
/// through `cast_permission_constraint_allows_cast`, the same authority the
/// lingering-permission path uses, so the two never diverge.
///
/// CR 701.18b: a `Play` instruction ("play lands and cast spells from among …"
/// — Gix, Yawgmoth Praetor) stamps a Play policy, so the window also offers the
/// batch's lands, played as the ability resolves (CR 305.2a, under CR 305.2b /
/// CR 305.3). A window carrying a per-cast rider (graveyard redirect,
/// gains-modifications) keeps a Cast policy: a land play re-offers the window
/// through a parked `CastFromZone` (`resume_free_cast_window_after_land_play`)
/// that cannot carry those riders, and no printed Play window has one.
struct PreparedResolutionCastWindow {
    count: Option<u8>,
    max_total_mv: Option<u32>,
    face_policy: crate::types::ability::ResolutionCastFacePolicy,
    zones: Vec<Zone>,
    graveyard_replacement: Option<SpellStackToGraveyardReplacement>,
    enters_with_modifications: crate::types::ability::PendingEntersModifications,
    pool: Vec<ObjectId>,
}

impl PreparedResolutionCastWindow {
    fn request(&self, controller: PlayerId) -> crate::game::casting::ResolutionCastRequest {
        super::free_cast_from_zones::free_cast_window_resolution_request(
            controller,
            self.count,
            self.max_total_mv,
            self.face_policy.clone(),
            self.zones.clone(),
            self.graveyard_replacement.clone(),
            self.enters_with_modifications.clone(),
            self.pool.clone(),
        )
    }

    fn eligible_candidates(&self, state: &GameState, controller: PlayerId) -> Vec<ObjectId> {
        let request = self.request(controller);
        super::free_cast_from_zones::eligible_candidates(
            state,
            &self.zones,
            self.max_total_mv,
            &self.pool,
            &request,
        )
    }

    /// CR 608.2g + CR 614.1a: one selected cast from this prepared window. The
    /// pool coordinator immediately recomputes the remaining offers, so this
    /// request uses the non-reoffering cleanup and carries the window's
    /// graveyard rider directly on the permission.
    fn cast_request(&self, controller: PlayerId) -> crate::game::casting::ResolutionCastRequest {
        let mut request = self.request(controller);
        request.graveyard_replacement = self.graveyard_replacement.clone();
        request.cleanup.success_action =
            crate::types::ability::ResolutionCastSuccessAction::BottomMisses;
        request
    }
}

fn prepare_resolution_cast_window(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    constraint: Option<&CastPermissionConstraint>,
    bounds: crate::types::ability::ResolutionCastWindow,
    mode: CardPlayMode,
    pool: Vec<ObjectId>,
) -> Result<PreparedResolutionCastWindow, EffectError> {
    // CR 608.2h: freeze the dynamic per-spell ceiling now, then apply it.
    let frozen = freeze_cast_permission_constraint(state, ability, constraint.cloned());
    // The anaphor leg is discharged before the public window is persisted: the
    // concrete member pool already proves it, while re-evaluating it later
    // would read a different linked-exile snapshot.  The residual filter and
    // fixed constraint are the one policy every projected face must satisfy.
    //
    // CR 608.2c: a bare `ParentTarget` anaphor ("one of those two cards" —
    // Invasion of Alara) is discharged the same way: the pool IS the batch the
    // chain handed over, and the persisted window has no parent to re-read.
    let window_filter = if target_filter.references_exiled_by_source() {
        target_filter
            .without_exile_anaphor()
            .unwrap_or(TargetFilter::Any)
    } else {
        match target_filter {
            TargetFilter::ParentTarget | TargetFilter::TrackedSet { .. } => TargetFilter::Any,
            TargetFilter::TrackedSetFiltered { filter, .. } => filter.as_ref().clone(),
            filter => filter.clone(),
        }
    };
    let window_filter = freeze_resolution_cast_filter(state, ability, window_filter, None);
    let graveyard_replacement = cast_from_zone_graveyard_destination(ability);
    // CR 608.2c + CR 611.2a: snapshot the gains-modifications rider from the
    // ability before the clone's effect is replaced; every cast of the batch
    // window receives it through the per-cast request and the re-offer
    // carrier.
    let enters_with_modifications = cast_from_zone_enters_with_modifications(ability);
    let play_mode = if graveyard_replacement.is_none() && enters_with_modifications.is_empty() {
        mode
    } else {
        crate::types::ability::CardPlayMode::Cast
    };
    let face_policy = crate::types::ability::ResolutionCastFacePolicy::new(
        window_filter,
        ability.source_id,
        ability.controller,
        frozen,
    )
    .with_play_mode(play_mode);
    let mut pool: Vec<ObjectId> = pool
        .into_iter()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| RESOLUTION_WINDOW_ORIGIN_ZONES.contains(&obj.zone))
                && (crate::game::casting::resolution_spell_face_admission(state, *id, &face_policy)
                    .count()
                    != 0
                    || crate::game::casting::resolution_land_front_admission(
                        state,
                        ability.controller,
                        *id,
                        &face_policy,
                    )
                    || crate::game::casting::resolution_land_face_admission(
                        state,
                        ability.controller,
                        *id,
                        &face_policy,
                    ))
        })
        .collect();
    // CR 607.2a: `publish`-style forwarding can repeat an id; a duplicated pool
    // member would offer the same card twice and consume two casts of the bound.
    let mut seen = HashSet::new();
    pool.retain(|id| seen.insert(*id));

    let zones: Vec<Zone> = RESOLUTION_WINDOW_ORIGIN_ZONES
        .into_iter()
        .filter(|zone| {
            pool.iter()
                .any(|id| state.objects.get(id).is_some_and(|obj| obj.zone == *zone))
        })
        .collect();

    // CR 608.2c: the controller follows the instruction as printed. "any number
    // of spells" states no cap, so the batch itself is the bound; "up to two" /
    // a singular "a spell" carry their own. Both forms share
    // `Effect::FreeCastFromZones::count`'s encoding (`None` = unbounded), so the
    // parsed bound passes straight through.
    //
    // This used to substitute `pool.len()` for the unbounded case and clamp it
    // with `unwrap_or(u8::MAX)`, which silently capped an unbounded window over
    // a 256+ card pool at 255 casts. No printed instruction states such a cap,
    // and CR 608.2g supplies none either; the window's real bound is candidate
    // exhaustion, which `eligible_candidates` enforces on every re-offer.
    let count = bounds.max_casts;

    Ok(PreparedResolutionCastWindow {
        count,
        max_total_mv: bounds.max_total_mv,
        face_policy,
        zones,
        graveyard_replacement,
        enters_with_modifications,
        pool,
    })
}

#[allow(clippy::too_many_arguments)]
fn open_resolution_cast_window(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    constraint: Option<&CastPermissionConstraint>,
    bounds: crate::types::ability::ResolutionCastWindow,
    mode: CardPlayMode,
    pool: Vec<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let PreparedResolutionCastWindow {
        count,
        max_total_mv,
        face_policy,
        zones,
        graveyard_replacement,
        enters_with_modifications,
        pool,
    } = prepare_resolution_cast_window(
        state,
        ability,
        target_filter,
        constraint,
        bounds,
        mode,
        pool,
    )?;
    let mut window = ability.clone();
    window.effect = Effect::FreeCastFromZones {
        count,
        max_total_mv,
        filter: face_policy.filter.clone(),
        zones: zones.clone(),
        graveyard_replacement: graveyard_replacement.clone(),
    };
    // CR 614.1a: the stack-to-graveyard redirect rider is stored as a sequential
    // `ParentTarget` sub-ability but is consumed as per-cast window metadata.
    // Retaining it would run a second destination move after the window. Every
    // OTHER sub-ability is a real trailing instruction of the same resolution
    // (Epic Experiment's "then put all cards exiled this way that weren't cast
    // into your graveyard", Collected Conjuring's bottom-the-rest) and must
    // survive — `resolve_ability_chain` parks it as the window's continuation.
    if graveyard_replacement.is_some() {
        window.sub_ability = None;
    }
    window.set_unpinned_targets(pool.into_iter().map(TargetRef::Object).collect());
    super::free_cast_from_zones::resolve_with_face_policy(
        state,
        &window,
        super::free_cast_from_zones::FreeCastWindowRequest {
            count,
            max_total_mv,
            zones,
            graveyard_replacement,
            enters_with_modifications,
            face_policy,
        },
        events,
    )
}

/// CR 608.2c + CR 608.2g + CR 109.5: the exact scoped-pool cast shape.
/// `player_scope` drives one pool per matching owner (The Ur-Sphinx's milled
/// track set, Jetsam's opponent graveyards), the target filter binds ownership
/// to `ScopedPlayer`, and the cast is free and immediate. Other scoped casts
/// (for example Spell Queller's `Owned { You }` linked-exile pool) keep their
/// existing driver.
pub(crate) fn is_scoped_player_pool_cast(ability: &ResolvedAbility) -> bool {
    fn filter_has_scoped_player_owner(filter: &TargetFilter) -> bool {
        match filter {
            TargetFilter::Typed(typed) => {
                typed.controller == Some(crate::types::ability::ControllerRef::ScopedPlayer)
                    || typed.properties.iter().any(|prop| match prop {
                        crate::types::ability::FilterProp::Owned { controller } => {
                            *controller == crate::types::ability::ControllerRef::ScopedPlayer
                        }
                        crate::types::ability::FilterProp::AnyOf { props } => {
                            props.iter().any(|prop| {
                                matches!(
                                    prop,
                                    crate::types::ability::FilterProp::Owned { controller }
                                        if *controller == crate::types::ability::ControllerRef::ScopedPlayer
                                )
                            })
                        }
                        _ => false,
                    })
            }
            TargetFilter::TrackedSetFiltered { filter, .. }
            | TargetFilter::Not { filter } => filter_has_scoped_player_owner(filter),
            TargetFilter::And { filters } | TargetFilter::Or { filters } => {
                filters.iter().any(filter_has_scoped_player_owner)
            }
            _ => false,
        }
    }

    let Effect::CastFromZone {
        target,
        without_paying_mana_cost: true,
        alt_ability_cost: None,
        duration: None,
        mode: CardPlayMode::Cast,
        driver,
        ..
    } = &ability.effect
    else {
        return false;
    };
    if !filter_has_scoped_player_owner(target) {
        return false;
    }
    match driver {
        crate::types::ability::CastFromZoneDriver::DuringResolution => {
            is_free_immediate_graveyard_pick(ability)
        }
        crate::types::ability::CastFromZoneDriver::ResolutionWindow { bounds } => {
            bounds.max_casts == Some(1)
                && matches!(
                    target,
                    TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. }
                )
        }
        crate::types::ability::CastFromZoneDriver::LingeringPermission { .. } => false,
    }
}

/// CR 109.5 + CR 608.2c: bind one owner pool to the printed caster. Mirrors
/// `CastFromZone::resolve`'s actor rebinding while retaining `scoped_player` as
/// the pool-owner anchor the target filter reads.
fn bind_scoped_pool_actor(
    template: &ResolvedAbility,
    controller: PlayerId,
    owner: PlayerId,
) -> ResolvedAbility {
    let mut working = crate::game::effects::bind_scoped_seat(template, controller, owner);
    working.controller = controller;
    working
}

/// CR 608.2d + 608.2g: live eligible cards in one owner's pool, using the same
/// frozen cast policy and legality probe the immediate cast will use.
pub(crate) fn scoped_pool_candidates(
    state: &GameState,
    template: &ResolvedAbility,
    controller: PlayerId,
    owner: PlayerId,
) -> Vec<ObjectId> {
    let working = bind_scoped_pool_actor(template, controller, owner);
    let Effect::CastFromZone {
        target,
        constraint,
        driver,
        ..
    } = &working.effect
    else {
        return Vec::new();
    };
    match driver {
        crate::types::ability::CastFromZoneDriver::DuringResolution => {
            let (stash, stored_filter) =
                private_zone_pick_stash(state, &working, target, Zone::Graveyard);
            compute_hand_pick_eligible(state, &stash, &stored_filter, Zone::Graveyard)
        }
        crate::types::ability::CastFromZoneDriver::ResolutionWindow { bounds } => {
            let pool = tracked_set_cast_candidates(state, &working, target, Some(*bounds));
            if pool.is_empty() {
                return Vec::new();
            }
            let Ok(prepared) = prepare_resolution_cast_window(
                state,
                &working,
                target,
                constraint.as_ref(),
                *bounds,
                CardPlayMode::Cast,
                pool,
            ) else {
                return Vec::new();
            };
            prepared.eligible_candidates(state, controller)
        }
        crate::types::ability::CastFromZoneDriver::LingeringPermission { .. } => Vec::new(),
    }
}

/// CR 601.2 + 608.2d: cast one card chosen from an owner's scoped pool. The
/// legality probe is repeated against live state before the cast starts.
pub(crate) fn cast_scoped_pool_candidate(
    state: &mut GameState,
    template: &ResolvedAbility,
    controller: PlayerId,
    owner: PlayerId,
    card: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let working = bind_scoped_pool_actor(template, controller, owner);
    let Effect::CastFromZone {
        target,
        constraint,
        driver,
        ..
    } = &working.effect
    else {
        return Err(EffectError::MissingParam("CastFromZone".to_string()));
    };
    match driver {
        crate::types::ability::CastFromZoneDriver::DuringResolution => {
            let (stash, stored_filter) =
                private_zone_pick_stash(state, &working, target, Zone::Graveyard);
            if !compute_hand_pick_eligible(state, &stash, &stored_filter, Zone::Graveyard)
                .contains(&card)
            {
                return Err(EffectError::InvalidParam(
                    "selected card is not eligible for its owner's graveyard pool".to_string(),
                ));
            }
            if !complete_hand_pick_cast_from_zone(state, &working, card, events)? {
                return Err(EffectError::InvalidParam(
                    "selected graveyard cast did not resolve through the immediate cast path"
                        .to_string(),
                ));
            }
            Ok(())
        }
        crate::types::ability::CastFromZoneDriver::ResolutionWindow { bounds } => {
            let pool = tracked_set_cast_candidates(state, &working, target, Some(*bounds));
            let prepared = prepare_resolution_cast_window(
                state,
                &working,
                target,
                constraint.as_ref(),
                *bounds,
                CardPlayMode::Cast,
                pool,
            )?;
            if !prepared
                .eligible_candidates(state, controller)
                .contains(&card)
            {
                return Err(EffectError::InvalidParam(
                    "selected card is not eligible for its owner's resolution window".to_string(),
                ));
            }
            let request = prepared.cast_request(controller);
            cast_resolution_request_during_resolution(state, &working, card, request, events)
        }
        crate::types::ability::CastFromZoneDriver::LingeringPermission { .. } => {
            Err(EffectError::InvalidParam(
                "lingering-permission cast is not a scoped pool cast".to_string(),
            ))
        }
    }
}

/// CR 608.2g + CR 601.2a: After a resolution-time hand pick for a free
/// `CastFromZone` (Expertise cycle, Electrodominance), cast the chosen spell
/// during resolution instead of granting a lingering hand permission.
pub(crate) fn complete_hand_pick_cast_from_zone(
    state: &mut GameState,
    ability: &ResolvedAbility,
    card: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<bool, EffectError> {
    let driver = match &ability.effect {
        Effect::CastFromZone { driver, .. } => *driver,
        _ => return Err(EffectError::MissingParam("CastFromZone".to_string())),
    };

    if driver.is_during_resolution() {
        let Some(request) = private_resolution_cast_request(state, ability, card) else {
            // CR 118.9: an unreadable borrowed keyword cost is a defensive
            // refusal, never a downgrade to a free cast. The prompt filter uses
            // this same request constructor, so this is only reachable if the
            // card changed after the private choice was issued.
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::CastFromZone,
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(false);
        };
        cast_resolution_request_during_resolution(state, ability, card, request, events)?;
        return Ok(true);
    }

    Ok(matches!(
        grant_lingering_permissions(state, ability, std::slice::from_ref(&card), events)?,
        LingeringPermissionGrantResult::NeedsChoice
    ))
}

/// Build the candidate-specific resolution-cast request used by a private-zone
/// pick.  The filter has already been frozen on the stashed ability; selecting
/// a card makes its `SpecificObject` binding concrete before either the prompt
/// dry-run or the real cast. `None` means a borrowed keyword mana cost can no
/// longer be read, so the spell is not eligible for an immediate free-cast
/// choice.
fn private_resolution_cast_request(
    state: &GameState,
    ability: &ResolvedAbility,
    card: ObjectId,
) -> Option<crate::game::casting::ResolutionCastRequest> {
    let (
        cast_transformed,
        alt_ability_cost,
        constraint,
        driver,
        without_paying,
        mana_spend_permission,
        additional_cost,
    ) = match &ability.effect {
        Effect::CastFromZone {
            cast_transformed,
            alt_ability_cost,
            constraint,
            driver,
            without_paying_mana_cost,
            mana_spend_permission,
            additional_cost,
            ..
        } => (
            *cast_transformed,
            alt_ability_cost.as_ref(),
            constraint.clone(),
            *driver,
            *without_paying_mana_cost,
            *mana_spend_permission,
            additional_cost.clone(),
        ),
        _ => return None,
    };
    if !driver.is_during_resolution() {
        return None;
    }
    // CR 118.9 + CR 702.62a: use the selected card's actual borrowed keyword
    // cost. A missing cost refuses the pick rather than silently becoming {0}.
    let cost = match alt_ability_cost {
        Some(AbilityCost::KeywordCostOfCastSpell { keyword }) => {
            crate::game::keywords::effective_keyword_mana_cost(state, card, *keyword).map(
                |cost| crate::types::ability::ResolutionCastCost::Alternative {
                    cost: AbilityCost::Mana { cost },
                },
            )?
        }
        // CR 118.9: any other alternative cost is paid in place of the mana
        // cost (`elected_cast_alternative_ability_cost` reads it in every zone).
        // CR 118.9d: `Alternative` carries no additional cost or mana concession,
        // so a pick pairing either with it is refused rather than cast for less.
        Some(cost) if additional_cost.is_none() && mana_spend_permission.is_none() => {
            crate::types::ability::ResolutionCastCost::Alternative { cost: cost.clone() }
        }
        Some(_) => return None,
        // CR 601.2f + CR 609.4b: a paid pick (`open_linked_exile_cast_selection`)
        // pays the card's total cost; an any-type rider changes only how.
        None if !without_paying => crate::types::ability::ResolutionCastCost::FullCost {
            mana_spend_permission,
            additional_cost,
        },
        None => crate::types::ability::ResolutionCastCost::Free,
    };
    let constraint = constraint.or_else(|| effective_cast_from_zone_constraint(ability));
    // A private pick stays a spell-only election (CR 601.2): the land face of a
    // picked spell//land card is out of this route's scope.
    let mut request = resolution_cast_request_for_single_target(
        state,
        ability,
        card,
        constraint,
        cast_transformed,
        cost,
        crate::types::ability::CardPlayMode::Cast,
    );
    // CR 734.1 + CR 608.2c: a library pick whose cast is undone is part of "the
    // rest", even when it was the only card looked at or revealed. A direct
    // "cast that card" isn't a pick, and its card stays where it was.
    if state.objects.get(&card)?.zone == Zone::Library {
        request.cleanup.reject_action =
            crate::types::ability::ResolutionMvRejectAction::BottomWithMisses;
    }
    Some(request)
}

/// CR 608.2h: Freeze the effective mana-value gate of a hand-pick `CastFromZone`
/// to a concrete `Fixed` on the stashed ability's effect, resolving any dynamic
/// `QuantityExpr` (the triggering spell's mana value for Kellan, the Kid) against
/// the still-live trigger context. The gate lives either on the effect's own
/// `constraint` field or on the target-filter Cmc form; whichever is present is
/// resolved and written back to `stash`'s `Effect::CastFromZone.constraint` so
/// the later `EffectZoneChoice` resume — where `current_trigger_event` is gone —
/// reads a value that no longer needs the trigger context. A constraint already
/// `Fixed`, or absent, leaves the stash untouched.
fn snapshot_cast_from_zone_constraint_into_effect(
    state: &GameState,
    ability: &ResolvedAbility,
    stash: &mut ResolvedAbility,
) {
    let effective = match &ability.effect {
        Effect::CastFromZone {
            constraint: Some(c),
            ..
        } => Some(c.clone()),
        _ => effective_cast_from_zone_constraint(ability),
    };
    let frozen = freeze_cast_permission_constraint(state, ability, effective.clone());
    if frozen == effective {
        return;
    }
    if let Effect::CastFromZone { constraint, .. } = &mut stash.effect {
        *constraint = frozen;
    }
}

/// Persist only a concrete policy while an interactive resolution cast is
/// pending.  The resumed choice cannot depend on an expired trigger context:
/// resolve controller references and dynamic mana-value filter properties at
/// the boundary, and bind a direct contextual target to the selected card.
///
/// A window with no selected card retains its contextual object filter only
/// where the concrete member pool already supplies that scope.  Controller and
/// quantity references, however, are always made concrete because the
/// serialized policy is evaluated with only its fixed source/controller pair.
pub(crate) fn freeze_resolution_cast_filter(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: TargetFilter,
    selected_card: Option<ObjectId>,
) -> TargetFilter {
    match filter {
        contextual @ (TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }) => selected_card
            .map(|id| TargetFilter::SpecificObject { id })
            .unwrap_or(contextual),
        TargetFilter::Typed(mut typed) => {
            typed.controller = typed
                .controller
                .map(|controller| freeze_resolution_controller_ref(state, ability, controller));
            typed.properties = typed
                .properties
                .into_iter()
                .map(|prop| freeze_resolution_filter_prop(state, ability, prop))
                .collect();
            TargetFilter::Typed(typed)
        }
        TargetFilter::Not { filter } => TargetFilter::Not {
            filter: Box::new(freeze_resolution_cast_filter(
                state,
                ability,
                *filter,
                selected_card,
            )),
        },
        TargetFilter::And { filters } => TargetFilter::And {
            filters: filters
                .into_iter()
                .map(|filter| freeze_resolution_cast_filter(state, ability, filter, selected_card))
                .collect(),
        },
        TargetFilter::Or { filters } => TargetFilter::Or {
            filters: filters
                .into_iter()
                .map(|filter| freeze_resolution_cast_filter(state, ability, filter, selected_card))
                .collect(),
        },
        TargetFilter::TrackedSetFiltered {
            id,
            filter,
            caused_by,
        } => TargetFilter::TrackedSetFiltered {
            id,
            filter: Box::new(freeze_resolution_cast_filter(
                state,
                ability,
                *filter,
                selected_card,
            )),
            caused_by,
        },
        TargetFilter::ChosenDamageSource { filter } => TargetFilter::ChosenDamageSource {
            filter: filter.map(|filter| {
                Box::new(freeze_resolution_cast_filter(
                    state,
                    ability,
                    *filter,
                    selected_card,
                ))
            }),
        },
        // Keep this leaf inventory explicit.  A new top-level TargetFilter
        // variant must make the resolution-boundary freezer decide whether it
        // carries contextual state, rather than quietly retaining live state
        // through a catch-all arm.
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::Opponent
        | TargetFilter::SelfRef
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::PlayerMatching { .. }
        | TargetFilter::Neighbor { .. }
        | TargetFilter::ScopedPlayer
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::ChosenCard
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::ChoiceResult
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTargetController
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetOwner
        // CR 108.3 + CR 508.1d: per-member owner anchor — nothing to rewrite,
        // identity like the neighboring anchors.
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::OriginalSource
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::HasChosenName
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => filter,
    }
}

fn freeze_resolution_controller_ref(
    state: &GameState,
    ability: &ResolvedAbility,
    controller: crate::types::ability::ControllerRef,
) -> crate::types::ability::ControllerRef {
    // CR 109.5: "you" and "an opponent" are read from the controller the policy is
    // stored with. A resolving spell's controller can change while its offer is open
    // (the player who took control of it leaves), and "your hand" is then theirs.
    if matches!(
        controller,
        crate::types::ability::ControllerRef::You | crate::types::ability::ControllerRef::Opponent
    ) {
        return controller;
    }
    crate::game::filter::controller_ref_player(
        state,
        ability.source_id,
        Some(ability.controller),
        Some(ability),
        &controller,
    )
    .map(|id| crate::types::ability::ControllerRef::SpecificPlayer { id })
    .unwrap_or(controller)
}

fn freeze_resolution_filter_prop(
    state: &GameState,
    ability: &ResolvedAbility,
    prop: crate::types::ability::FilterProp,
) -> crate::types::ability::FilterProp {
    use crate::types::ability::FilterProp;

    let freeze_quantity = |value: QuantityExpr, nonnegative: bool| {
        let value = crate::game::quantity::resolve_quantity_with_targets(state, &value, ability);
        QuantityExpr::Fixed {
            value: if nonnegative { value.max(0) } else { value },
        }
    };

    match prop {
        FilterProp::Cmc { comparator, value } => FilterProp::Cmc {
            comparator,
            value: freeze_quantity(value, true),
        },
        // CR 122.1: a counter count cannot be negative.  Unlike CMC, this
        // is not merely a shared numeric convenience: Counter and P/T filters
        // have different domains at the resolution snapshot boundary.
        FilterProp::Counters {
            counters,
            comparator,
            count,
        } => FilterProp::Counters {
            counters,
            comparator,
            count: freeze_quantity(count, true),
        },
        // CR 208: power and toughness may be negative, so preserve the signed
        // resolved threshold rather than applying the CMC/counter clamp.
        FilterProp::PtComparison {
            stat,
            scope,
            comparator,
            value,
        } => FilterProp::PtComparison {
            stat,
            scope,
            comparator,
            value: freeze_quantity(value, false),
        },
        FilterProp::AnyOf { props } => FilterProp::AnyOf {
            props: props
                .into_iter()
                .map(|prop| freeze_resolution_filter_prop(state, ability, prop))
                .collect(),
        },
        FilterProp::Not { prop } => FilterProp::Not {
            prop: Box::new(freeze_resolution_filter_prop(state, ability, *prop)),
        },
        // CR 400.3 + CR 608.2h: the owner leg names whose graveyard the pick
        // reads ("from that player's graveyard"). Like the controller leg it is
        // made concrete while this ability's targets are still live; the
        // stashed continuation no longer carries them.
        FilterProp::Owned { controller } => FilterProp::Owned {
            controller: freeze_resolution_controller_ref(state, ability, controller),
        },
        prop => prop,
    }
}

// CR 608.2h: information a resolving effect requires is determined once, when
// the effect is applied. A cast-permission MV constraint whose value is a
// dynamic Ref (for example Variable("X") or a board aggregate) must be resolved
// to a concrete value at application time and stored as Fixed — never re-read
// when the permission is exercised.
fn freeze_cast_permission_constraint(
    state: &GameState,
    ability: &ResolvedAbility,
    constraint: Option<CastPermissionConstraint>,
) -> Option<CastPermissionConstraint> {
    let (comparator, value) = match constraint {
        Some(CastPermissionConstraint::ManaValue { comparator, value }) => (comparator, value),
        other => return other,
    };
    if matches!(value, QuantityExpr::Fixed { .. }) {
        return Some(CastPermissionConstraint::ManaValue { comparator, value });
    }
    // CR 107.1b: a negative cap stays negative (Ryan Sinclair reduced to -2
    // power allows no spell, not mana value 0), so the signed value is frozen.
    let resolved = crate::game::quantity::resolve_quantity_with_targets(state, &value, ability);
    Some(CastPermissionConstraint::ManaValue {
        comparator,
        value: QuantityExpr::Fixed { value: resolved },
    })
}

fn effective_cast_from_zone_constraint(
    ability: &ResolvedAbility,
) -> Option<crate::types::ability::CastPermissionConstraint> {
    let Effect::CastFromZone { target, .. } = &ability.effect else {
        return None;
    };
    let TargetFilter::Typed(filter) = target else {
        return None;
    };
    filter.properties.iter().find_map(|prop| {
        if let crate::types::ability::FilterProp::Cmc { comparator, value } = prop {
            Some(crate::types::ability::CastPermissionConstraint::ManaValue {
                comparator: *comparator,
                value: value.clone(),
            })
        } else {
            None
        }
    })
}

/// CR 707.12 + CR 608.2g: whether the card to cast is an uncast copy that already
/// is on the stack. The copy of an exiled card (Isochron Scepter, Spellbinder) is
/// created in exile and cast from there. Earlier versions put it onto the stack
/// first, and a game saved between that copy and its cast finishes the cast here.
/// So does a copy whose source the parser doesn't bind to an exiled card (Reversal
/// of Fortune, Arcane Savant, Niv-Mizzet's Diary).
fn is_stack_spell_copy(state: &GameState, object_id: ObjectId) -> bool {
    state.objects.get(&object_id).is_some_and(|obj| {
        obj.zone == Zone::Stack && state.stack.iter().any(|entry| entry.id == object_id)
    })
}

/// CR 707.12 + CR 704.5e: an earlier version put the copy of an exiled card onto the stack
/// before asking whether to cast it. In a game saved at that question, a declined copy was
/// never cast, and ceases to exist. The question names the copy (Isochron Scepter), or was
/// asked for "any number of the copies" without naming one (Arcane Bombardment, saved with
/// `target: Any`); those copies are the ones of the cards exiled with the source. A copy of a spell (CR 707.10) comes from the stack, not from exile, and stays.
pub(super) fn cease_declined_stack_copy(state: &mut GameState, ability: &ResolvedAbility) {
    let Effect::CastFromZone {
        target: target @ (TargetFilter::ParentTarget | TargetFilter::Any),
        ..
    } = &ability.effect
    else {
        return;
    };
    let linked: Vec<&str> =
        crate::game::players::linked_exile_cards_for_source(state, ability.source_id)
            .iter()
            .filter_map(|link| state.objects.get(&link.exiled_id))
            .map(|card| card.name.as_str())
            .collect();
    let copies_a_linked_card = |id: &ObjectId| {
        matches!(target, TargetFilter::Any) && linked.contains(&state.objects[id].name.as_str())
    };
    let uncast = state.stack.iter().map(|entry| entry.id).filter(|id| {
        state.objects.get(id).is_some_and(|object| {
            object.zone == Zone::Stack
                && object.controller == ability.controller
                && object.cast_occurrence.is_none()
                && object
                    .copied_from_zone
                    .is_some_and(|origin| origin.zone == Zone::Exile)
        })
    });
    let declined: Vec<ObjectId> = uncast
        .filter(|id| copies_a_linked_card(id) || ability.targets.contains(&TargetRef::Object(*id)))
        .collect();
    for copy in declined {
        crate::game::effects::prepare::cleanup_failed_prepared_copy_cast(state, copy);
    }
}

/// CR 707.12 + CR 118.9: Finish casting a copy that an earlier version already
/// placed on the stack (see `is_stack_spell_copy`) — emit `SpellCast`, open the
/// target selection when needed, and do not route through
/// `initiate_cast_during_resolution` (Stack is not a castable origin zone).
fn cast_stack_spell_copy_during_resolution(
    state: &mut GameState,
    ability: &ResolvedAbility,
    copy_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // CR 603.2h: the lowering guard admits no cast indicated action that takes this
    // route, which has no CR 601.2i commit carrier.
    debug_assert!(crate::game::triggers::indicated_action_for(ability).is_none());
    let Some(obj) = state.objects.get(&copy_id).cloned() else {
        return Err(EffectError::InvalidParam(format!(
            "stack spell copy {copy_id:?} not found"
        )));
    };
    if obj.zone != Zone::Stack {
        return Err(EffectError::InvalidParam(format!(
            "ParentTarget {copy_id:?} is not a stack spell copy"
        )));
    }
    // CR 707.12 + CR 601.3 + CR 113.6f: casting a copy of an object casts it
    // from the zone the copied object was in (`copied_from_zone`, stamped when
    // the copy was made), and the copy keeps the original's own restriction on
    // where it may be cast from. A copy that can't be cast from there is refused
    // before it is announced or recorded as cast, and, never having been cast,
    // ceases to exist (CR 704.5e).
    if !crate::game::restrictions::restrictions_permit_cast_origin(
        &obj.casting_restrictions,
        ability.controller,
        obj.copied_from_zone,
    ) {
        crate::game::effects::prepare::cleanup_failed_prepared_copy_cast(state, copy_id);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CastFromZone,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }
    crate::game::ledger::validate_spell_cast_recording(state, ability.controller)
        .map_err(stack_spell_copy_cast_ledger_error)?;
    crate::game::casting_costs::validate_cast_occurrence_stack_spell_carrier(state, copy_id)
        .map_err(|error| EffectError::InvalidParam(error.to_string()))?;

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::CastFromZone,
        source_id: ability.source_id,
        subject: None,
    });

    // CR 113.2c + CR 601.2i + CR 608.2g: this copy is now being CAST, so
    // snapshot its effective spell keywords before recording SpellCast. This
    // mirrors `casting_costs::finalize_cast_with_phyrexian_choices_inner` and
    // preserves the selected static-grant instances/provenance for cast-trigger
    // synthesis (notably multiple Ripple grants) after the event is recorded.
    crate::game::casting::snapshot_cast_spell_keywords(state, ability.controller, copy_id);

    match crate::game::effects::prepare::open_copy_target_selection(
        state,
        copy_id,
        ability.controller,
        None,
    ) {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        // CR 601.2c + CR 704.5e: a copy whose targets can't be announced isn't cast, and
        // ceases to exist.
        Err(_) => {
            crate::game::effects::prepare::cleanup_failed_prepared_copy_cast(state, copy_id);
            return Ok(());
        }
    }
    // CR 707.12 + CR 601.2i: with no target to announce, the copy is cast now;
    // otherwise it becomes cast when its announcement walk completes.
    crate::game::casting_costs::commit_copy_cast(state, copy_id, ability.controller, events)
        .map_err(|error| EffectError::InvalidParam(error.to_string()))?;

    state.set_waiting_for(WaitingFor::Priority {
        player: ability.controller,
    });
    Ok(())
}

/// CR 608.2g + CR 601.2a–i: Cast a single targeted card DURING the resolution of
/// this effect, for free, via the same authority Cascade/Discover/Suspend use.
///
/// Shared by the Suspend/Rebound self-cast (`target == source`) and the
/// foreign-graveyard free-cast (Memory Plunder). `initiate_cast_during_resolution`
/// grants the zero-cost `ExileWithAltCost` permission keyed with a
/// `ResolutionCastCleanup` marker (which authorizes the cast from the card's
/// current zone and arms the CR 608.2g sorcery-speed / empty-stack timing bypass
/// in `restrictions::check_spell_timing`), prepares the cast, and continues it on
/// `Auto` payment. The returned `WaitingFor` (target selection if the cast spell
/// targets, else priority with it on the stack) becomes the resolution's pending
/// prompt.
fn cast_single_target_during_resolution(
    state: &mut GameState,
    ability: &ResolvedAbility,
    card: ObjectId,
    constraint: Option<crate::types::ability::CastPermissionConstraint>,
    cast_transformed: bool,
    alt_mana_cost: Option<ManaCost>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let cost = match alt_mana_cost {
        Some(cost) => crate::types::ability::ResolutionCastCost::Alternative {
            cost: AbilityCost::Mana { cost },
        },
        None => crate::types::ability::ResolutionCastCost::Free,
    };
    // CR 601.2: a Cast policy never admits a land face.
    let request = resolution_cast_request_for_single_target(
        state,
        ability,
        card,
        constraint,
        cast_transformed,
        cost,
        crate::types::ability::CardPlayMode::Cast,
    );
    cast_resolution_request_during_resolution(state, ability, card, request, events)
}

/// CR 701.18b + CR 712.8b + CR 712.9: the free resolution-time election for
/// a spell//land modal card under a no-duration Play instruction. The policy
/// carries `CardPlayMode::Play`, so the election admits the land face as well
/// as the spell face. `resolve`'s `ElectFace` dispatch and the feasibility
/// probe ([`resolution_play_face_legality`]) build this exact request.
fn resolution_play_request_for_single_target(
    state: &GameState,
    ability: &ResolvedAbility,
    card: ObjectId,
) -> crate::game::casting::ResolutionCastRequest {
    let (constraint, cast_transformed) = match &ability.effect {
        Effect::CastFromZone {
            constraint,
            cast_transformed,
            ..
        } => (constraint.clone(), *cast_transformed),
        _ => (None, false),
    };
    resolution_cast_request_for_single_target(
        state,
        ability,
        card,
        constraint,
        cast_transformed,
        crate::types::ability::ResolutionCastCost::Free,
        crate::types::ability::CardPlayMode::Play,
    )
}

/// CR 701.18b + CR 712.8c + CR 712.9: every legal face of `card` under the
/// free Play election `resolve` would open for it. The one per-card authority
/// shared by `resolve` (through the same request builder) and the
/// optional-effect feasibility probe, so they cannot disagree about which
/// faces are offered.
pub(crate) fn resolution_play_face_legality(
    state: &GameState,
    ability: &ResolvedAbility,
    card: ObjectId,
) -> crate::game::casting::ResolutionFaceLegality {
    crate::game::casting::ResolutionCastProjection::new(state).face_legality(
        ability.controller,
        card,
        &resolution_play_request_for_single_target(state, ability, card),
    )
}

/// Build the concrete resolution-cast transaction for one selected
/// `CastFromZone` card. Both direct and private-zone routes call this before
/// asking the shared casting builder to install it. `play_mode` is the
/// instruction's authority: only `Play` (CR 701.18b) admits a land face.
fn resolution_cast_request_for_single_target(
    state: &GameState,
    ability: &ResolvedAbility,
    card: ObjectId,
    constraint: Option<crate::types::ability::CastPermissionConstraint>,
    cast_transformed: bool,
    cost: crate::types::ability::ResolutionCastCost,
    play_mode: crate::types::ability::CardPlayMode,
) -> crate::game::casting::ResolutionCastRequest {
    // CR 702.62a's "if you don't, it remains exiled" disposition is `RemainExiled`
    // for targeted single-card free casts. A card with other looked-at cards
    // instead goes to the bottom with them, and so does every library pick
    // (`private_resolution_cast_request`).
    let exiled_misses = if state
        .objects
        .get(&card)
        .is_some_and(|object| object.zone == Zone::Library)
    {
        looked_at_controller_library_cards(state, ability.controller)
            .into_iter()
            .filter(|id| *id != card)
            .collect()
    } else {
        Vec::new()
    };
    let reject_action = if exiled_misses.is_empty() {
        crate::types::ability::ResolutionMvRejectAction::RemainExiled
    } else {
        crate::types::ability::ResolutionMvRejectAction::BottomWithMisses
    };
    let face_policy = crate::types::ability::ResolutionCastFacePolicy::new(
        freeze_resolution_cast_filter(
            state,
            ability,
            match &ability.effect {
                Effect::CastFromZone { target, .. } => target.clone(),
                _ => TargetFilter::Any,
            },
            Some(card),
        ),
        ability.source_id,
        ability.controller,
        freeze_cast_permission_constraint(state, ability, constraint),
    )
    .with_play_mode(play_mode);
    let cleanup = crate::types::ability::ResolutionCastCleanup {
        source_id: ability.source_id,
        offer_id: None,
        face_policy: face_policy.clone(),
        exiled_misses,
        reject_action,
        success_action: crate::types::ability::ResolutionCastSuccessAction::BottomMisses,
        delayed_trigger_receipts: Vec::new(),
        // CR 603.2h + CR 601.2i: carried to the commit; spent only if the spell becomes cast.
        indicated_action: crate::game::triggers::indicated_action_for(ability).map(Box::new),
    };
    let graveyard_replacement = cast_from_zone_graveyard_destination(ability);
    // CR 608.2c + CR 611.2a: the gains-modifications rider (Strago and Relm's
    // "…it gains haste and \"At the beginning of the end step, sacrifice this
    // creature.\"") is attached to this `CastFromZone` as its sub-ability and
    // rides the elected resolution permission into cast finalization.
    let enters_with_modifications = cast_from_zone_enters_with_modifications(ability);
    crate::game::casting::ResolutionCastRequest {
        face_policy,
        cast_transformed,
        cleanup,
        graveyard_replacement,
        enters_with_modifications,
        cost,
    }
}

/// Execute an already-built resolution-cast request. The construction happens
/// at the caller so preflight and real announcement consume identical policy,
/// cleanup, rider, and payment provenance.
fn cast_resolution_request_during_resolution(
    state: &mut GameState,
    ability: &ResolvedAbility,
    card: ObjectId,
    request: crate::game::casting::ResolutionCastRequest,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::CastFromZone,
        source_id: ability.source_id,
        subject: None,
    });
    let initiation = crate::game::casting::initiate_resolution_election(
        state,
        ability.controller,
        card,
        request,
        events,
    )
    .map_err(|e| EffectError::InvalidParam(e.to_string()))?;
    match initiation {
        crate::game::casting::ResolutionElectionInitiation::Cast(
            crate::game::casting::ResolutionCastInitiation::WaitingFor(waiting_for),
        ) => state.set_waiting_for(*waiting_for),
        crate::game::casting::ResolutionElectionInitiation::Cast(
            crate::game::casting::ResolutionCastInitiation::Rejected(cleanup),
        ) => {
            let next = crate::game::engine_resolution_choices::abort_resolution_cast(
                state,
                ability.controller,
                card,
                *cleanup,
                events,
            )
            .map_err(|e| EffectError::InvalidParam(e.to_string()))?;
            state.set_waiting_for(next);
        }
        // CR 712.9 + CR 305.2a: the land face is the only legal face of a
        // Play election, so it is played as the instruction resolves.
        crate::game::casting::ResolutionElectionInitiation::PlayLandFace { cleanup, face } => {
            let commit = crate::game::engine_resolution_choices::play_resolution_land_face(
                state,
                ability.controller,
                card,
                *cleanup,
                face,
                events,
            )
            .map_err(|e| EffectError::InvalidParam(e.to_string()))?;
            adopt_resolution_land_play_commit(state, commit);
        }
    }
    Ok(())
}

/// CR 614.1a + CR 608.2c + CR 110.4b: does the counter's exile rider `sub`
/// APPLY to the countered object `obj_id`? The rider's form alone
/// (`is_graveyard_exile_rider_subability`) says the head CAN exile; its
/// printed condition says WHICH countered spells it exiles — "If that spell is
/// countered this way" (Spelljack, Force of Negation: `ZoneChangedThisWay {
/// Typed[Card] }`) or "If a PERMANENT spell is countered this way"
/// (Thranduil's Decree: `ZoneChangedThisWay { Typed[Permanent] }` — CR 110.4b,
/// "a permanent spell" is an artifact, battle, creature, enchantment, or
/// planeswalker spell). `counter::resolve` asks it ONCE, when it chooses the countered spell's
/// destination, and records the answer in `state.exile_rider_countered_ids`
/// for the `Exiled` provenance stamp — so a countered instant under
/// Thranduil's Decree goes to its owner's graveyard (CR 701.6a) and is not
/// published as "exiled this way". Asked once because the answer is not
/// stable over the resolution: an Adventure or Omen spell has its creature
/// face restored right after the destination is chosen (CR 716.4 / CR 721.4,
/// via `restores_front_face_after_stack_exit`).
///
/// Asked of the concrete object rather than through `evaluate_condition`: that
/// arm reads `last_zone_changed_ids`, the ledger of the move just made, and the
/// destination is chosen BEFORE the move exists. The filter is the one the arm
/// applies to each ledger member; it is asked with the rider's own ability
/// context — same source and controller as the head
/// (`build_resolved_from_def`), no targets (subs start without them), and no
/// corpus rider's filter reads either. `TypeFilter::Permanent` reads the
/// card's types, not its zone, so a spell on the stack matches by what it
/// would be on the battlefield.
///
/// Asked and recorded per `counter::resolve` call: a `player_scope` or
/// `repeat_for` counter would keep only its last iteration's answer — no
/// corpus exile-rider counter head is scoped or repeated (measured over
/// `card-data.json`: each is a chain head), so that shape must be decided with its evidence, not inherited.
///
/// Fail closed on every other shape: a rider with `destination: Some(_)` names
/// an arrival this pre-move question cannot see, and a condition of another
/// kind is one no corpus rider carries (measured over every exile-rider head:
/// `Typed[Card]`, `Typed[Permanent]` (Thranduil's Decree alone), and Delay
/// alone, whose condition the parser does not carry; its printed "if the spell is countered this way" is
/// always true for the countered spell). A new kind must be decided here, not
/// inherited from the form.
pub(crate) fn graveyard_exile_rider_applies_to(
    state: &GameState,
    sub: &ResolvedAbility,
    obj_id: ObjectId,
) -> bool {
    is_graveyard_exile_rider_subability(&sub.effect, sub.condition.as_ref())
        && match &sub.condition {
            None => true,
            Some(AbilityCondition::ZoneChangedThisWay {
                filter,
                destination: None,
                arrival_controller: None,
            }) => crate::game::filter::matches_target_filter(
                state,
                obj_id,
                filter,
                &crate::game::filter::FilterContext::from_ability(sub),
            ),
            Some(AbilityCondition::ZoneChangedThisWay {
                destination: Some(_),
                ..
            })
            | Some(_) => false,
        }
}

/// CR 122.1 + CR 614.1a: the counters the counter's exile rider `sub` puts on
/// the card it exiles — Delay's "exile it with three time counters on it"
/// (`enter_with_counters: [(time, 3)]` on the rider, issue #8795). Resolved
/// for the concrete countered object `obj_id` the way `change_zone::resolve`
/// resolves its own entry counters (each `QuantityExpr` once, at resolution),
/// in the rider's context WITH `obj_id` bound as its object target: a sub
/// starts without targets, and a target-relative count ("with X time counters
/// on it, where X is its mana value" — `QuantityRef::ObjectManaValue { Target }`)
/// reads the ability's first object target, so an unbound rider would count
/// nothing. The one corpus rider that names counters names a `Fixed` 3; the
/// binding is pinned by a target-relative regression. Merged with the rider's
/// `conditional_enter_with_counters` through the shared
/// `enter_with_counters_for_object`, in the same bound context. Asked only where
/// `graveyard_exile_rider_applies_to` answered yes; a rider that names no
/// counters (Force of Negation, Spelljack — every corpus head but Delay, measured
/// over `card-data.json`) yields an empty list and the move carries none.
pub(crate) fn graveyard_exile_rider_entry_counters(
    state: &GameState,
    sub: &ResolvedAbility,
    obj_id: ObjectId,
) -> Vec<(crate::types::counter::CounterType, u32)> {
    let Effect::ChangeZone {
        enter_with_counters,
        conditional_enter_with_counters,
        ..
    } = &sub.effect
    else {
        return Vec::new();
    };
    let mut rider = sub.clone();
    rider.set_unpinned_targets(vec![TargetRef::Object(obj_id)]);
    let base: Vec<(crate::types::counter::CounterType, u32)> = enter_with_counters
        .iter()
        .map(|(counter_type, quantity)| {
            let n = crate::game::quantity::resolve_quantity_with_targets(state, quantity, &rider)
                .max(0) as u32;
            (counter_type.clone(), n)
        })
        .collect();
    super::change_zone::enter_with_counters_for_object(
        state,
        &rider,
        obj_id,
        &base,
        conditional_enter_with_counters,
    )
}

fn cast_from_zone_graveyard_destination(
    ability: &ResolvedAbility,
) -> Option<SpellStackToGraveyardReplacement> {
    ability
        .sub_ability
        .as_deref()
        .and_then(|s| graveyard_destination_rider(&s.effect, s.condition.as_ref()))
}

/// CR 614.1c + CR 122.1: Osteomancer Adept class — the
/// parser represents "the creature cast this way enters with a [counter] counter
/// on it" as a sequential `AddPendingETBCounters` rider on `CastFromZone`. The
/// rider's target is the *future* spell cast via the granted permission, not the
/// current trigger event, so it is consumed as permission metadata rather than
/// resolved in place (a standalone `AddPendingETBCounters` reads a `SpellCast`
/// event that does not exist when the permission-granting ability resolves).
pub(crate) fn is_enters_with_counter_rider_subability(ability: &ResolvedAbility) -> bool {
    matches!(&ability.effect, Effect::AddPendingETBCounters { .. })
}

/// CR 608.2c + CR 611.2a + CR 611.2c: Strago and Relm class — the parser
/// represents "If you cast a [quality] spell this way, it gains …" as a
/// sequential `AddPendingEntersModifications` rider on `CastFromZone` (and,
/// recorded not applied, on `CastCopyOfCard`). Like the counter rider, the
/// modifications target the *future* cast spell via the granted permission, so
/// the rider is consumed as permission metadata and skipped in ability
/// resolution rather than resolved in place.
pub(crate) fn is_enters_with_modifications_rider_subability(ability: &ResolvedAbility) -> bool {
    matches!(
        &ability.effect,
        Effect::AddPendingEntersModifications { .. }
    )
}

/// CR 608.2c: the node the chain walk should process after consuming a cast
/// parent's typed metadata riders. `CastFromZone`/`CastCopyOfCard` consume the
/// "enters with a counter" and "gains modifications" riders as permission
/// metadata — they are not instructions of their own (their standalone
/// resolvers are fail-loud no-ops). A rider may itself carry the next written
/// instruction as a `SequentialSibling` ("… it gains haste. Draw a card."), so
/// the walk splices the whole metadata run out and continues at the first
/// non-metadata node: accepted and declined cast paths share this authority,
/// so neither drops a later independent instruction (a resolution-time pick's
/// accepted path continues only with an "If you do" node —
/// `stash_accepted_cast_if_you_do`). `None` when the remaining chain is entirely
/// consumed metadata.
///
/// The chain storage is `Option<Box<ResolvedAbility>>` and the walker binds
/// `sub` through that exact type (`sub.as_ref().clone()` clones the node), so
/// this authority speaks the storage type: `&ResolvedAbility` in the signature
/// would force a binding-type churn across the walker for no behavioral gain.
#[allow(clippy::borrowed_box)]
pub(crate) fn cast_metadata_continuation<'a>(
    parent: &ResolvedAbility,
    first: &'a Box<ResolvedAbility>,
) -> Option<&'a Box<ResolvedAbility>> {
    if !matches!(
        &parent.effect,
        Effect::CastFromZone { .. } | Effect::CastCopyOfCard { .. }
    ) {
        return Some(first);
    }
    let mut cursor = first;
    loop {
        if !(is_enters_with_counter_rider_subability(cursor)
            || is_enters_with_modifications_rider_subability(cursor))
        {
            return Some(cursor);
        }
        cursor = cursor.sub_ability.as_ref()?;
    }
}

/// CR 608.2c + CR 614.1a + CR 118.12: the first real printed instruction after
/// a cast parent's consumed metadata — the shared counter/modifications riders
/// plus the cast-this-way graveyard destination rider. `cast_metadata_continuation`
/// owns the counter/modifications skip; this authority loops it across every
/// graveyard-destination rider so a fallback or remaining `player_scope` seat
/// leg is found past the metadata run instead of parking the rider itself.
/// `None` when the remaining chain is entirely consumed cast metadata.
#[allow(clippy::borrowed_box)]
pub(crate) fn cast_continuation_after_metadata<'a>(
    parent: &ResolvedAbility,
    first: &'a Box<ResolvedAbility>,
) -> Option<&'a Box<ResolvedAbility>> {
    let mut cursor = cast_metadata_continuation(parent, first)?;
    while graveyard_destination_rider(&cursor.effect, cursor.condition.as_ref()).is_some() {
        cursor = cast_metadata_continuation(parent, cursor.sub_ability.as_ref()?)?;
    }
    Some(cursor)
}

/// Extract the counter the cast-this-way creature enters with, if the
/// `CastFromZone` carries an enters-with-counter rider sub-ability. Returns the
/// rider's counter type; the count is fixed at one per CR 122.1 (the printed
/// rider is always "a [counter] counter").
fn cast_from_zone_enters_with_counter(
    ability: &ResolvedAbility,
) -> Option<crate::types::counter::CounterType> {
    let sub = ability.sub_ability.as_deref()?;
    if !is_enters_with_counter_rider_subability(sub) {
        return None;
    }
    match &sub.effect {
        Effect::AddPendingETBCounters { counter_type, .. } => Some(counter_type.clone()),
        _ => None,
    }
}

/// CR 205.1b + CR 613.1d: extract the enters-with
/// continuous modifications ("… is a Vampire in addition to its other types")
/// the cast-this-way creature gains. The `AddPendingEntersModifications` rider
/// sits at depth 0 (a type-only grant, `CastFromZone.sub_ability`) or depth 1
/// (nested under the enters-with-counter rider: the counter
/// clause's own `sub_ability`). Walks the sub-ability chain and returns the
/// first rider's modifications, or an empty `Vec` if none is present. Consumed
/// as permission metadata (never resolved in place), mirroring
/// `cast_from_zone_enters_with_counter`.
fn cast_from_zone_enters_with_modifications(
    ability: &ResolvedAbility,
) -> crate::types::ability::PendingEntersModifications {
    let mut cursor = ability.sub_ability.as_deref();
    while let Some(sub) = cursor {
        if let Effect::AddPendingEntersModifications { rider } = &sub.effect {
            return rider.clone();
        }
        // The rider rides the parent's METADATA chain: only the sibling
        // enters-with-counter rider and the graveyard-destination rider are
        // transparent links to it. Any other node ends the chain — a rider
        // stored under an unrelated instruction is not permission metadata for
        // this cast and must not be read (the detector's delivery walk mirrors
        // this bound).
        if !(is_enters_with_counter_rider_subability(sub)
            || graveyard_destination_rider(&sub.effect, sub.condition.as_ref()).is_some())
        {
            break;
        }
        cursor = sub.sub_ability.as_deref();
    }
    Default::default()
}

/// Result of a lingering cast permission grant. An exile-delivery batch owns
/// `EffectResolved` so its tail cannot run before a parked replacement choice.
pub(crate) enum LingeringPermissionGrantResult {
    /// Every resolved target already occupies an in-place supported zone.
    Immediate,
    /// One batch delivered every current-zone-to-Exile target through the
    /// replacement pipeline synchronously; its completion recorded only
    /// settled exile cards and emitted the resolution tail.
    ExileDeliveryComplete,
    /// The replacement pipeline parked at CR 616.1; its completion owns the
    /// permission and resolution tail once the choice settles.
    NeedsChoice,
}

/// CR 118.9: Stamp `ExileWithAltCost` / `ExileWithAltAbilityCost` on resolved
/// targets. Shared by the direct resolve path and the `EffectZoneChoice` resume
/// path (Electrodominance hand pick).
pub(crate) fn grant_lingering_permissions(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target_ids: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<LingeringPermissionGrantResult, EffectError> {
    // CR 603.2h: the lowering guard admits no cast indicated action that takes this
    // route, which has no CR 601.2i commit carrier.
    debug_assert!(crate::game::triggers::indicated_action_for(ability).is_none());
    let mut in_place_ids = Vec::new();
    let mut exile_delivery_ids = Vec::new();
    for &obj_id in target_ids {
        let Some(current_zone) = state.objects.get(&obj_id).map(|object| object.zone) else {
            continue;
        };
        if matches!(current_zone, Zone::Exile | Zone::Graveyard | Zone::Hand) {
            in_place_ids.push(obj_id);
        } else {
            exile_delivery_ids.push(obj_id);
        }
    }

    if exile_delivery_ids.is_empty() {
        record_lingering_permissions(state, ability, &in_place_ids)?;
        return Ok(LingeringPermissionGrantResult::Immediate);
    }

    // CR 614.1 + CR 616.1: The impulse-draw-class current-zone-to-Exile
    // instruction is a replaceable effect-owned event. Keep the permission
    // recording and resolution event in the typed completion so a replacement
    // choice cannot expose either tail before the whole batch settles.
    let requests = exile_delivery_ids
        .iter()
        .map(|&obj_id| ZoneMoveRequest::effect(obj_id, Zone::Exile, ability.source_id))
        .collect();
    let result = zone_pipeline::move_objects_simultaneously_then(
        state,
        requests,
        Some(BatchCompletion::CastFromZoneExileDeliveryComplete {
            ability: Box::new(ability.clone()),
            in_place_ids,
            exile_delivery_ids,
        }),
        events,
    );
    Ok(match result {
        BatchMoveResult::Done => LingeringPermissionGrantResult::ExileDeliveryComplete,
        BatchMoveResult::NeedsChoice => LingeringPermissionGrantResult::NeedsChoice,
    })
}

/// CR 118.9: Construct the object-local casting permissions after the caller
/// established that each target is in a zone the permission can authorize.
fn record_lingering_permissions(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target_ids: &[ObjectId],
) -> Result<(), EffectError> {
    let (
        mode,
        without_paying,
        cast_transformed,
        alt_ability_cost,
        constraint,
        duration,
        mana_spend_permission,
        cast_cost_modifier,
        driver,
    ) = match &ability.effect {
        Effect::CastFromZone {
            mode,
            without_paying_mana_cost,
            cast_transformed,
            alt_ability_cost,
            constraint,
            duration,
            mana_spend_permission,
            cast_cost_modifier,
            driver,
            ..
        } => (
            *mode,
            *without_paying_mana_cost,
            *cast_transformed,
            alt_ability_cost.clone(),
            constraint.clone(),
            duration.clone(),
            *mana_spend_permission,
            cast_cost_modifier.clone(),
            *driver,
        ),
        _ => return Err(EffectError::MissingParam("CastFromZone".to_string())),
    };
    let constraint = freeze_cast_permission_constraint(state, ability, constraint);
    // CR 608.2c + CR 611.2a: a normal-cost grant whose printed cap is exactly
    // one cast ("you may cast a spell from among cards exiled with this
    // enchantment") authorizes one cast across every card it stamps. One group
    // per resolution, shared by the sibling permissions below. The id names no
    // published tracked set: registering one would make it the highest id,
    // which a later `TrackedSet { id: 0 }` anaphor in the same chain would
    // mis-bind to.
    //
    // A grant that casts without paying carries no shared budget. The parser
    // stamps `SharedSingleCast` only on a normal-cost grant (Serpent's Soul-Jar),
    // so the `!without_paying` guard below is defensive: the engine offers no
    // player election between a free grant and a pile card's own "you may cast
    // this card from exile" permission (Eternal Scourge), so the cast elects the
    // free grant's slot, and charging a shared group there would strip the rest
    // of the pile. Left unbudgeted, the free grant keeps the base behaviour —
    // every card in the pile stays castable through it, a known rules deviation
    // from CR 608.2c, because the engine offers no election between the free
    // grant and a pile card's own cast-from-exile permission. The
    // `ExileWithAltAbilityCost` form (Nashi) stores no group: its permission
    // carries no budget field.
    let single_use_group = match driver {
        crate::types::ability::CastFromZoneDriver::LingeringPermission {
            budget: LingeringCastBudget::SharedSingleCast,
        } if !without_paying => {
            let group = crate::types::identifiers::TrackedSetId(state.next_tracked_set_id);
            state.next_tracked_set_id += 1;
            Some(group)
        }
        crate::types::ability::CastFromZoneDriver::LingeringPermission { .. }
        | crate::types::ability::CastFromZoneDriver::DuringResolution
        | crate::types::ability::CastFromZoneDriver::ResolutionWindow { .. } => None,
    };
    let graveyard_replacement = cast_from_zone_graveyard_destination(ability);
    // CR 614.1c + CR 122.1: "the creature cast this way enters with a [counter]
    // counter on it" — recorded on the granted permission so the cast
    // finalization (`casting_costs::finalize`) registers a pending ETB counter
    // on the cast object (Osteomancer Adept's rider shape).
    let enters_with_counter = cast_from_zone_enters_with_counter(ability);
    // CR 205.1b + CR 613.1d: "… is a [type] in addition to its other types" —
    // the additive type grant recorded on the granted permission so the cast
    // finalization applies it as a Permanent continuous effect on the cast
    // object.
    let enters_with_modifications = cast_from_zone_enters_with_modifications(ability);

    // CR 611.2b: set when a host-bound lifetime was attached below.
    let mut needs_lifetime_check = false;
    for &obj_id in target_ids {
        // CR 601.2a: Targeted graveyard grants (Emry, Lurker in the Loch) and
        // resolution-time hand picks (Electrodominance) keep the card in its
        // source zone and grant a permission the casting pipeline consumes in
        // place. Current-zone-to-Exile targets arrive here only after their
        // replacement-safe delivery settled in exile.
        let current_zone = state.objects.get(&obj_id).map(|o| o.zone);
        // CR 118.9: Grant casting permission. Three cases:
        //   - `alt_ability_cost: Some(_)` → `ExileWithAltAbilityCost` (Nashi:
        //     "pay life equal to its mana value rather than paying its mana
        //     cost" — non-mana alt cost replaces the mana cost).
        //   - `without_paying_mana_cost: true` → `ExileWithAltCost { zero }`
        //     (Discover, Suspend, "without paying its mana cost").
        //   - otherwise → `ExileWithAltCost { mana_cost }` (Nashi-style "you
        //     may play one of those cards" with normal mana payment).
        if let Some(obj) = state.objects.get_mut(&obj_id) {
            // CR 611.2a + CR 118.9: The cast-from-zone effect is granted by an
            // ability whose controller is the player allowed to cast the
            // exiled card. Without this binding, an `ExileWithAltCost` on a
            // card owned by another player would fall back to the
            // `obj.owner == player` rule in `has_exile_cast_permission` and
            // surface the cast option to the wrong player. Jeleva, Nephalia's
            // Scourge exiles cards from each opponent's library on ETB; the
            // attack trigger's cast permission must be scoped to Jeleva's
            // controller, not to each card's owner.
            let granted_to = Some(ability.controller);
            // CR 611.2a: the stated lifetime of the grant. Computed ONCE here
            // so both alternative-cost forms below receive the same value: the
            // non-mana cost (CR 118.9) changes how the spell is paid for, never
            // how long the permission lasts, and a lifetime that survives only
            // one of the two branches is the defect this shares with the
            // land-play companion further down.
            //
            // CR 611.2a: An *in-place* grant on a card left in the hand or
            // graveyard (Emry, Sunforger searching to hand, Electrodominance)
            // is a continuous effect from this ability's resolution; it must
            // expire at cleanup if the cast is declined, since the card never
            // leaves a zone that would trigger permission cleanup. Exile-origin
            // grants keep `None` — they are pruned on leaving exile instead
            // (`zones::apply_zone_exit_cleanup`).
            // The same question `grant_permission::resolve` asks, asked the same
            // way: "does this grant sit on a card in EXILE?" — the only zone
            // `zones::apply_zone_exit_cleanup` clears permissions from. Written
            // out rather than derived as `!in_place` so the two sites cannot
            // drift apart the moment a fourth origin zone appears.
            let exile_resident = matches!(current_zone, Some(Zone::Exile));
            let in_place = matches!(current_zone, Some(Zone::Graveyard | Zone::Hand));
            let enforceable = |d: &Duration| {
                crate::game::layers::casting_permission_duration_is_enforceable(d, exile_resident)
            };
            let granted_duration = match duration.clone() {
                // The stated lifetime, when some pass can end it for THIS grant.
                Some(d) if enforceable(&d) => Some(d),
                // CR 611.2a: an in-place stated lifetime nothing can enforce
                // falls back to the cleanup-step default rather than being kept
                // unbounded. Resourceful Collector states "for as long as it's
                // in your graveyard"; no pass evaluates that condition and the
                // card never leaves exile, so keeping it would turn a
                // permission that expired at end of turn into one that never
                // expires — the exact defect this repair exists to remove. The
                // printed condition stays unmodeled either way; this only
                // refuses to make it worse.
                Some(_) if in_place => Some(Duration::UntilEndOfTurn),
                // Exile-resident with a lifetime nothing can end: refuse the
                // grant rather than attaching it unbounded. Same guard as
                // `grant_permission::resolve`; both sites ask the one authority
                // so a shape cannot be enforceable at one and not the other.
                Some(d) => {
                    debug_assert!(
                        false,
                        "cast-from-zone grant carries an unenforceable duration: {d:?}"
                    );
                    continue;
                }
                // CR 611.2a: the durationless in-place default, stated once
                // above this match.
                None => in_place.then_some(Duration::UntilEndOfTurn),
            };
            let permission = if let Some(cost) = alt_ability_cost.clone() {
                CastingPermission::ExileWithAltAbilityCost {
                    cost,
                    constraint: constraint.clone(),
                    granted_to,
                    duration: granted_duration.clone(),
                    // CR 611.2a + CR 400.7: same host identity as the
                    // `ExileWithAltCost` sibling — without it a
                    // `WhileControllingHost` / `UntilHostLeavesPlay` lifetime
                    // has nothing to compare the departed object against and is
                    // unenforceable (Nashi, Moon Sage's Scion — the card that
                    // reaches this variant today).
                    source_id: Some(ability.source_id),
                    // CR 601.2f + CR 118.9d: "Spells you cast this way cost {N}
                    // less/more to cast" applies to the total cost even when
                    // that total is built from a non-mana alternative cost.
                    cast_cost_modifier: cast_cost_modifier.clone(),
                }
            } else {
                let cost = if without_paying {
                    ManaCost::zero()
                } else {
                    obj.mana_cost.clone()
                };
                CastingPermission::ExileWithAltCost {
                    cost,
                    // CR 118.9a: "without paying" substitutes the printed cost
                    // (alternative); otherwise this grant restates the card's
                    // own cost for a NORMAL cast — a normal-cost route that may
                    // authorize the face-down cast (CR 702.168b).
                    cost_provenance: if without_paying {
                        crate::types::ability::ExileGrantCostProvenance::Alternative
                    } else {
                        crate::types::ability::ExileGrantCostProvenance::NormalCost
                    },
                    cast_transformed,
                    constraint: constraint.clone(),
                    granted_to,
                    resolution_cleanup: None,
                    // CR 611.2a: continuous-effect duration plumbing.
                    // Forward `duration` from the `Effect::CastFromZone` so
                    // durational grants (Emry-class "you may cast that card
                    // this turn" offers) are pruned at the correct boundary.
                    // `None` (the common case) preserves the standing
                    // semantics used by Discover, Suspend, Nashi, etc., whose
                    // cards are exiled and stay castable until they leave exile
                    // (cleared by `zones::apply_zone_exit_cleanup`).
                    // CR 611.2a: An *in-place* grant on a card left in the hand
                    // or graveyard (Emry, Sunforger searching to hand,
                    // Electrodominance) is a continuous effect from this
                    // ability's resolution; it must expire at cleanup if the
                    // cast is declined, since the card never leaves a zone that
                    // would trigger permission cleanup.
                    // Default both in-place origins to UntilEndOfTurn when the
                    // parser carried no explicit duration. (Exile-origin grants
                    // keep `None` — they are pruned on leaving exile instead.)
                    duration: granted_duration.clone(),
                    // CR 611.2a + CR 400.7: record WHICH permanent's presence
                    // bounds the duration above. The land-play companion built
                    // below already carries `source_id`; without the same
                    // identity here the cast half of one `CastFromZone` would
                    // outlive its host while the land half expired.
                    source_id: Some(ability.source_id),
                    graveyard_replacement: graveyard_replacement.clone(),
                    enters_with_counter: enters_with_counter.clone(),
                    enters_with_modifications: enters_with_modifications.clone(),
                    // CR 609.4b: Forward "mana of any type can be spent to cast
                    // that spell" (Quistis Trepe, Tinybones the Pickpocket) onto
                    // the grant so the concession is scoped to this specific
                    // cast, read at payment by
                    // `player_mana_spend_permission_for_optional_spell`.
                    mana_spend_permission,
                    // CR 601.2f: "Spells you cast this way cost {N} less to
                    // cast" (Urianger Augurelt) — stamped onto the CAST
                    // authority this grant creates, so the elected permission
                    // prices the cast. CR 305.1 keeps it off the land-play
                    // companion built below.
                    cast_cost_modifier: cast_cost_modifier.clone(),
                    single_use_group,
                    alt_ability_cost: None,
                }
            };
            // CR 611.2b: a host-bound lifetime must be evaluated once now —
            // its duration may ALREADY be over (the host left, or changed
            // controller, before this ability resolved), in which case
            // CR 611.2b says the effect does nothing. Attaching a permission to
            // a card in exile changes no characteristic and so would not dirty
            // the layers on its own, and `prune_lapsed_host_bound_casting_permissions`
            // runs inside `evaluate_layers`, which a flush reaches only when the
            // layers are dirty. Marking here is what connects the two, and it
            // keeps the pass off the hot path for every flush that grants
            // nothing.
            let host_bound = permission
                .lifetime()
                .duration
                .is_some_and(Duration::ends_when_host_leaves_play);
            // CR 611.2a: each resolution generates its own effect. It mints its
            // own budget group, so the permission a second activation writes
            // differs from the first one's and both stay: two grants, two casts.
            if !obj.casting_permissions.contains(&permission) {
                obj.casting_permissions.push(permission);
                if host_bound {
                    needs_lifetime_check = true;
                }
            }

            // CR 305.1: A `CastFromZone` in `mode: Play` must also authorize
            // playing the card when it is a land. The look-to-play contract
            // for face-down exile is keyed on `CastingPermission::PlayFromExile`
            // (CR 406.3a + CR 406.3b), not on `ExileWithAltCost` alone.
            if matches!(mode, crate::types::ability::CardPlayMode::Play)
                && alt_ability_cost.is_none()
            {
                // CR 305.1: lands are played (not cast) but still require
                // face-down exile look/play authority.
                // The SAME value the cast half received, not the raw parsed
                // duration: the land companion must not be the one branch that
                // keeps a lifetime nothing can enforce. `PlayFromExile.duration`
                // is not optional, so the exile-origin `None` becomes
                // `Permanent` here — pruned on leaving exile
                // (`zones::apply_zone_exit_cleanup`), which is what it meant
                // before this field was plumbed through.
                let play_duration = granted_duration.clone().unwrap_or(Duration::Permanent);

                let play_permission = CastingPermission::PlayFromExile {
                    graveyard_replacement: None,
                    provenance: crate::types::ability::PlayFromExileProvenance::LandLookCompanion,
                    mode: crate::types::ability::CardPlayMode::Play,
                    duration: play_duration,
                    granted_to: ability.controller,
                    frequency: CastFrequency::Unlimited,
                    source_id: Some(ability.source_id),
                    invalidation: None,
                    source_name: None,
                    exiled_by_ability_controller: Some(ability.controller),
                    mana_spend_permission,
                    card_filter: None,
                    single_use_group: None,
                    single_use: false,
                    // CR 305.1: a land is played as a special action and "is
                    // never a spell", so the "Spells you cast this way cost {N}
                    // less to cast" rider carried by this same `CastFromZone`
                    // must NOT reach the land-play half of the grant. Held at
                    // `None` deliberately, not by omission — the cast half above
                    // is the only carrier.
                    cast_cost_modifier: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    land_enter_tapped: EtbTapState::Unspecified,
                    play_window: None,
                };

                if !obj.casting_permissions.contains(&play_permission) {
                    obj.casting_permissions.push(play_permission);
                }
            }
        }
    }
    if needs_lifetime_check {
        state.layers_dirty.mark_full();
    }
    Ok(())
}

/// CR 614.1 + CR 616.1 + CR 611.2a: Complete an impulse-draw-class exile
/// delivery only after every proposed move settles. A redirected card receives
/// no exile permission; existing Hand/Graveyard/Exile targets retain their
/// established in-place grant behavior.
pub(crate) fn complete_lingering_permissions_after_exile_delivery(
    state: &mut GameState,
    ability: &ResolvedAbility,
    in_place_ids: &[ObjectId],
    exile_delivery_ids: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> BatchMoveResult {
    let mut permission_ids = in_place_ids.to_vec();
    permission_ids.extend(exile_delivery_ids.iter().copied().filter(|obj_id| {
        state
            .objects
            .get(obj_id)
            .is_some_and(|object| object.zone == Zone::Exile)
    }));
    record_lingering_permissions(state, ability, &permission_ids)
        .expect("CastFromZone batch completion carries a CastFromZone ability");
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::CastFromZone,
        source_id: ability.source_id,
        subject: None,
    });
    BatchMoveResult::Done
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::engine::apply_as_current;
    use crate::game::zones;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        CardPlayMode, CastFromZoneDriver, CastPermissionConstraint, Comparator, ControllerRef,
        Effect, EffectOutcomeSignal, FilterProp, LibraryPosition, ObjectScope, PtStat, PtValue,
        PtValueScope, QuantityExpr, QuantityRef, ResolutionCastWindow, SubAbilityLink,
        TargetChoiceTiming, TargetFilter, ThisWayCause, TypeFilter, TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::card::{CardFace, LayoutKind};
    use crate::types::card_type::{CardType, CoreType, Supertype};
    use crate::types::counter::CounterMatch;
    use crate::types::game_state::{ExileLink, ExileLinkKind, WaitingFor};
    use crate::types::identifiers::{CardId, ObjectId, TrackedSetId};
    use crate::types::mana::ManaCostShard;
    use crate::types::player::PlayerId;

    fn make_test_state() -> GameState {
        GameState::new_two_player(42)
    }

    fn add_card_to_exile(state: &mut GameState, owner: PlayerId, card_id: CardId) -> ObjectId {
        let obj_id = create_object(state, card_id, owner, "Test Spell".to_string(), Zone::Exile);
        state.objects.get_mut(&obj_id).unwrap().mana_cost = ManaCost::generic(3);
        obj_id
    }

    fn add_card_to_hand(state: &mut GameState, owner: PlayerId, card_id: CardId) -> ObjectId {
        let obj_id = create_object(state, card_id, owner, "Hand Spell".to_string(), Zone::Hand);
        state.objects.get_mut(&obj_id).unwrap().mana_cost = ManaCost::generic(2);
        obj_id
    }

    fn add_card_to_graveyard(state: &mut GameState, owner: PlayerId, card_id: CardId) -> ObjectId {
        let obj_id = create_object(
            state,
            card_id,
            owner,
            "Graveyard Artifact".to_string(),
            Zone::Graveyard,
        );
        state.objects.get_mut(&obj_id).unwrap().mana_cost = ManaCost::zero();
        obj_id
    }

    fn source_power_cmc_filter() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Cmc {
            comparator: Comparator::LE,
            value: QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Source,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            },
        }]))
    }

    fn assert_cmc_was_frozen(filter: &TargetFilter, expected: i32) {
        let TargetFilter::Typed(typed) = filter else {
            panic!("expected a typed CMC filter, got {filter:?}");
        };
        assert!(
            typed.properties.iter().any(|property| {
                matches!(
                    property,
                    FilterProp::Cmc {
                        comparator: Comparator::LE,
                        value: QuantityExpr::Fixed { value },
                    } if *value == expected
                )
            }),
            "expected the source-power CMC reference to freeze to {expected}, got {typed:?}"
        );
    }

    #[test]
    fn resolution_filter_freeze_preserves_pt_sign_and_clamps_counter_count() {
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(8_009),
            PlayerId(0),
            "Negative power source".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&source).unwrap().set_power(Some(-3));
        let ability = ResolvedAbility::new(Effect::NoOp, vec![], source, PlayerId(0));
        let source_power = || QuantityExpr::Ref {
            qty: QuantityRef::Power {
                scope: ObjectScope::Source,
                target_slot: crate::types::ability::PowerTargetSlot::Derived,
            },
        };
        let filter = TargetFilter::Typed(TypedFilter::default().properties(vec![
            FilterProp::Counters {
                counters: CounterMatch::Any,
                comparator: Comparator::GE,
                count: source_power(),
            },
            FilterProp::PtComparison {
                stat: PtStat::Power,
                scope: PtValueScope::Current,
                comparator: Comparator::LE,
                value: source_power(),
            },
            FilterProp::AnyOf {
                props: vec![FilterProp::Not {
                    prop: Box::new(FilterProp::PtComparison {
                        stat: PtStat::Toughness,
                        scope: PtValueScope::Base,
                        comparator: Comparator::GT,
                        value: source_power(),
                    }),
                }],
            },
        ]));

        let frozen = freeze_resolution_cast_filter(&state, &ability, filter, None);
        let TargetFilter::Typed(typed) = frozen else {
            panic!("expected typed filter after freezing");
        };
        assert!(matches!(
            typed.properties[0],
            FilterProp::Counters {
                count: QuantityExpr::Fixed { value: 0 },
                ..
            }
        ));
        assert!(matches!(
            typed.properties[1],
            FilterProp::PtComparison {
                value: QuantityExpr::Fixed { value: -3 },
                ..
            }
        ));
        assert!(matches!(
            typed.properties[2],
            FilterProp::AnyOf { ref props }
                if matches!(
                    props.as_slice(),
                    [FilterProp::Not { prop }]
                        if matches!(
                            prop.as_ref(),
                            FilterProp::PtComparison {
                                value: QuantityExpr::Fixed { value: -3 },
                                ..
                            }
                        )
                )
        ));
    }

    #[test]
    fn paused_private_pick_freezes_counter_and_signed_pt_policy_before_resume() {
        for changed_source_power in [5, -5] {
            let mut state = make_test_state();
            let source = create_object(
                &mut state,
                CardId(8_020),
                PlayerId(0),
                "Dynamic filter source".to_string(),
                Zone::Battlefield,
            );
            state.objects.get_mut(&source).unwrap().set_power(Some(-3));
            let spell = add_card_to_hand(&mut state, PlayerId(0), CardId(8_021));
            {
                let object = state.objects.get_mut(&spell).unwrap();
                object.card_types.core_types = vec![CoreType::Creature];
                object.base_card_types = object.card_types.clone();
                object.set_power(Some(-3));
                object.set_copiable_base_power(Some(-3));
            }
            let source_power = || QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Source,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            };
            let target =
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature).properties(vec![
                    FilterProp::InZone { zone: Zone::Hand },
                    FilterProp::Counters {
                        counters: CounterMatch::Any,
                        comparator: Comparator::GE,
                        count: source_power(),
                    },
                    FilterProp::PtComparison {
                        stat: PtStat::Power,
                        scope: PtValueScope::Current,
                        comparator: Comparator::LE,
                        value: source_power(),
                    },
                ]));
            let ability = ResolvedAbility::new(
                Effect::CastFromZone {
                    target: target.clone(),
                    without_paying_mana_cost: true,
                    mode: CardPlayMode::Cast,
                    cast_transformed: false,
                    alt_ability_cost: None,
                    constraint: None,
                    duration: None,
                    driver: CastFromZoneDriver::PER_OBJECT_LINGERING,
                    mana_spend_permission: None,
                    additional_cost: None,
                    cast_cost_modifier: None,
                    caster: TargetFilter::Controller,
                },
                vec![],
                source,
                PlayerId(0),
            );

            let mut events = Vec::new();
            resolve(&mut state, &ability, &mut events)
                .expect("the production private cast path must open a pause");
            let pending = state
                .active_ability_continuation()
                .expect("the private choice must retain its frozen continuation");
            let Effect::CastFromZone {
                target: TargetFilter::Typed(frozen),
                driver: CastFromZoneDriver::DuringResolution,
                ..
            } = &pending.chain.effect
            else {
                panic!("the pause must retain a frozen during-resolution CastFromZone policy");
            };
            assert!(matches!(
                frozen.properties.as_slice(),
                [
                    FilterProp::InZone { .. },
                    FilterProp::Counters {
                        count: QuantityExpr::Fixed { value: 0 },
                        ..
                    },
                    FilterProp::PtComparison {
                        value: QuantityExpr::Fixed { value: -3 },
                        ..
                    }
                ]
            ));

            // A positive mutation would make a live counter threshold 5; a
            // more-negative mutation would make a live P/T threshold -5. The
            // same paused policy must survive either hostile change.
            state
                .objects
                .get_mut(&source)
                .unwrap()
                .set_power(Some(changed_source_power));
            apply_as_current(&mut state, GameAction::SelectCards { cards: vec![spell] })
                .expect("the frozen private policy must accept its selected spell after resume");
            assert_eq!(state.objects[&spell].zone, Zone::Stack);
        }
    }

    /// The direct `TargetFilter` carriers owned by
    /// `freeze_resolution_cast_filter` must all recurse into their nested
    /// policies. `ChosenDamageSource::None` is deliberately a leaf: it carries
    /// no filter to bind, while its `Some` sibling does.
    #[test]
    fn resolution_filter_freeze_recurses_through_every_direct_filter_carrier() {
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(8_001),
            PlayerId(0),
            "Filter Source".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&source).unwrap().set_power(Some(4));
        let ability = ResolvedAbility::new(Effect::NoOp, vec![], source, PlayerId(0));
        let tracked_id = TrackedSetId(17);
        let filter = TargetFilter::And {
            filters: vec![
                TargetFilter::Not {
                    filter: Box::new(source_power_cmc_filter()),
                },
                TargetFilter::Or {
                    filters: vec![source_power_cmc_filter(), TargetFilter::Any],
                },
                TargetFilter::TrackedSetFiltered {
                    id: tracked_id,
                    filter: Box::new(source_power_cmc_filter()),
                    caused_by: Some(ThisWayCause::Exiled),
                },
                TargetFilter::ChosenDamageSource {
                    filter: Some(Box::new(source_power_cmc_filter())),
                },
                TargetFilter::ChosenDamageSource { filter: None },
            ],
        };

        let frozen = freeze_resolution_cast_filter(&state, &ability, filter, None);
        let TargetFilter::And { filters } = frozen else {
            panic!("expected top-level And after freezing");
        };
        assert_eq!(filters.len(), 5, "all direct carrier branches survive");

        let TargetFilter::Not { filter } = &filters[0] else {
            panic!("Not carrier was not preserved: {:?}", filters[0]);
        };
        assert_cmc_was_frozen(filter, 4);

        let TargetFilter::Or {
            filters: or_filters,
        } = &filters[1]
        else {
            panic!("Or carrier was not preserved: {:?}", filters[1]);
        };
        assert_eq!(or_filters.len(), 2, "Or sibling branch must survive");
        assert_cmc_was_frozen(&or_filters[0], 4);
        assert_eq!(or_filters[1], TargetFilter::Any, "Or sibling is retained");

        let TargetFilter::TrackedSetFiltered {
            id,
            filter,
            caused_by,
        } = &filters[2]
        else {
            panic!(
                "TrackedSetFiltered carrier was not preserved: {:?}",
                filters[2]
            );
        };
        assert_eq!(*id, tracked_id, "tracked-set identity must survive binding");
        assert_eq!(
            *caused_by,
            Some(ThisWayCause::Exiled),
            "tracked-set cause must survive binding"
        );
        assert_cmc_was_frozen(filter, 4);

        let TargetFilter::ChosenDamageSource {
            filter: Some(filter),
        } = &filters[3]
        else {
            panic!(
                "ChosenDamageSource(Some) carrier was not preserved: {:?}",
                filters[3]
            );
        };
        assert_cmc_was_frozen(filter, 4);
        assert!(
            matches!(
                filters[4],
                TargetFilter::ChosenDamageSource { filter: None }
            ),
            "ChosenDamageSource(None) must remain an unqualified leaf"
        );
    }

    fn add_spell_mdfc(state: &mut GameState, zone: Zone) -> ObjectId {
        let spell = create_object(
            state,
            CardId(8_002),
            PlayerId(0),
            "Frozen Front".to_string(),
            zone,
        );
        let object = state.objects.get_mut(&spell).unwrap();
        object.card_types.core_types.push(CoreType::Sorcery);
        object.base_card_types = object.card_types.clone();
        object.mana_cost = ManaCost::generic(3);
        object.base_mana_cost = object.mana_cost.clone();
        let mut back_types = crate::types::card_type::CardType::default();
        back_types.core_types.push(CoreType::Instant);
        object.back_face = Some(crate::game::game_object::BackFaceData {
            name: "Frozen Back".to_string(),
            card_types: back_types,
            mana_cost: ManaCost::generic(4),
            layout_kind: Some(LayoutKind::Modal),
            ..Default::default()
        });
        spell
    }

    fn add_targeted_aura_to_hand(state: &mut GameState, card_id: CardId) -> ObjectId {
        let aura = add_card_to_hand(state, PlayerId(0), card_id);
        let object = state.objects.get_mut(&aura).unwrap();
        object.card_types.core_types = vec![CoreType::Enchantment];
        object.card_types.subtypes.push("Aura".to_string());
        object.base_card_types = object.card_types.clone();
        object.base_mana_cost = object.mana_cost.clone();
        object
            .keywords
            .push(crate::types::keywords::Keyword::Enchant(
                TargetFilter::Typed(TypedFilter::creature()),
            ));
        object.base_keywords = object.keywords.clone();
        aura
    }

    fn add_targeted_modal_aura_to_hand(state: &mut GameState, card_id: CardId) -> ObjectId {
        let aura = add_targeted_aura_to_hand(state, card_id);
        let mut back_types = crate::types::card_type::CardType::default();
        back_types.core_types.push(CoreType::Enchantment);
        back_types.subtypes.push("Aura".to_string());
        state.objects.get_mut(&aura).unwrap().back_face =
            Some(crate::game::game_object::BackFaceData {
                name: "Targeted Aura Back".to_string(),
                card_types: back_types,
                mana_cost: ManaCost::generic(2),
                keywords: vec![crate::types::keywords::Keyword::Enchant(
                    TargetFilter::Typed(TypedFilter::creature()),
                )],
                layout_kind: Some(LayoutKind::Modal),
                ..Default::default()
            });
        aura
    }

    fn immediate_hand_aura_ability(source: ObjectId) -> (TargetFilter, ResolvedAbility) {
        let target = TargetFilter::Typed(TypedFilter::new(TypeFilter::Enchantment));
        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: target.clone(),
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        (target, ability)
    }

    #[test]
    fn private_immediate_candidates_isolate_rejected_and_face_swapped_siblings() {
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(8_010),
            PlayerId(0),
            "Immediate cast source".to_string(),
            Zone::Battlefield,
        );
        let rejected = add_card_to_hand(&mut state, PlayerId(0), CardId(8_011));
        state
            .objects
            .get_mut(&rejected)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];
        let back_only = add_spell_mdfc(&mut state, Zone::Hand);
        let later = add_card_to_hand(&mut state, PlayerId(0), CardId(8_012));
        state.objects.get_mut(&later).unwrap().card_types.core_types = vec![CoreType::Instant];
        let target = TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant));
        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: target.clone(),
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );

        let eligible = compute_hand_pick_eligible(&state, &ability, &target, Zone::Hand);
        assert_eq!(eligible, vec![back_only, later]);
        assert_eq!(state.objects[&back_only].name, "Frozen Front");
        assert!(!state.objects[&back_only].modal_back_face);
        assert_eq!(state.objects[&rejected].name, "Hand Spell");
        assert_eq!(state.objects[&later].name, "Hand Spell");
    }

    /// The private immediate-cast traversal shares one flushed projection
    /// baseline across its hand pool. Targeted one- and two-face cards still
    /// get isolated candidate/face clones, but must not re-enter the public
    /// target helper's clone-and-flush fallback for every face.
    #[test]
    fn private_immediate_targeted_candidates_use_one_baseline_without_target_fallback() {
        for (face_count, make_card) in [
            (
                1_u32,
                add_targeted_aura_to_hand as fn(&mut GameState, CardId) -> ObjectId,
            ),
            (2_u32, add_targeted_modal_aura_to_hand),
        ] {
            for candidate_count in [1_u32, 3] {
                let mut state = make_test_state();
                let source = create_object(
                    &mut state,
                    CardId(8_100),
                    PlayerId(0),
                    "Immediate target-cast source".to_string(),
                    Zone::Battlefield,
                );
                let target_creature = create_object(
                    &mut state,
                    CardId(8_101),
                    PlayerId(1),
                    "Target creature".to_string(),
                    Zone::Battlefield,
                );
                state
                    .objects
                    .get_mut(&target_creature)
                    .unwrap()
                    .card_types
                    .core_types
                    .push(CoreType::Creature);
                {
                    let object = state.objects.get_mut(&target_creature).unwrap();
                    object.base_card_types = object.card_types.clone();
                }
                let expected: Vec<_> = (0..candidate_count)
                    .map(|index| make_card(&mut state, CardId(8_110 + u64::from(index))))
                    .collect();
                let (filter, ability) = immediate_hand_aura_ability(source);
                let original_state = serde_json::to_value(&state).unwrap();

                crate::game::casting::reset_resolution_cast_projection_measurements();
                let eligible = compute_hand_pick_eligible(&state, &ability, &filter, Zone::Hand);
                let measurements = crate::game::casting::resolution_cast_projection_measurements();

                assert_eq!(eligible, expected, "all targeted faces stay eligible");
                assert_eq!(measurements.baseline_clones, 1);
                assert_eq!(measurements.baseline_flushes, 1);
                assert_eq!(measurements.candidate_clones, candidate_count);
                assert_eq!(measurements.face_clones, candidate_count * (face_count - 1));
                assert_eq!(
                    measurements.projected_target_checks,
                    candidate_count * face_count
                );
                assert_eq!(measurements.target_helper_fallback_clone_flushes, 0);
                assert_eq!(
                    serde_json::to_value(&state).unwrap(),
                    original_state,
                    "projection must be read-only"
                );
            }
        }
    }

    /// Keldon Flamesage's parsed attack trigger reaches its real Dig choice and
    /// optional cast, and freezes the kept card (the card exiled "from among
    /// them") into the MDFC face-choice policy.
    #[test]
    fn keldon_flamesage_parsed_trigger_reaches_modal_choice_with_kept_card_policy() {
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(8_003),
            PlayerId(0),
            "Keldon Flamesage".to_string(),
            Zone::Battlefield,
        );
        {
            let object = state.objects.get_mut(&source).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.base_card_types = object.card_types.clone();
            object.set_power(Some(4));
            object.set_copiable_base_power(Some(4));
        }
        let spell = add_spell_mdfc(&mut state, Zone::Library);
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Enlist\nWhenever this creature attacks, look at the top X cards of your library, where X is this creature's power. You may exile an instant or sorcery card with mana value X or less from among them. Put the rest on the bottom of your library in a random order. You may cast the exiled card without paying its mana cost.",
            "Keldon Flamesage",
            &["Enlist".to_string()],
            &["Creature".to_string()],
            &["Human".to_string(), "Shaman".to_string()],
        );
        let attack_trigger = parsed
            .triggers
            .iter()
            .find(|trigger| matches!(trigger.mode, crate::types::triggers::TriggerMode::Attacks))
            .and_then(|trigger| trigger.execute.as_deref())
            .expect("Keldon Flamesage must retain its parsed attack trigger");
        let ability = crate::game::ability_utils::build_resolved_from_def(
            attack_trigger,
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0)
            .expect("parsed Keldon trigger must begin resolving");
        // CR 701.20e + CR 608.2c: the exile-from-among clause is the look's own
        // kept selection; only the eligible instant/sorcery is selectable.
        match &state.waiting_for {
            WaitingFor::DigChoice {
                selectable_cards, ..
            } => assert_eq!(
                *selectable_cards,
                vec![spell],
                "Keldon's Dig choice offers only the eligible MDFC"
            ),
            other => panic!("expected Keldon's parsed Dig choice, got {other:?}"),
        }
        apply_as_current(&mut state, GameAction::SelectCards { cards: vec![spell] })
            .expect("selecting Keldon's eligible card must continue its trigger");
        assert!(
            matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "expected Keldon's parsed optional cast before its face choice, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            state.waiting_for.acting_player(),
            Some(PlayerId(0)),
            "Keldon's optional cast must belong to its controller"
        );
        assert_eq!(
            state
                .active_optional_effect_frame()
                .map(|frame| frame.ability.source_id),
            Some(source),
            "Keldon's optional cast must belong to the parsed source"
        );
        apply_as_current(
            &mut state,
            GameAction::DecideOptionalEffect { accept: true },
        )
        .expect("accepting Keldon's parsed optional cast must continue its trigger");
        assert_eq!(
            state.objects[&spell].zone,
            Zone::Exile,
            "reach guard: the parsed trigger exiled Keldon's selected MDFC"
        );
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::ModalFaceChoice {
                    player: PlayerId(0),
                    object_id,
                    card_id: CardId(8_002),
                    ..
                } if object_id == spell
            ),
            "the parsed Keldon cast reaches the MDFC face election, got {:?}",
            state.waiting_for
        );
        let cleanup = state.objects[&spell]
            .casting_permissions
            .last()
            .and_then(|permission| match permission {
                CastingPermission::ExileWithAltCost {
                    resolution_cleanup: Some(cleanup),
                    ..
                } => Some(cleanup),
                _ => None,
            })
            .expect("Keldon's modal election must retain its resolution cleanup policy");
        // CR 608.2c: "the exiled card" is the Dig's kept selection; the
        // resolution-cast policy freezes that exact card.
        assert_eq!(
            cleanup.face_policy.filter,
            TargetFilter::SpecificObject { id: spell },
            "Keldon's installed policy is restricted to the kept card"
        );
        apply_as_current(&mut state, GameAction::ChooseModalFace { back_face: true })
            .expect("the player must be able to cast Keldon's eligible back face");
        assert_eq!(state.objects[&spell].zone, Zone::Stack);
        assert_eq!(state.objects[&spell].name, "Frozen Back");
    }

    /// A private hand pick must bind a nested `LastRevealed` anaphor to the
    /// selected object before its modal-face prompt. Changing the live reveal
    /// window after that binding must not invalidate the already selected card.
    #[test]
    fn hand_pick_binds_nested_last_revealed_before_modal_face_choice() {
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(8_004),
            PlayerId(0),
            "Private Pick Source".to_string(),
            Zone::Battlefield,
        );
        let spell = add_spell_mdfc(&mut state, Zone::Hand);
        let hostile_reveal = add_card_to_hand(&mut state, PlayerId(0), CardId(8_005));
        let tracked_id = TrackedSetId(23);
        state.tracked_object_sets.insert(tracked_id, vec![spell]);
        state.last_revealed_ids = vec![spell];

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::And {
                    filters: vec![
                        TargetFilter::Typed(
                            TypedFilter::default()
                                .with_type(TypeFilter::Card)
                                .properties(vec![FilterProp::InZone { zone: Zone::Hand }]),
                        ),
                        TargetFilter::TrackedSetFiltered {
                            id: tracked_id,
                            filter: Box::new(TargetFilter::LastRevealed),
                            caused_by: None,
                        },
                    ],
                },
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events)
            .expect("private hand pick with a tracked revealed spell must open");
        assert!(
            matches!(
                &state.waiting_for,
                WaitingFor::EffectZoneChoice {
                    player: PlayerId(0),
                    cards,
                    count: 1,
                    min_count: 0,
                    up_to: true,
                    effect_kind: EffectKind::CastFromZone,
                    zone: Zone::Hand,
                    ..
                } if cards == &vec![spell]
            ),
            "the real private-zone prompt must expose only the tracked revealed spell, got {:?}",
            state.waiting_for
        );

        apply_as_current(&mut state, GameAction::SelectCards { cards: vec![spell] })
            .expect("selecting the eligible private-zone spell must begin its cast");
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::ModalFaceChoice {
                    player: PlayerId(0),
                    object_id,
                    card_id: CardId(8_002),
                    ..
                } if object_id == spell
            ),
            "the selected spell MDFC must pause at a real modal-face choice, got {:?}",
            state.waiting_for
        );
        let cleanup = state.objects[&spell]
            .casting_permissions
            .last()
            .and_then(|permission| match permission {
                CastingPermission::ExileWithAltCost {
                    resolution_cleanup: Some(cleanup),
                    ..
                } => Some(cleanup),
                _ => None,
            })
            .expect("the modal election must retain its resolution cleanup policy");
        let TargetFilter::And { filters } = &cleanup.face_policy.filter else {
            panic!(
                "the selected policy must retain both hand and tracked-set legs, got {:?}",
                cleanup.face_policy.filter
            );
        };
        let (bound_id, bound_filter, bound_cause) = filters
            .iter()
            .find_map(|filter| match filter {
                TargetFilter::TrackedSetFiltered {
                    id,
                    filter,
                    caused_by,
                } => Some((*id, filter, *caused_by)),
                _ => None,
            })
            .expect("the installed policy must retain its concrete tracked-set leg");
        assert_eq!(
            bound_id, tracked_id,
            "tracked-set identity must be preserved"
        );
        assert_eq!(bound_cause, None, "tracked-set cause must be preserved");
        assert!(
            matches!(
                &**bound_filter,
                TargetFilter::SpecificObject { id } if *id == spell
            ),
            "the nested LastRevealed filter must bind to the selected object, got {bound_filter:?}"
        );

        state.last_revealed_ids = vec![hostile_reveal];
        apply_as_current(&mut state, GameAction::ChooseModalFace { back_face: true })
            .expect("the bound private policy must not reread the hostile reveal window");
        assert_eq!(state.objects[&spell].zone, Zone::Stack);
        assert_eq!(state.objects[&spell].name, "Frozen Back");
    }

    #[test]
    fn play_mode_without_paying_stamps_zero_cost_cast_and_play_from_exile() {
        let mut state = make_test_state();
        let obj_id = add_card_to_exile(&mut state, PlayerId(1), CardId(100));

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Any,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Play,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = state.objects.get(&obj_id).unwrap();

        assert!(
            obj.casting_permissions.iter().any(|p| matches!(
                p,
                CastingPermission::ExileWithAltCost {
                    cost,
                    granted_to: Some(PlayerId(0)),
                    duration: None,
                    ..
                } if *cost == ManaCost::zero()
            )),
            "play-mode without-paying must grant a zero-cost exile alt-cost cast permission"
        );

        assert!(
            obj.casting_permissions.iter().any(|p| matches!(
                p,
                CastingPermission::PlayFromExile {
                    duration: Duration::Permanent,
                    granted_to,
                    source_id: Some(ObjectId(999)),
                    source_name: None,
                    exiled_by_ability_controller: Some(PlayerId(0)),
                    mana_spend_permission: None,
                    card_filter: None,
                    ..
                } if *granted_to == PlayerId(0)
            )),
            "play-mode without-paying must also stamp PlayFromExile for face-down exile look/play"
        );
    }

    #[test]
    fn play_mode_with_alt_ability_cost_does_not_stamp_play_from_exile() {
        let mut state = make_test_state();
        let obj_id = add_card_to_exile(&mut state, PlayerId(1), CardId(101));

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Any,
                without_paying_mana_cost: false,
                mode: CardPlayMode::Play,
                cast_transformed: false,
                alt_ability_cost: Some(
                    crate::types::ability::AbilityCost::KeywordCostOfCastSpell {
                        keyword: crate::types::keywords::KeywordKind::Suspend,
                    },
                ),
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = state.objects.get(&obj_id).unwrap();
        assert!(
            !obj.casting_permissions
                .iter()
                .any(|p| matches!(p, CastingPermission::PlayFromExile { .. })),
            "play-mode with alt-ability cost is a spell-cost override; it must not accidentally grant PlayFromExile"
        );
        assert!(
            obj.casting_permissions
                .iter()
                .any(|p| matches!(p, CastingPermission::ExileWithAltAbilityCost { .. })),
            "play-mode with alt-ability cost must still grant ExileWithAltAbilityCost"
        );
    }

    fn electrodominance_hand_ability(max_value: i32) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Typed(
                    TypedFilter::default()
                        .with_type(TypeFilter::Card)
                        .controller(ControllerRef::You)
                        .properties(vec![
                            FilterProp::InZone { zone: Zone::Hand },
                            FilterProp::Cmc {
                                comparator: Comparator::LE,
                                value: QuantityExpr::Fixed { value: max_value },
                            },
                        ]),
                ),
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            ObjectId(999),
            PlayerId(0),
        )
    }

    /// The continuation, rather than the hand-zone shape later observed by the
    /// choice resolver, owns the private-pick casting mechanism. Only an
    /// untimed, free spell cast receives the resolution-time driver; every
    /// nearby lingering hand grant must retain its parsed driver.
    #[test]
    fn private_hand_pick_stashes_during_resolution_only_for_exact_free_spell_cast() {
        fn stashed_driver(ability: ResolvedAbility) -> CastFromZoneDriver {
            let mut state = make_test_state();
            let _ = add_card_to_hand(&mut state, PlayerId(0), CardId(5_240));
            let mut events = vec![];

            resolve(&mut state, &ability, &mut events).unwrap();

            let pending = state
                .active_ability_continuation()
                .expect("eligible private hand pick must stash its continuation");
            let Effect::CastFromZone { driver, .. } = &pending.chain.effect else {
                panic!("private hand pick must stash CastFromZone");
            };
            *driver
        }

        assert_eq!(
            stashed_driver(electrodominance_hand_ability(3)),
            CastFromZoneDriver::DuringResolution,
            "the exact free, untimed Cast hand pick must cast during resolution"
        );

        let mut timed_free_cast = electrodominance_hand_ability(3);
        let Effect::CastFromZone { duration, .. } = &mut timed_free_cast.effect else {
            unreachable!("fixture is CastFromZone");
        };
        *duration = Some(Duration::UntilEndOfTurn);
        assert_eq!(
            stashed_driver(timed_free_cast),
            CastFromZoneDriver::PER_OBJECT_LINGERING,
            "a timed free hand cast keeps its lingering driver"
        );

        let mut free_play = electrodominance_hand_ability(3);
        let Effect::CastFromZone { mode, .. } = &mut free_play.effect else {
            unreachable!("fixture is CastFromZone");
        };
        *mode = CardPlayMode::Play;
        assert_eq!(
            stashed_driver(free_play),
            CastFromZoneDriver::PER_OBJECT_LINGERING,
            "a free hand play is not a resolution-time spell cast"
        );

        let mut full_cost = electrodominance_hand_ability(3);
        let Effect::CastFromZone {
            without_paying_mana_cost,
            ..
        } = &mut full_cost.effect
        else {
            unreachable!("fixture is CastFromZone");
        };
        *without_paying_mana_cost = false;
        assert_eq!(
            stashed_driver(full_cost),
            CastFromZoneDriver::PER_OBJECT_LINGERING,
            "a full-cost hand cast keeps its lingering driver"
        );

        let mut alternative_cost = electrodominance_hand_ability(3);
        let Effect::CastFromZone {
            alt_ability_cost, ..
        } = &mut alternative_cost.effect
        else {
            unreachable!("fixture is CastFromZone");
        };
        *alt_ability_cost = Some(crate::types::ability::AbilityCost::Mana {
            cost: ManaCost::generic(1),
        });
        assert_eq!(
            stashed_driver(alternative_cost),
            CastFromZoneDriver::PER_OBJECT_LINGERING,
            "an alternate-cost hand grant keeps its lingering driver"
        );
    }

    #[test]
    fn graveyard_target_grant_stays_in_graveyard_with_timed_permission() {
        let mut state = make_test_state();
        let obj_id = add_card_to_graveyard(&mut state, PlayerId(0), CardId(400));

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: false,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: Some(Duration::UntilEndOfTurn),
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = state.objects.get(&obj_id).unwrap();
        assert_eq!(obj.zone, Zone::Graveyard);
        assert!(obj.casting_permissions.iter().any(|p| matches!(
            p,
            CastingPermission::ExileWithAltCost {
                cost,
                duration: Some(Duration::UntilEndOfTurn),
                granted_to: Some(PlayerId(0)),
                ..
            } if *cost == ManaCost::zero()
        )));
    }

    /// Issue #2884 / #852 — Memory Plunder (opponent graveyard) and Torrential
    /// Gearhulk (own graveyard): immediate "you may cast target … from a
    /// graveyard without paying its mana cost" must cast during resolution.
    #[test]
    fn opponent_graveyard_free_cast_moves_directly_to_stack() {
        let mut state = make_test_state();
        // Target sits in PlayerId(1)'s graveyard; the ability controller is P0.
        let obj_id = {
            let id = add_card_to_graveyard(&mut state, PlayerId(1), CardId(2884));
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Instant);
            id
        };

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 608.2g + CR 601.2a: the card was cast during resolution, moving
        // from the opponent's graveyard directly to the stack. A graveyard→exile
        // pre-move would make this rules-incorrect for zone-change consumers.
        let obj = state.objects.get(&obj_id).unwrap();
        assert_eq!(
            obj.zone,
            Zone::Stack,
            "the free cast must put the targeted spell on the stack during resolution"
        );
        assert!(
            events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Graveyard),
                        to: Zone::Stack,
                        ..
                    } if *object_id == obj_id
                )
            }),
            "the free cast must move from the opponent's graveyard directly to the stack"
        );
        assert!(
            !events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Graveyard),
                        to: Zone::Exile,
                        ..
                    } if *object_id == obj_id
                )
            }),
            "Memory Plunder must not fake an exile origin before casting"
        );
    }

    /// CR 115.1 + CR 608.2g: only the untargeted shape the parser marks
    /// (`TargetChoiceTiming::Resolution`) opens the resolution-time graveyard
    /// pick. The same free graveyard cast announced as a target that arrives
    /// with no target names no card and casts nothing.
    #[test]
    fn graveyard_pick_opens_only_for_the_untargeted_shape() {
        for timing in [TargetChoiceTiming::Resolution, TargetChoiceTiming::Stack] {
            let mut state = make_test_state();
            let card = add_card_to_graveyard(&mut state, PlayerId(0), CardId(9334));
            state
                .objects
                .get_mut(&card)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Instant);
            let mut ability = ResolvedAbility::new(
                Effect::CastFromZone {
                    target: TargetFilter::Typed(
                        TypedFilter::new(TypeFilter::Instant)
                            .controller(ControllerRef::You)
                            .properties(vec![FilterProp::InZone {
                                zone: Zone::Graveyard,
                            }]),
                    ),
                    without_paying_mana_cost: true,
                    mode: CardPlayMode::Cast,
                    cast_transformed: false,
                    alt_ability_cost: None,
                    constraint: None,
                    duration: None,
                    driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                    mana_spend_permission: None,
                    additional_cost: None,
                    cast_cost_modifier: None,
                    caster: TargetFilter::Controller,
                },
                vec![],
                ObjectId(999),
                PlayerId(0),
            );
            ability.target_choice_timing = timing;

            resolve(&mut state, &ability, &mut Vec::new()).unwrap();

            let picked = match &state.waiting_for {
                WaitingFor::EffectZoneChoice { cards, .. } => Some(cards.clone()),
                _ => None,
            };
            let expected = (timing == TargetChoiceTiming::Resolution).then(|| vec![card]);
            assert_eq!(picked, expected, "{timing:?}");
            assert_eq!(state.objects[&card].zone, Zone::Graveyard, "{timing:?}");
        }
    }

    #[test]
    fn own_graveyard_immediate_free_cast_moves_directly_to_stack() {
        let mut state = make_test_state();
        let obj_id = {
            let id = add_card_to_graveyard(&mut state, PlayerId(0), CardId(852));
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Instant);
            id
        };

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&obj_id).map(|obj| obj.zone),
            Some(Zone::Stack),
            "Torrential Gearhulk class free casts must move from own graveyard to stack during resolution"
        );
    }

    /// Issue #1520 — suspend last-time-counter free cast must actually CAST the
    /// card as the trigger resolves (CR 702.62a), not merely grant a lingering
    /// `ExileWithAltCost` permission that the player has to act on later. The
    /// reported bug: removing the last time counter from a suspended Treasure
    /// Cruise prompts "cast it?", but accepting does nothing — the spell is
    /// never put on the stack because the resolver only stamped a permission.
    ///
    /// Discriminator: drive the synthesized last-counter `CastFromZone` body
    /// (self-targeting, `without_paying_mana_cost`) on a suspended sorcery and
    /// assert the spell lands on the stack at zero cost. Pre-fix the stack is
    /// empty (the card sits in exile holding only a permission); post-fix the
    /// cast-during-resolution path puts it on the stack.
    #[test]
    fn suspend_last_counter_free_cast_puts_spell_on_stack() {
        use crate::types::keywords::Keyword;
        use crate::types::mana::ManaCost as MC;
        use crate::types::phase::Phase;

        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state.phase = Phase::Upkeep;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);

        // A suspended sorcery owned/controlled by PlayerId(0) — Treasure Cruise
        // is a sorcery with no targets ("Draw three cards"). It sits in exile
        // with the Suspend keyword; its last time counter has just been removed.
        let suspended = create_object(
            &mut state,
            CardId(7001),
            PlayerId(0),
            "Treasure Cruise".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&suspended).unwrap();
            obj.card_types.core_types.push(CoreType::Sorcery);
            obj.base_card_types = obj.card_types.clone();
            obj.mana_cost = MC::generic(7);
            obj.keywords.push(Keyword::Suspend {
                count: crate::types::keywords::SuspendCount::Fixed(0),
                cost: MC::zero(),
            });
            obj.base_keywords = obj.keywords.clone();
        }

        // The synthesized last-counter cast trigger body (CR 702.62a):
        // `build_suspend_last_counter_cast_trigger` executes this exact effect
        // when the final time counter is removed.
        let cast_ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::SelfRef,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(suspended)],
            suspended,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &cast_ability, &mut events).unwrap();

        // CR 702.62a: the player accepted the optional cast — the spell must be
        // cast as the trigger resolves and placed on the stack. A bare
        // permission grant (card still in exile, empty stack) is the bug.
        assert_eq!(
            state.stack.len(),
            1,
            "suspend last-counter cast (CR 702.62a) must put the spell on the \
             stack, not just grant a lingering ExileWithAltCost permission"
        );
        assert_eq!(
            state.objects.get(&suspended).map(|o| o.zone),
            Some(Zone::Stack),
            "the suspended card must move to the stack when cast for free"
        );
        // CR 702.62a: cast WITHOUT paying its mana cost — no mana was spent.
        assert!(
            state.players.iter().all(|p| p.mana_pool.total() == 0),
            "the free cast must not require or consume mana"
        );
    }

    /// The state of `state` in such a save: a card with "deals 2 damage to `target`" in exile, its
    /// uncast copy on the stack, and the instruction that casts the copy.
    fn exiled_card_with_a_copy_on_the_stack(
        state: &mut GameState,
        target: TargetFilter,
    ) -> (ObjectId, ObjectId, ResolvedAbility) {
        use std::sync::Arc;

        use crate::game::effects::copy_spell;
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, CopyRetargetPermission, QuantityExpr,
        };

        let scepter_id = ObjectId(5);
        let imprint_spell = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 2 },
                target,
                damage_source: None,
                excess: None,
            },
        );
        let imprint_id = create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Shock".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&imprint_id).unwrap().abilities = Arc::new(vec![imprint_spell]);
        state
            .tracked_object_sets
            .insert(crate::types::identifiers::TrackedSetId(0), vec![imprint_id]);

        let copy_ability = ResolvedAbility::new(
            Effect::CopySpell {
                target: TargetFilter::TrackedSet {
                    id: crate::types::identifiers::TrackedSetId(0),
                },
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                copier: None,
                additional_modifications: vec![],
                starting_loyalty_from_casualty_sacrifice: false,
            },
            vec![],
            scepter_id,
            PlayerId(0),
        );
        copy_spell::resolve(state, &copy_ability, &mut Vec::new()).unwrap();
        let copy_id = state.stack.back().expect("copy on stack").id;
        assert_eq!(state.objects[&copy_id].cast_occurrence, None);
        assert!(state.spells_cast_this_turn_by_player.is_empty());

        let cast_ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(copy_id)],
            scepter_id,
            PlayerId(0),
        );
        (imprint_id, copy_id, cast_ability)
    }

    /// CR 608.2g + CR 707.12 (issue #4792): a saved game from before Isochron Scepter made its
    /// copy in exile can hold the copy on the stack, with its `CastFromZone { ParentTarget,
    /// DuringResolution }` still to come. The cast completes there. The copy must not be routed
    /// through `initiate_cast_during_resolution` — Stack is not a castable zone.
    #[test]
    fn stack_spell_copy_parent_target_casts_without_zone_move() {
        use crate::types::game_state::{StackEntry, StackEntryKind};

        let mut state = make_test_state();
        let target_creature = create_object(
            &mut state,
            CardId(99),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&target_creature).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
        }

        let (imprint_id, copy_id, cast_ability) =
            exiled_card_with_a_copy_on_the_stack(&mut state, TargetFilter::Any);
        let mut events = Vec::new();
        resolve(&mut state, &cast_ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&imprint_id).map(|o| o.zone),
            Some(Zone::Exile),
            "imprinted card stays in exile"
        );
        assert_eq!(
            state.objects.get(&copy_id).map(|o| o.zone),
            Some(Zone::Stack),
            "copy remains on the stack"
        );
        // CR 601.2i: the copy is cast only once its targets are announced.
        assert!(
            !events.iter().any(|event| {
                matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == copy_id)
            }),
            "the copy is not cast before its announcement completes"
        );
        assert_eq!(state.objects[&copy_id].cast_occurrence, None);
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::CopyRetarget { copy_id: cid, .. } if cid == copy_id
            ),
            "targeted copy must open retarget selection, got {:?}",
            state.waiting_for
        );

        // Choose a target and finalize the cast.
        let events = apply_as_current(
            &mut state,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target_creature)),
            },
        )
        .expect("choose shock target")
        .events;
        assert!(
            events.iter().any(|event| {
                matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == copy_id)
            }),
            "CastFromZone must complete the copy cast with SpellCast"
        );
        let occurrence = state.objects[&copy_id]
            .cast_occurrence
            .expect("the newly cast stack copy receives a fresh coordinate");
        assert_eq!(occurrence.caster, PlayerId(0));
        assert_eq!(occurrence.turn_journal_index, 0);
        assert_eq!(
            state
                .stack
                .iter()
                .find(|entry| entry.id == copy_id)
                .and_then(StackEntry::ability)
                .and_then(|ability| ability.cast_occurrence),
            Some(occurrence)
        );
        assert_eq!(
            state.spells_cast_this_turn_by_player[&PlayerId(0)][0].spell_object_id,
            Some(copy_id)
        );
        assert!(
            state.stack.iter().any(|entry| {
                matches!(
                    entry,
                    StackEntry {
                        id,
                        kind: StackEntryKind::Spell { .. },
                        ..
                    } if *id == copy_id
                )
            }),
            "copy spell must remain on the stack after targeting"
        );
    }

    /// CR 704.5e: in a game saved at "you may cast the copy", with the copy already on the stack,
    /// a declined copy is not left there to resolve uncast. An older Arcane Bombardment asked with
    /// `target: Any` and the default driver, and named no copy.
    #[test]
    fn declined_stack_spell_copy_ceases_to_exist() {
        // The copy is named, or it is the copy of a card exiled with the source. A copy that
        // another source made is neither, and stays.
        for (names_the_copy, linked) in [(true, false), (false, true), (false, false)] {
            let mut state = make_test_state();
            let (imprint_id, copy_id, mut cast_ability) =
                exiled_card_with_a_copy_on_the_stack(&mut state, TargetFilter::Any);
            cast_ability.optional = true;
            if !names_the_copy {
                cast_ability.effect = serde_json::from_str(
                    r#"{"type":"CastFromZone","target":{"type":"Any"},"without_paying_mana_cost":true,"mode":"Cast"}"#,
                )
                .expect("the older card data");
                cast_ability.clear_targets();
            }
            if linked {
                state.exile_links.push(crate::types::game_state::ExileLink {
                    exiled_id: imprint_id,
                    source_id: cast_ability.source_id,
                    kind: crate::types::game_state::ExileLinkKind::TrackedBySource,
                    supplier: None,
                });
            }
            let mut events = Vec::new();
            crate::game::effects::resolve_ability_chain(&mut state, &cast_ability, &mut events, 0)
                .unwrap();
            assert!(
                matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
                "{:?}",
                state.waiting_for
            );
            assert_eq!(state.stack.back().map(|entry| entry.id), Some(copy_id));

            apply_as_current(
                &mut state,
                GameAction::DecideOptionalEffect { accept: false },
            )
            .expect("decline to cast the copy");
            let removed = names_the_copy || linked;
            assert_eq!(state.stack.is_empty(), removed, "{:?}", state.stack);
            assert_eq!(state.objects.contains_key(&copy_id), !removed);
            assert_eq!(state.objects[&imprint_id].zone, Zone::Exile);
        }
    }

    /// CR 601.2c + CR 608.2d + CR 704.5e: such a copy without a legal target can't be cast, so an
    /// optional cast is not offered. A cast that was already offered in the saved game takes the
    /// copy off the stack instead of leaving it to resolve uncast.
    #[test]
    fn stack_spell_copy_without_a_legal_target_ceases_to_exist() {
        let mut state = make_test_state();
        let (imprint_id, copy_id, cast_ability) = exiled_card_with_a_copy_on_the_stack(
            &mut state,
            TargetFilter::Typed(TypedFilter::creature()),
        );
        assert!(crate::game::effects::optional_instruction_is_infeasible(
            &state,
            &cast_ability,
            None
        ));
        let mut events = Vec::new();
        resolve(&mut state, &cast_ability, &mut events).unwrap();

        assert!(state.stack.is_empty(), "{:?}", state.stack);
        assert!(!state.objects.contains_key(&copy_id));
        assert_eq!(state.objects[&imprint_id].zone, Zone::Exile);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, GameEvent::SpellCast { .. })),
            "{events:?}"
        );
    }

    #[test]
    fn spell_cast_writer_error_mappings_are_explicit_and_non_panicking_for_stack_copy() {
        use crate::types::game_state::{StackEntry, StackEntryKind};
        use crate::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand};

        let mut state = make_test_state();
        state.waiting_for = WaitingFor::ResolveAllReady { epoch: 42 };
        let copy_id = create_object(
            &mut state,
            CardId(68_655),
            PlayerId(0),
            "Overflow Stack Copy".to_string(),
            Zone::Stack,
        );
        state.objects.get_mut(&copy_id).unwrap().is_copy = true;
        state.stack.push_back(StackEntry {
            id: copy_id,
            source_id: copy_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(68_655),
                ability: None,
                casting_variant: crate::types::game_state::CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        state.spells_cast_this_game.insert(PlayerId(0), u32::MAX);
        let cast = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(copy_id)],
            ObjectId(68_656),
            PlayerId(0),
        );
        let object_before = serde_json::to_value(&state.objects[&copy_id]).unwrap();
        let stack_before = state.stack.clone();
        let next_object_id_before = state.next_object_id;
        let journal_len_before = state.resolved_rules_journal.entries().len();
        let mut events = Vec::new();

        let error = resolve(&mut state, &cast, &mut events)
            .expect_err("the real stack-copy writer must propagate ledger overflow");
        assert!(matches!(
            error,
            EffectError::InvalidParam(ref message)
                if message == "failed to record stack spell copy cast: resolved ledger command overflows a counter"
        ));
        assert_eq!(
            serde_json::to_value(&state.objects[&copy_id]).unwrap(),
            object_before
        );
        assert_eq!(state.stack, stack_before);
        assert_eq!(state.next_object_id, next_object_id_before);
        assert!(events.is_empty());
        assert!(state.spells_cast_this_turn_by_player.is_empty());
        assert_eq!(
            state.resolved_rules_journal.entries().len(),
            journal_len_before
        );
        assert!(!state.resolved_rules_journal.entries().iter().any(|entry| {
            matches!(
                entry.command.as_ref(),
                Some(ResolvedRulesCommand::LedgerEdit(command))
                    if matches!(command.edit, ResolvedLedgerEdit::SpellCast { .. })
            )
        }));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ResolveAllReady { epoch: 42 }
        ));
    }

    /// CR 310.12b (#2876): Siege defeat — "exile it, then you may cast it
    /// transformed". The `CastFromZone { target: SelfRef }` sub-ability fires
    /// with an EMPTY `ability.targets` (the exile step doesn't pre-select a
    /// target; the source IS the card to cast). Without the SelfRef fallback in
    /// `resolve`, `target_ids` stays empty and the function returns early,
    /// leaving the Siege card in exile forever. With the fix, the source id is
    /// used directly and the card is cast onto the stack.
    ///
    /// Discriminating assertion: stack grows by 1 and the exiled card moves to
    /// Zone::Stack. Reverting the SelfRef fallback makes target_ids stay empty,
    /// hitting the early-return path — stack stays 0, card stays in exile.
    #[test]
    fn siege_self_ref_cast_with_empty_targets_casts_from_exile() {
        let mut state = make_test_state();
        let siege_id = create_object(
            &mut state,
            CardId(9001),
            PlayerId(0),
            "Invasion of Ikoria".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&siege_id).unwrap();
            obj.card_types.core_types.push(CoreType::Battle);
            obj.mana_cost = ManaCost::generic(4);
        }
        let captured_incarnation = state.objects[&siege_id].incarnation;

        // The Siege defeat sub-ability has SelfRef target and DuringResolution
        // driver. Crucially, ability.targets is EMPTY — the Siege card is the
        // source, not a pre-selected target.
        let mut ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::SelfRef,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: true,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![], // empty — the bug: source is the card to cast, not a named target
            siege_id,
            PlayerId(0),
        );
        ability.set_test_trigger_source_recursive(
            captured_incarnation,
            state.objects[&siege_id].card_id,
        );

        // CR 400.7j: mirror `resolve_top` — during resolution the resolving entry is
        // stashed in `state.resolving_stack_entry`, and the self-move re-latch reads
        // it to record that the resolving ability moved its OWN source. Without this
        // (as in production) the relatch cannot fire.
        state.resolving_stack_entry = Some(crate::types::game_state::StackEntry {
            id: siege_id,
            source_id: siege_id,
            controller: PlayerId(0),
            kind: crate::types::game_state::StackEntryKind::ActivatedAbility {
                source_id: siege_id,
                ability: Box::new(ability.clone()),
            },
        });

        let mut events = Vec::new();
        zones::move_to_zone(&mut state, siege_id, Zone::Exile, &mut events);
        // CR 400.7: under all-zone incarnation semantics the BF→Exile self-move now
        // bumps the epoch (it no longer stays stable). CR 400.7j: the re-latch record
        // captures the from→to incarnation so the same-resolution self-cast still
        // finds the moved source instead of going stale.
        assert!(
            state.objects[&siege_id].incarnation > captured_incarnation,
            "CR 400.7: the BF→Exile self-move bumps the Siege's incarnation"
        );
        assert!(
            ability.source_is_current(&state),
            "CR 400.7j: the re-latch keeps the self-cast source current after the move"
        );
        events.clear();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.stack.len(),
            1,
            "CR 310.12b: Siege defeat must put the card on the stack (cast it), \
             not silently return with it still in exile"
        );
        assert_eq!(
            state.objects.get(&siege_id).map(|o| o.zone),
            Some(Zone::Stack),
            "the Siege card must move from exile to the stack on defeat"
        );
    }

    #[test]
    fn grants_zero_cost_permission_on_exiled_card() {
        let mut state = make_test_state();
        let obj_id = add_card_to_exile(&mut state, PlayerId(1), CardId(100));

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Any,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        // Card should remain in exile with a zero-cost casting permission.
        let obj = state.objects.get(&obj_id).unwrap();
        assert_eq!(obj.zone, Zone::Exile);
        assert!(obj.casting_permissions.iter().any(|p| matches!(
            p,
            CastingPermission::ExileWithAltCost { cost, .. } if *cost == ManaCost::zero()
        )));
    }

    #[test]
    fn exiles_card_not_in_exile_then_grants_permission() {
        let mut state = make_test_state();
        let obj_id = create_object(
            &mut state,
            CardId(200),
            PlayerId(1),
            "Library Spell".to_string(),
            Zone::Library,
        );

        assert_eq!(state.objects.get(&obj_id).unwrap().zone, Zone::Library);

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Any,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        // Non-hand, non-graveyard cards should be moved to exile and granted permission.
        let obj = state.objects.get(&obj_id).unwrap();
        assert_eq!(obj.zone, Zone::Exile);
        assert!(obj.casting_permissions.iter().any(|p| matches!(
            p,
            CastingPermission::ExileWithAltCost { cost, .. } if *cost == ManaCost::zero()
        )));
    }

    #[test]
    fn without_paying_false_uses_card_mana_cost() {
        let mut state = make_test_state();
        let obj_id = add_card_to_exile(&mut state, PlayerId(1), CardId(300));

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Any,
                without_paying_mana_cost: false,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        // Permission should use the card's own mana cost ({3}).
        let obj = state.objects.get(&obj_id).unwrap();
        assert!(obj.casting_permissions.iter().any(|p| matches!(
            p,
            CastingPermission::ExileWithAltCost { cost, .. } if *cost == ManaCost::generic(3)
        )));
    }

    #[test]
    fn exiled_by_source_filter_materializes_linked_exile_cards_without_targets() {
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(999),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let instant = add_card_to_exile(&mut state, PlayerId(1), CardId(301));
        state
            .objects
            .get_mut(&instant)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);
        let creature = add_card_to_exile(&mut state, PlayerId(1), CardId(302));
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state.exile_links.push(ExileLink {
            exiled_id: instant,
            source_id: source,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });
        state.exile_links.push(ExileLink {
            exiled_id: creature,
            source_id: source,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::And {
                    filters: vec![
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)),
                        TargetFilter::ExiledBySource,
                    ],
                },
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut events = vec![];
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(
            state.objects[&instant].zone,
            Zone::Exile,
            "linked exile cards stay in exile while the cast permission is stamped"
        );
        assert!(state.objects[&instant]
            .casting_permissions
            .iter()
            .any(|p| matches!(
                p,
                CastingPermission::ExileWithAltCost { cost, .. } if *cost == ManaCost::zero()
            )));
        assert!(
            state.objects[&creature].casting_permissions.is_empty(),
            "composed filter must preserve the typed restriction"
        );
    }

    #[test]
    fn resolution_window_replaces_forwarded_targets_with_active_linked_batch() {
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(999),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let stale = add_card_to_exile(&mut state, PlayerId(1), CardId(303));
        let current = add_card_to_exile(&mut state, PlayerId(1), CardId(304));
        for exiled_id in [stale, current] {
            state.exile_links.push(ExileLink {
                exiled_id,
                source_id: source,
                kind: ExileLinkKind::TrackedBySource,
                supplier: None,
            });
        }
        let active_set = TrackedSetId(1);
        state.tracked_object_sets.insert(active_set, vec![current]);
        state.chain_tracked_set_id = Some(active_set);

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ExiledBySource,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::ResolutionWindow {
                    bounds: ResolutionCastWindow::default(),
                },
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(stale), TargetRef::Object(current)],
            source,
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    crate::types::game_state::CastOfferKind::FreeCastWindow {
                        candidates,
                        member_pool,
                        ..
                    },
                ..
            } => {
                assert_eq!(candidates, &vec![current]);
                assert_eq!(member_pool, &vec![current]);
            }
            other => panic!("expected active-batch cast offer, got {other:?}"),
        }
    }

    /// Issue #2019 — Kiora, Sovereign of the Deep: look-then-cast chains leave
    /// cards in the library via `last_revealed_ids`, but the parser binds the
    /// cast step to `ExiledBySource`. Without the library fallback the cast
    /// sub-ability silently no-ops.
    #[test]
    fn look_peek_exiled_by_source_cast_uses_last_revealed_library_cards() {
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(999),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let instant = create_object(
            &mut state,
            CardId(301),
            PlayerId(0),
            "Looked Instant".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&instant)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);
        state.objects.get_mut(&instant).unwrap().mana_cost = ManaCost::generic(3);
        state.last_revealed_ids = vec![instant];

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::And {
                    filters: vec![
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)),
                        TargetFilter::ExiledBySource,
                    ],
                },
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = state.objects.get(&instant).expect("looked card");
        assert_eq!(obj.zone, Zone::Exile, "library cast grant exiles the card");
        assert!(
            obj.casting_permissions.iter().any(|p| matches!(
                p,
                CastingPermission::ExileWithAltCost { cost, .. } if *cost == ManaCost::zero()
            )),
            "looked library card must receive a free cast permission"
        );
    }

    /// Issue #1313 — Electrodominance's "you may cast a spell with mana value X
    /// or less from your hand" must open a resolution-time hand pick, not
    /// silently no-op when `ability.targets` is empty.
    #[test]
    fn hand_cast_without_targets_emits_effect_zone_choice() {
        let mut state = make_test_state();
        let cheap = add_card_to_hand(&mut state, PlayerId(0), CardId(501));
        state.objects.get_mut(&cheap).unwrap().mana_cost = ManaCost::generic(2);
        let expensive = add_card_to_hand(&mut state, PlayerId(0), CardId(502));
        state.objects.get_mut(&expensive).unwrap().mana_cost = ManaCost::generic(5);

        let ability = electrodominance_hand_ability(3);

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                min_count,
                up_to,
                effect_kind,
                zone,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 1);
                assert_eq!(*min_count, 0);
                assert!(*up_to);
                assert_eq!(*effect_kind, EffectKind::CastFromZone);
                assert_eq!(*zone, Zone::Hand);
                assert!(cards.contains(&cheap));
                assert!(!cards.contains(&expensive));
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    #[test]
    fn hand_cast_without_eligible_cards_resolves_without_prompt() {
        let mut state = make_test_state();
        let expensive = add_card_to_hand(&mut state, PlayerId(0), CardId(503));
        state.objects.get_mut(&expensive).unwrap().mana_cost = ManaCost::generic(5);

        let ability = electrodominance_hand_ability(3);
        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!matches!(
            &state.waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ));
        assert!(state.active_ability_continuation().is_none());
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::CastFromZone,
                ..
            }
        )));
    }

    #[test]
    fn hand_cast_decline_consumes_prompt_without_permission() {
        let mut state = make_test_state();
        let cheap = add_card_to_hand(&mut state, PlayerId(0), CardId(504));
        let ability = electrodominance_hand_ability(3);

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();
        apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] }).unwrap();

        assert!(state.active_ability_continuation().is_none());
        assert_eq!(state.objects[&cheap].zone, Zone::Hand);
        assert!(state.objects[&cheap].casting_permissions.is_empty());
    }

    #[test]
    fn hand_cast_selection_casts_during_resolution_without_lingering_permission() {
        let mut state = make_test_state();
        let cheap = add_card_to_hand(&mut state, PlayerId(0), CardId(505));
        let ability = electrodominance_hand_ability(3);

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();
        apply_as_current(&mut state, GameAction::SelectCards { cards: vec![cheap] }).unwrap();

        assert_eq!(state.objects[&cheap].zone, Zone::Stack);
        assert!(
            matches!(
                state.objects[&cheap].casting_permissions.as_slice(),
                [CastingPermission::ExileWithAltCost {
                    // The accepted resolution cast retains its exact cleanup
                    // receipt while it is on the stack; terminal stack cleanup
                    // consumes the temporary permission.
                    resolution_cleanup: Some(_),
                    mana_spend_permission: None,
                    graveyard_replacement: None,
                    enters_with_counter: None,
                    enters_with_modifications,
                    ..
                }] if enters_with_modifications.is_empty()
            ),
            "the accepted hand cast must retain its resolution cleanup until stack exit"
        );

        crate::game::stack::resolve_top(&mut state, &mut events);
        assert!(
            state.objects[&cheap].casting_permissions.is_empty(),
            "normal Stack exit cleanup must remove the neutral consumed slot"
        );
    }

    /// CR 118.9 + CR 702.62a + CR 608.2g: The Face of Boe RUNTIME proof. Picking a
    /// suspend sorcery during resolution casts it WITHOUT paying its printed mana
    /// cost ({5}) and instead pays its colored suspend cost ({1}{U}) via the
    /// `ExileWithAltCost` override under `Auto` payment. The load-bearing delta:
    /// the controller's mana pool drains by exactly the suspend cost, not the
    /// printed cost, and the spell lands on the stack. This is the first
    /// during-resolution cast charging a non-zero, colored alternative cost.
    #[test]
    fn face_of_boe_picks_suspend_card_and_pays_suspend_cost() {
        use crate::types::keywords::Keyword;
        use crate::types::mana::{ManaCost as MC, ManaCostShard, ManaType, ManaUnit};

        let mut state = make_test_state();

        // A suspended sorcery in hand: printed {5}, Suspend 4—{1}{U}.
        let suspended = create_object(
            &mut state,
            CardId(7100),
            PlayerId(0),
            "Suspended Sorcery".to_string(),
            Zone::Hand,
        );
        let suspend_cost = MC::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        };
        {
            let obj = state.objects.get_mut(&suspended).unwrap();
            obj.card_types.core_types.push(CoreType::Sorcery);
            obj.base_card_types = obj.card_types.clone();
            obj.mana_cost = MC::generic(5);
            obj.keywords.push(Keyword::Suspend {
                count: crate::types::keywords::SuspendCount::Fixed(4),
                cost: suspend_cost.clone(),
            });
            obj.base_keywords = obj.keywords.clone();
        }

        // Fund the pool with {U}{U} — one blue pays the {U} pip, the other the
        // {1} generic. (If the override leaked the printed {5}, this could not pay
        // and the spell would not reach the stack.)
        for _ in 0..2 {
            let _ = state.add_mana_to_pool(
                PlayerId(0),
                ManaUnit::new(ManaType::Blue, suspended, false, Vec::new()),
            );
        }
        assert_eq!(state.players[0].mana_pool.total(), 2);

        // The Face of Boe's cast clause: hand-origin suspend filter, alt suspend
        // cost, during-resolution driver.
        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Typed(
                    TypedFilter::default()
                        .with_type(TypeFilter::Card)
                        .controller(ControllerRef::You)
                        .properties(vec![
                            FilterProp::WithKeyword {
                                value: Keyword::Suspend {
                                    count: crate::types::keywords::SuspendCount::Fixed(0),
                                    cost: MC::zero(),
                                },
                            },
                            FilterProp::InZone { zone: Zone::Hand },
                        ]),
                ),
                without_paying_mana_cost: false,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: Some(
                    crate::types::ability::AbilityCost::KeywordCostOfCastSpell {
                        keyword: crate::types::keywords::KeywordKind::Suspend,
                    },
                ),
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();
        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![suspended],
            },
        )
        .unwrap();

        // The spell is on the stack...
        assert_eq!(
            state.objects[&suspended].zone,
            Zone::Stack,
            "the picked suspend card must be cast onto the stack"
        );
        // ...and the pool drained by exactly the {1}{U} suspend cost, NOT {5}.
        assert_eq!(
            state.players[0].mana_pool.total(),
            0,
            "the suspend cost {{1}}{{U}} (2 mana) must have been auto-paid from the pool; \
             a leaked printed {{5}} would leave mana unspent or fail the cast"
        );
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Blue),
            0,
            "both blue pips were spent on the {{U}} pip and the {{1}} generic"
        );
    }

    #[test]
    fn hand_pick_aborts_when_borrowed_keyword_cost_is_unreadable() {
        use crate::types::keywords::KeywordKind;
        use crate::types::mana::ManaCost as MC;

        let mut state = make_test_state();

        // A card picked from hand that does NOT expose the borrowed keyword
        // (no Suspend present). This stands in for the defensive case where
        // `effective_keyword_mana_cost` returns `None` — e.g. a misparse that
        // bound a `KeywordCostOfCastSpell` to a card lacking that keyword. CR
        // 118.9 requires this surface a refusal, never a silent free cast.
        let picked = create_object(
            &mut state,
            CardId(7200),
            PlayerId(0),
            "Costless Pick".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&picked).unwrap();
            obj.card_types.core_types.push(CoreType::Sorcery);
            obj.base_card_types = obj.card_types.clone();
            obj.mana_cost = MC::generic(5);
        }

        // During-resolution cast that borrows a Suspend cost the picked card
        // cannot supply.
        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Typed(
                    TypedFilter::default()
                        .with_type(TypeFilter::Card)
                        .controller(ControllerRef::You)
                        .properties(vec![FilterProp::InZone { zone: Zone::Hand }]),
                ),
                without_paying_mana_cost: false,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: Some(
                    crate::types::ability::AbilityCost::KeywordCostOfCastSpell {
                        keyword: KeywordKind::Suspend,
                    },
                ),
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        let used_during_resolution =
            complete_hand_pick_cast_from_zone(&mut state, &ability, picked, &mut events).unwrap();

        // The cast aborts rather than free-casting at {0}.
        assert!(
            !used_during_resolution,
            "an unreadable borrowed keyword cost must abort, not initiate a during-resolution cast"
        );
        assert_eq!(
            state.objects[&picked].zone,
            Zone::Hand,
            "the picked card must stay in hand — no cast, no free-cast leak"
        );
        assert!(
            state.objects[&picked].casting_permissions.is_empty(),
            "no lingering free-cast permission may be granted on the abort path; got {:?}",
            state.objects[&picked].casting_permissions
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::CastFromZone,
                    ..
                }
            )),
            "the granting effect must still resolve (as a no-op)"
        );
    }

    #[test]
    fn hand_in_place_grant_defaults_to_until_end_of_turn() {
        let mut state = make_test_state();
        let cheap = add_card_to_hand(&mut state, PlayerId(0), CardId(515));
        let ability = electrodominance_hand_ability(3);

        let mut events = vec![];
        grant_lingering_permissions(&mut state, &ability, &[cheap], &mut events).unwrap();

        assert_eq!(state.objects[&cheap].zone, Zone::Hand);
        assert!(
            state.objects[&cheap]
                .casting_permissions
                .iter()
                .any(|p| matches!(
                    p,
                    CastingPermission::ExileWithAltCost {
                        duration: Some(Duration::UntilEndOfTurn),
                        granted_to: Some(PlayerId(0)),
                        ..
                    }
                )),
            "hand-origin in-place grant must default to UntilEndOfTurn so a \
             declined offer expires at cleanup; got {:?}",
            state.objects[&cheap].casting_permissions
        );
    }

    /// CR 400.7: the in-place hand grant authorizes casting the card FROM THE
    /// HAND. A card that leaves the hand without being cast "becomes a new object
    /// with no memory of, or relation to, its previous existence", so the
    /// permission must not travel with it.
    ///
    /// MEASURED, not hypothetical. `zones::apply_zone_exit_cleanup` dropped these
    /// grants at the EXILE exit and at the STACK exit and nowhere else, so a
    /// hand-origin grant rode a discard into the graveyard — where
    /// `casting::has_graveyard_timed_alt_cost_permission` tests the CURRENT zone
    /// and never the origin, and re-offered the card as a free GRAVEYARD cast on
    /// every priority. That is the same re-offer the `from == Zone::Stack` block
    /// exists to prevent, reached through the other door.
    ///
    /// Driven through the resolved zone-command core and then replayed, because
    /// both live execution and journal replay must leave the same permission state.
    ///
    /// DISCRIMINATING: with `Zone::Hand` dropped from the exit condition, the
    /// permission is still on the card in the graveyard.
    #[test]
    fn a_hand_grant_does_not_survive_the_card_leaving_the_hand() {
        let mut state = make_test_state();
        let card = add_card_to_hand(&mut state, PlayerId(0), CardId(517));
        let ability = electrodominance_hand_ability(3);

        let mut events = vec![];
        grant_lingering_permissions(&mut state, &ability, &[card], &mut events).unwrap();
        assert!(
            !state.objects[&card].casting_permissions.is_empty(),
            "reach guard: the in-place hand grant must have been recorded"
        );

        let mut replayed = state.clone();
        let command = crate::game::zones::resolve_and_apply_zone_change(
            &mut state,
            card,
            Zone::Hand,
            Zone::Graveyard,
            PlayerId(0),
            None,
            crate::types::game_state::ZoneChangeRecord::test_minimal(
                card,
                Some(Zone::Hand),
                Zone::Graveyard,
            ),
        )
        .expect("live hand exit must resolve");

        assert_eq!(
            state.objects[&card].zone,
            Zone::Graveyard,
            "reach guard: the card must actually have left the hand"
        );
        assert!(
            state.objects[&card].casting_permissions.is_empty(),
            "CR 400.7: the hand grant must not ride the discard into the graveyard, \
             where the graveyard cast path would re-offer it; got {:?}",
            state.objects[&card].casting_permissions
        );
        crate::game::zones::apply_resolved_zone_change(&mut replayed, &command)
            .expect("hand exit command must replay");
        assert!(
            replayed.objects[&card].casting_permissions.is_empty(),
            "CR 400.7: replay must not retain a hand-origin cast permission"
        );
    }

    /// CR 400.7: the GRAVEYARD half of the same rule.
    ///
    /// `grant_lingering_permissions` treats `Zone::Exile | Zone::Graveyard |
    /// Zone::Hand` as "in place" and stamps the permission without moving the
    /// card. Exile has had its own exit clear for a long time; the hand and the
    /// graveyard had none, so a grant on a graveyard resident (Emry, Lurker of
    /// the Loch's "you may cast that card this turn" is the named specimen)
    /// travelled with the card when the graveyard was exiled — and
    /// `casting::has_exile_cast_permission` reads the CURRENT zone, never the
    /// origin, so it offered the cast again from exile. (Emry's own grant is not
    /// free — "You may cast that card this turn. (You still pay its costs.
    /// Timing rules still apply.)" —
    /// which is why the clear matches on the permission variant and not on its
    /// cost payload.)
    ///
    /// DISCRIMINATING: with `Zone::Graveyard` dropped from the condition, the
    /// permission is still on the card in exile.
    #[test]
    fn a_graveyard_grant_does_not_survive_the_card_leaving_the_graveyard() {
        let mut state = make_test_state();
        let card = add_card_to_graveyard(&mut state, PlayerId(0), CardId(518));
        let ability = electrodominance_hand_ability(3);

        let mut events = vec![];
        grant_lingering_permissions(&mut state, &ability, &[card], &mut events).unwrap();
        assert!(
            !state.objects[&card].casting_permissions.is_empty(),
            "reach guard: the in-place graveyard grant must have been recorded"
        );

        let mut replayed = state.clone();
        let command = crate::game::zones::resolve_and_apply_zone_change(
            &mut state,
            card,
            Zone::Graveyard,
            Zone::Exile,
            PlayerId(0),
            None,
            crate::types::game_state::ZoneChangeRecord::test_minimal(
                card,
                Some(Zone::Graveyard),
                Zone::Exile,
            ),
        )
        .expect("live graveyard exit must resolve");

        assert_eq!(
            state.objects[&card].zone,
            Zone::Exile,
            "reach guard: the card must actually have left the graveyard"
        );
        assert!(
            state.objects[&card].casting_permissions.is_empty(),
            "CR 400.7: the graveyard grant must not travel with the card into exile, \
             where the exile cast path would re-offer it; got {:?}",
            state.objects[&card].casting_permissions
        );
        crate::game::zones::apply_resolved_zone_change(&mut replayed, &command)
            .expect("graveyard exit command must replay");
        assert!(
            replayed.objects[&card].casting_permissions.is_empty(),
            "CR 400.7: replay must not retain a graveyard-origin cast permission"
        );
    }

    /// CR 611.2a + CR 305.1: both halves of one in-place grant consume the same
    /// enforceable-duration decision — the cast permission and the land-play
    /// companion.
    ///
    /// The companion is the half that computed the decision a second time, and
    /// the two answers differ on exactly one input: a stated duration that no
    /// pass can end for THIS grant. `ForAsLongAs` off an exile resident is that
    /// input — `zones::apply_zone_exit_cleanup` is its only authority and never
    /// fires for a card that stays in the graveyard, which is why
    /// `casting_permission_duration_is_enforceable` refuses it here. The cast
    /// half falls back to the cleanup-step default; the companion used to keep
    /// the raw `ForAsLongAs` and never expire.
    ///
    /// Resourceful Collector prints this shape ("for as long as it's in your
    /// graveyard"). Whether its grant runs is not established — the node sits
    /// under an `Effect::Unimplemented` head — so the regression drives the
    /// production entry point (`grant_lingering_permissions`) with the shape the
    /// parser produces rather than through that card.
    #[test]
    fn the_land_companion_takes_the_same_enforceable_duration_as_the_cast_half() {
        let mut state = make_test_state();
        let card = add_card_to_graveyard(&mut state, PlayerId(0), CardId(515));
        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Any,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Play,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: Some(Duration::ForAsLongAs {
                    condition: crate::types::ability::StaticCondition::RecipientMatchesFilter {
                        filter: TargetFilter::Any,
                    },
                }),
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        grant_lingering_permissions(&mut state, &ability, &[card], &mut events).unwrap();

        let permissions = state.objects[&card].casting_permissions.clone();
        // Reach guard: the CR 305.1 companion branch really ran, so the
        // assertion below is about its value and not about its absence.
        assert!(
            permissions.iter().any(|p| matches!(
                p,
                CastingPermission::PlayFromExile {
                    provenance: crate::types::ability::PlayFromExileProvenance::LandLookCompanion,
                    ..
                }
            )),
            "a mode: Play grant must build the land companion; got {permissions:?}"
        );
        assert!(
            permissions.iter().any(|p| matches!(
                p,
                CastingPermission::PlayFromExile {
                    provenance: crate::types::ability::PlayFromExileProvenance::LandLookCompanion,
                    duration: Duration::UntilEndOfTurn,
                    ..
                }
            )),
            "the land companion must take the enforceable fallback, not the raw \
             ForAsLongAs nothing can end; got {permissions:?}"
        );
        assert!(
            permissions.iter().any(|p| matches!(
                p,
                CastingPermission::ExileWithAltCost {
                    duration: Some(Duration::UntilEndOfTurn),
                    ..
                }
            )),
            "the cast half must carry the same value as the companion; got {permissions:?}"
        );
    }

    #[test]
    fn no_targets_emits_resolved_event() {
        let mut state = make_test_state();

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Any,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        // Should emit EffectResolved with no errors.
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::CastFromZone,
                ..
            }
        )));
    }

    #[test]
    fn graveyard_cast_exile_rider_stamps_permission_flag() {
        let mut state = make_test_state();
        let instant = {
            let obj_id = add_card_to_graveyard(&mut state, PlayerId(0), CardId(2937));
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
            obj_id
        };

        let mut ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(instant)],
            ObjectId(999),
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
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
            vec![],
            ObjectId(999),
            PlayerId(0),
        )));

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&instant].zone, Zone::Stack);
        assert!(
            state.objects[&instant].casting_permissions.iter().any(|p| {
                matches!(
                    p,
                    CastingPermission::ExileWithAltCost {
                        graveyard_replacement: Some(SpellStackToGraveyardReplacement::Exile),
                        ..
                    }
                )
            }) || !state.objects[&instant].replacement_definitions.is_empty(),
            "exile rider must stamp either the permission or a graveyard redirect"
        );
    }

    fn parent_target_move(destination: Zone) -> Effect {
        Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: None,
            destination,
            target: TargetFilter::ParentTarget,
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
        }
    }

    fn optional_effect_performed() -> AbilityCondition {
        AbilityCondition::EffectOutcome {
            signal: EffectOutcomeSignal::OptionalEffectPerformed,
        }
    }

    fn optional_effect_declined() -> AbilityCondition {
        AbilityCondition::Not {
            condition: Box::new(optional_effect_performed()),
        }
    }

    /// CR 608.2c + CR 614.1a: the rider classifier reads the link. Each of the
    /// three rider shapes is a rider with no condition, and none is a rider
    /// when its gate reads the preceding instruction's outcome — the "If you
    /// don't" decline branch, its composite form, and the "if you do" form.
    #[test]
    fn graveyard_destination_rider_refuses_an_outcome_gated_link() {
        let shapes = [
            (
                parent_target_move(Zone::Exile),
                SpellStackToGraveyardReplacement::Exile,
            ),
            (
                parent_target_move(Zone::Hand),
                SpellStackToGraveyardReplacement::Hand,
            ),
            (
                Effect::PutAtLibraryPosition {
                    target: TargetFilter::ParentTarget,
                    count: QuantityExpr::Fixed { value: 1 },
                    position: LibraryPosition::Bottom,
                    arranger: None,
                },
                SpellStackToGraveyardReplacement::Library {
                    position: LibraryPosition::Bottom,
                },
            ),
        ];
        let outcome_gates = [
            optional_effect_declined(),
            AbilityCondition::And {
                conditions: vec![
                    optional_effect_declined(),
                    AbilityCondition::QuantityCheck {
                        lhs: QuantityExpr::Fixed { value: 1 },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 0 },
                    },
                ],
            },
            optional_effect_performed(),
        ];
        for (effect, destination) in &shapes {
            let is_exile = *destination == SpellStackToGraveyardReplacement::Exile;
            assert_eq!(
                graveyard_destination_rider(effect, None),
                Some(destination.clone()),
                "reach: an unconditioned link is the rider"
            );
            assert_eq!(is_graveyard_exile_rider_subability(effect, None), is_exile);
            for gate in &outcome_gates {
                assert_eq!(
                    graveyard_destination_rider(effect, Some(gate)),
                    None,
                    "an outcome-gated link is an instruction, not a rider: {gate:?}"
                );
                assert!(!is_graveyard_exile_rider_subability(effect, Some(gate)));
            }
        }

        // The counter rider's "If that spell is countered this way" gate is not
        // an outcome gate: the rider stays a rider.
        let countered_this_way = AbilityCondition::ZoneChangedThisWay {
            filter: TargetFilter::Typed(TypedFilter::card()),
            destination: None,
            arrival_controller: None,
        };
        let exile = parent_target_move(Zone::Exile);
        assert_eq!(
            graveyard_destination_rider(&exile, Some(&countered_this_way)),
            Some(SpellStackToGraveyardReplacement::Exile)
        );
        assert!(is_graveyard_exile_rider_subability(
            &exile,
            Some(&countered_this_way)
        ));
    }

    /// CR 608.2c: a "you may cast it … If you don't, exile it" decline link
    /// stamps no graveyard redirect, neither on the permission it grants nor
    /// on the spell it casts (the two places
    /// `graveyard_cast_exile_rider_stamps_permission_flag` accepts a rider).
    #[test]
    fn graveyard_cast_decline_link_stamps_no_graveyard_redirect() {
        let mut state = make_test_state();
        let instant = {
            let obj_id = add_card_to_graveyard(&mut state, PlayerId(0), CardId(2937));
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
            obj_id
        };

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(instant)],
            ObjectId(999),
            PlayerId(0),
        )
        .sub_ability(
            ResolvedAbility::new(
                parent_target_move(Zone::Exile),
                vec![],
                ObjectId(999),
                PlayerId(0),
            )
            .condition(optional_effect_declined()),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&instant].zone,
            Zone::Stack,
            "reach: the instant was cast"
        );
        assert!(
            state.objects[&instant].replacement_definitions.is_empty(),
            "a decline link installs no graveyard redirect on the cast spell; replacements={:?}",
            state.objects[&instant].replacement_definitions
        );
        let permissions = &state.objects[&instant].casting_permissions;
        assert!(
            permissions
                .iter()
                .any(|p| matches!(p, CastingPermission::ExileWithAltCost { .. })),
            "reach: the cast permission was granted; permissions={permissions:?}"
        );
        assert!(
            permissions.iter().all(|p| matches!(
                p,
                CastingPermission::ExileWithAltCost {
                    graveyard_replacement: None,
                    ..
                }
            )),
            "a decline link is not a graveyard redirect; permissions={permissions:?}"
        );
    }

    #[test]
    fn grants_mana_value_constraint_on_permission() {
        let mut state = make_test_state();
        let obj_id = add_card_to_exile(&mut state, PlayerId(0), CardId(400));
        let constraint = CastPermissionConstraint::ManaValue {
            comparator: Comparator::LE,
            value: QuantityExpr::Fixed { value: 4 },
        };

        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Any,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: Some(constraint.clone()),
                duration: None,
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(999),
            PlayerId(0),
        );

        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = state.objects.get(&obj_id).unwrap();
        assert!(obj.casting_permissions.iter().any(|p| matches!(
            p,
            CastingPermission::ExileWithAltCost {
                constraint: Some(found),
                ..
            } if *found == constraint
        )));
    }

    fn looked_at_window(format: crate::types::format::FormatConfig) -> Vec<ObjectId> {
        let mut state = GameState::new(format, 2, 42);
        let mine = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mine".to_string(),
            Zone::Library,
        );
        let theirs = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Theirs".to_string(),
            Zone::Library,
        );
        state.last_revealed_ids = vec![mine, theirs];
        let looked = looked_at_controller_library_cards(&state, PlayerId(0));
        assert!(
            looked.contains(&mine),
            "reach: the controller's own card is looked at"
        );
        looked.into_iter().filter(|id| *id == theirs).collect()
    }

    #[test]
    fn looked_at_cards_follow_the_library_the_controller_reads() {
        use crate::types::format::FormatConfig;
        assert!(
            looked_at_window(FormatConfig::standard()).is_empty(),
            "another player's library is not the controller's"
        );
        assert_eq!(
            looked_at_window(FormatConfig::dandan()).len(),
            1,
            "the shared pile is the controller's library whoever owns a card"
        );
    }

    /// The gains-modifications rider sub-ability the parser attaches to a
    /// `CastFromZone` ("If you cast a [quality] spell this way, it gains …",
    /// Strago and Relm).
    fn gains_rider_sub_ability(source: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::AddPendingEntersModifications {
                rider: crate::types::ability::PendingEntersModifications {
                    modifications: vec![
                        crate::types::ability::ContinuousModification::AddKeyword {
                            keyword: crate::types::keywords::Keyword::Haste,
                        },
                    ],
                    cast_filter: None,
                    duration: None,
                },
            },
            vec![],
            source,
            PlayerId(0),
        )
    }

    /// A paid during-resolution `CastFromZone` grant for `target`.
    fn paid_during_resolution_grant(source: ObjectId, target: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Any,
                without_paying_mana_cost: false,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        )
    }

    /// Printed instant/sorcery face built from its verbatim Oracle text (runs
    /// the real parser, not a hand-written stub ability).
    fn printed_spell_face(
        name: &str,
        instant: bool,
        mana_cost: ManaCost,
        oracle_text: &str,
    ) -> CardFace {
        let parsed = crate::parser::oracle::parse_oracle_text(
            oracle_text,
            name,
            &[],
            &[if instant { "Instant" } else { "Sorcery" }.to_string()],
            &[],
        );
        CardFace {
            name: name.to_string(),
            mana_cost,
            card_type: CardType {
                core_types: vec![if instant {
                    CoreType::Instant
                } else {
                    CoreType::Sorcery
                }],
                ..Default::default()
            },
            oracle_text: Some(oracle_text.to_string()),
            keywords: parsed.extracted_keywords,
            abilities: parsed.abilities,
            triggers: parsed.triggers,
            static_abilities: parsed.statics,
            replacements: parsed.replacements,
            additional_cost: parsed.additional_cost,
            ..Default::default()
        }
    }

    /// Printed basic land Island face with its verbatim Oracle text.
    fn printed_island_face() -> CardFace {
        let oracle_text = "({T}: Add {U}.)";
        let parsed = crate::parser::oracle::parse_oracle_text(
            oracle_text,
            "Island",
            &[],
            &["Land".to_string()],
            &["Island".to_string()],
        );
        CardFace {
            name: "Island".to_string(),
            mana_cost: ManaCost::NoCost,
            card_type: CardType {
                supertypes: vec![Supertype::Basic],
                core_types: vec![CoreType::Land],
                subtypes: vec!["Island".to_string()],
            },
            oracle_text: Some(oracle_text.to_string()),
            abilities: parsed.abilities,
            triggers: parsed.triggers,
            static_abilities: parsed.statics,
            replacements: parsed.replacements,
            ..Default::default()
        }
    }

    /// Printed Grizzly Bears: a 2/2 vanilla creature.
    fn printed_grizzly_bears_face() -> CardFace {
        CardFace {
            name: "Grizzly Bears".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            },
            card_type: CardType {
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Bear".to_string()],
                ..Default::default()
            },
            power: Some(PtValue::Fixed(2)),
            toughness: Some(PtValue::Fixed(2)),
            ..Default::default()
        }
    }

    fn add_printed_face_in_zone(
        state: &mut GameState,
        owner: PlayerId,
        card_id: CardId,
        face: &CardFace,
        zone: Zone,
    ) -> ObjectId {
        let id = create_object(state, card_id, owner, face.name.clone(), zone);
        crate::game::printed_cards::apply_card_face_to_object(
            state.objects.get_mut(&id).expect("just created"),
            face,
        );
        id
    }

    /// CR 608.2d + CR 305.1: the paid during-resolution offer never opens for a
    /// printed land — Island is never cast as a spell — while the same shape
    /// opens for printed Shock, which has a legal target (player P1). Reverting
    /// the feasibility probe makes the Island case open `CastOffer`.
    #[test]
    fn paid_during_resolution_offer_is_not_opened_for_land() {
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(9_100),
            PlayerId(0),
            "Paid Offer Source".to_string(),
            Zone::Battlefield,
        );
        let island_face = printed_island_face();
        let island = add_printed_face_in_zone(
            &mut state,
            PlayerId(0),
            CardId(9_101),
            &island_face,
            Zone::Graveyard,
        );
        let grant = paid_during_resolution_grant(source, island);
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::CastOffer { .. }),
            "CR 305.1: a land card must never open a paid resolution cast offer, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            state.objects[&island].zone,
            Zone::Graveyard,
            "the uncastable land stays in the graveyard"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::CastFromZone,
                    source_id,
                    ..
                } if *source_id == source
            )),
            "reach guard: the resolver entered the paid branch and emitted EffectResolved"
        );

        // Paired positive: printed Shock (instant, {R}) has a legal target, so
        // the identical paid during-resolution shape opens the offer.
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(9_102),
            PlayerId(0),
            "Paid Offer Source".to_string(),
            Zone::Battlefield,
        );
        let shock_face = printed_spell_face(
            "Shock",
            true,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            },
            "Shock deals 2 damage to any target.",
        );
        let shock = add_printed_face_in_zone(
            &mut state,
            PlayerId(0),
            CardId(9_103),
            &shock_face,
            Zone::Graveyard,
        );
        let grant = paid_during_resolution_grant(source, shock);
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();
        assert!(
            matches!(
                &state.waiting_for,
                WaitingFor::CastOffer {
                    player,
                    kind: crate::types::game_state::CastOfferKind::GraveyardPaidCast { hit_card, .. },
                } if *player == PlayerId(0) && *hit_card == shock
            ),
            "reach guard: a legal printed spell must open the paid offer, got {:?}",
            state.waiting_for
        );
    }

    /// CR 608.2d: a targeted spell with no legal target is not offered; adding
    /// the printed Grizzly Bears gives printed Murder a legal target, so the
    /// same shape opens the offer. Reverting the feasibility probe makes the
    /// empty-board case open `CastOffer`.
    #[test]
    fn paid_during_resolution_offer_is_not_opened_for_spell_without_legal_targets() {
        let murder_face = printed_spell_face(
            "Murder",
            true,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                generic: 1,
            },
            "Destroy target creature.",
        );

        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(9_110),
            PlayerId(0),
            "Paid Offer Source".to_string(),
            Zone::Battlefield,
        );
        let murder = add_printed_face_in_zone(
            &mut state,
            PlayerId(0),
            CardId(9_111),
            &murder_face,
            Zone::Graveyard,
        );
        let grant = paid_during_resolution_grant(source, murder);
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::CastOffer { .. }),
            "CR 608.2d: a spell with no legal target must not open the offer, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            state.objects[&murder].zone,
            Zone::Graveyard,
            "the unoffered Murder stays in the graveyard"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::CastFromZone,
                    source_id,
                    ..
                } if *source_id == source
            )),
            "reach guard: the resolver entered the paid branch and emitted EffectResolved"
        );

        // Paired positive: the only change is printed Grizzly Bears on the
        // battlefield, which gives Murder a legal creature target.
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(9_112),
            PlayerId(0),
            "Paid Offer Source".to_string(),
            Zone::Battlefield,
        );
        let murder = add_printed_face_in_zone(
            &mut state,
            PlayerId(0),
            CardId(9_113),
            &murder_face,
            Zone::Graveyard,
        );
        let bears_face = printed_grizzly_bears_face();
        let _bears = add_printed_face_in_zone(
            &mut state,
            PlayerId(1),
            CardId(9_114),
            &bears_face,
            Zone::Battlefield,
        );
        let grant = paid_during_resolution_grant(source, murder);
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();
        assert!(
            matches!(
                &state.waiting_for,
                WaitingFor::CastOffer {
                    player,
                    kind: crate::types::game_state::CastOfferKind::GraveyardPaidCast { hit_card, .. },
                } if *player == PlayerId(0) && *hit_card == murder
            ),
            "reach guard: with a legal creature target Murder opens the paid offer, got {:?}",
            state.waiting_for
        );
    }

    /// CR 608.2d + CR 601.2b + CR 601.2h: a required additional cost with no
    /// payable non-mana part is impossible to pay, so printed Village Rites
    /// (sacrifice a creature) is not offered with no creature to sacrifice;
    /// adding a P0-owned printed Grizzly Bears opens the paid offer.
    /// Reverting the required-cost screen makes the empty-board case open
    /// `CastOffer`.
    #[test]
    fn paid_during_resolution_offer_is_not_opened_for_unpayable_required_additional_cost() {
        let village_rites_face = printed_spell_face(
            "Village Rites",
            true,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 0,
            },
            "As an additional cost to cast this spell, sacrifice a creature.\nDraw two cards.",
        );

        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(9_120),
            PlayerId(0),
            "Paid Offer Source".to_string(),
            Zone::Battlefield,
        );
        let rites = add_printed_face_in_zone(
            &mut state,
            PlayerId(0),
            CardId(9_121),
            &village_rites_face,
            Zone::Graveyard,
        );
        let grant = paid_during_resolution_grant(source, rites);
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::CastOffer { .. }),
            "CR 601.2h + CR 608.2d: a spell whose required sacrifice has no legal creature must not open the offer, got {:?}",
            state.waiting_for
        );
        assert_eq!(
            state.objects[&rites].zone,
            Zone::Graveyard,
            "the unoffered Village Rites stays in the graveyard"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::CastFromZone,
                    source_id,
                    ..
                } if *source_id == source
            )),
            "reach guard: the resolver entered the paid branch and emitted EffectResolved"
        );

        // Paired positive: the only change is a P0-owned printed Grizzly Bears
        // on the battlefield, which the caster can sacrifice.
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(9_122),
            PlayerId(0),
            "Paid Offer Source".to_string(),
            Zone::Battlefield,
        );
        let rites = add_printed_face_in_zone(
            &mut state,
            PlayerId(0),
            CardId(9_123),
            &village_rites_face,
            Zone::Graveyard,
        );
        let bears_face = printed_grizzly_bears_face();
        let _bears = add_printed_face_in_zone(
            &mut state,
            PlayerId(0),
            CardId(9_124),
            &bears_face,
            Zone::Battlefield,
        );
        let grant = paid_during_resolution_grant(source, rites);
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();
        assert!(
            matches!(
                &state.waiting_for,
                WaitingFor::CastOffer {
                    player,
                    kind: crate::types::game_state::CastOfferKind::GraveyardPaidCast { hit_card, .. },
                } if *player == PlayerId(0) && *hit_card == rites
            ),
            "reach guard: with a creature to sacrifice Village Rites opens the paid offer, got {:?}",
            state.waiting_for
        );
    }

    /// CR 608.2c + CR 611.2a (row 6.1): the paid during-resolution mint
    /// snapshots the ability's gains-modifications rider beside the destination
    /// rider, so the accept can thread it into the elected permission.
    /// Reverting the mint leaves the offer's rider empty.
    #[test]
    fn paid_offer_snapshots_the_gains_rider() {
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(900),
            PlayerId(0),
            "Rider Source".to_string(),
            Zone::Battlefield,
        );
        let target = add_card_to_graveyard(&mut state, PlayerId(0), CardId(901));

        // Positive — rider at depth 1 under the destination rider (the Tomb
        // nesting shape) so BOTH snapshots are exercised on one offer.
        let mut grant = paid_during_resolution_grant(source, target);
        let mut destination_rider = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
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
            vec![],
            source,
            PlayerId(0),
        );
        destination_rider.sub_ability = Some(Box::new(gains_rider_sub_ability(source)));
        grant.sub_ability = Some(Box::new(destination_rider));
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    crate::types::game_state::CastOfferKind::GraveyardPaidCast {
                        hit_card,
                        graveyard_replacement,
                        enters_with_modifications,
                        ..
                    },
                ..
            } => {
                assert_eq!(*hit_card, target, "reach guard: the paid offer was minted");
                assert_eq!(
                    graveyard_replacement.as_ref(),
                    Some(&SpellStackToGraveyardReplacement::Exile),
                    "the destination rider still snapshots"
                );
                assert_eq!(
                    enters_with_modifications.modifications,
                    vec![crate::types::ability::ContinuousModification::AddKeyword {
                        keyword: crate::types::keywords::Keyword::Haste,
                    }],
                    "the mint must snapshot the gains rider from the sub chain"
                );
            }
            other => panic!("expected GraveyardPaidCast, got {other:?}"),
        }
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::AddPendingEntersModifications,
                    ..
                }
            )),
            "the rider is metadata and must never resolve standalone at mint"
        );

        // Negative (paired) — a rider-less sibling mints an empty rider.
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(902),
            PlayerId(0),
            "Plain Source".to_string(),
            Zone::Battlefield,
        );
        let target = add_card_to_graveyard(&mut state, PlayerId(0), CardId(903));
        let grant = paid_during_resolution_grant(source, target);
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    crate::types::game_state::CastOfferKind::GraveyardPaidCast {
                        enters_with_modifications,
                        ..
                    },
                ..
            } => assert!(
                enters_with_modifications.is_empty(),
                "a rider-less grant must mint an empty rider"
            ),
            other => panic!("expected GraveyardPaidCast, got {other:?}"),
        }
    }

    /// CR 608.2c + CR 611.2a (structural review): the delivering read is bounded
    /// to the parent's METADATA chain — the sibling enters-with-counter rider
    /// and the graveyard-destination rider. A rider stored under any other
    /// sub-ability is not this cast's permission metadata and must not be read;
    /// the paired positive proves the metadata chain still reaches it.
    #[test]
    fn enters_with_modifications_reader_stops_at_unrelated_nodes() {
        let source = ObjectId(9210);

        // Negative — host → unrelated instruction → APEM: not delivered.
        let mut grant = paid_during_resolution_grant(source, ObjectId(9211));
        let mut unrelated = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        unrelated.sub_ability = Some(Box::new(gains_rider_sub_ability(source)));
        grant.sub_ability = Some(Box::new(unrelated));
        assert!(
            cast_from_zone_enters_with_modifications(&grant).is_empty(),
            "a rider under an unrelated node must not be read"
        );

        // Positive — host → graveyard-destination rider → APEM: delivered.
        let mut grant = paid_during_resolution_grant(source, ObjectId(9212));
        let mut destination_rider = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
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
            vec![],
            source,
            PlayerId(0),
        );
        destination_rider.sub_ability = Some(Box::new(gains_rider_sub_ability(source)));
        grant.sub_ability = Some(Box::new(destination_rider));
        assert_eq!(
            cast_from_zone_enters_with_modifications(&grant)
                .modifications
                .len(),
            1,
            "the metadata chain must still deliver the rider"
        );
    }

    /// CR 608.2c (structural review round 4): the during-resolution request
    /// snapshot may not borrow a rider from a LATER cast. In the synthetic
    /// admitted chain `Cast A → Draw → Cast B → rider B`, A's offer carries NO
    /// rider (the independent Draw instruction ends A's metadata run), while a
    /// chain that opens with its own rider carries exactly that rider — the two
    /// rows use distinguishable keywords so a borrowed rider cannot hide. The
    /// independent tail's own resolution is pinned by the integration control
    /// `rider_then_independent_draw_resolves_on_accept`.
    #[test]
    fn request_snapshot_does_not_borrow_a_later_casts_rider() {
        use crate::types::keywords::Keyword;

        // Row 1 — A's chain: Cast A → Draw → Cast B → rider B.
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(920),
            PlayerId(0),
            "Chain Source".to_string(),
            Zone::Battlefield,
        );
        let a_card = add_card_to_graveyard(&mut state, PlayerId(0), CardId(921));
        let b_card = add_card_to_graveyard(&mut state, PlayerId(0), CardId(922));
        let mut cast_b = paid_during_resolution_grant(source, b_card);
        cast_b.sub_ability = Some(Box::new(gains_rider_sub_ability(source)));
        let mut draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        draw.sub_ability = Some(Box::new(cast_b));
        let mut cast_a = paid_during_resolution_grant(source, a_card);
        cast_a.sub_ability = Some(Box::new(draw));

        let mut events = vec![];
        resolve(&mut state, &cast_a, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    crate::types::game_state::CastOfferKind::GraveyardPaidCast {
                        enters_with_modifications,
                        ..
                    },
                ..
            } => assert!(
                enters_with_modifications.is_empty(),
                "A's offer must not borrow the later cast's rider, got {enters_with_modifications:?}"
            ),
            other => panic!("expected GraveyardPaidCast, got {other:?}"),
        }

        // Row 2 — A's chain opens with its own flying rider before the Draw:
        // the offer carries the flying rider and never B's haste.
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(923),
            PlayerId(0),
            "Chain Source".to_string(),
            Zone::Battlefield,
        );
        let a_card = add_card_to_graveyard(&mut state, PlayerId(0), CardId(924));
        let b_card = add_card_to_graveyard(&mut state, PlayerId(0), CardId(925));
        let mut cast_b = paid_during_resolution_grant(source, b_card);
        cast_b.sub_ability = Some(Box::new(gains_rider_sub_ability(source)));
        let mut draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        draw.sub_ability = Some(Box::new(cast_b));
        let mut rider_a = ResolvedAbility::new(
            Effect::AddPendingEntersModifications {
                rider: crate::types::ability::PendingEntersModifications {
                    modifications: vec![
                        crate::types::ability::ContinuousModification::AddKeyword {
                            keyword: Keyword::Flying,
                        },
                    ],
                    cast_filter: None,
                    duration: None,
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        rider_a.sub_ability = Some(Box::new(draw));
        let mut cast_a = paid_during_resolution_grant(source, a_card);
        cast_a.sub_ability = Some(Box::new(rider_a));

        let mut events = vec![];
        resolve(&mut state, &cast_a, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    crate::types::game_state::CastOfferKind::GraveyardPaidCast {
                        enters_with_modifications,
                        ..
                    },
                ..
            } => assert_eq!(
                enters_with_modifications.modifications,
                vec![crate::types::ability::ContinuousModification::AddKeyword {
                    keyword: Keyword::Flying
                }],
                "A's offer must carry its own rider only — not the later cast's haste"
            ),
            other => panic!("expected GraveyardPaidCast, got {other:?}"),
        }
    }

    /// CR 608.2c + CR 611.2a (row 6.4): the per-opponent fanout conversion
    /// snapshots the ability's gains rider into the window request, so the
    /// opened window carries it to every cast. Reverting the conversion leaves
    /// it empty.
    #[test]
    fn per_opponent_fanout_window_carries_the_gains_rider() {
        use crate::types::ability::{MultiTargetSpec, PlayerFilter, QuantityRef};
        use crate::types::FormatConfig;

        fn fanout_grant(source: ObjectId, targets: Vec<ObjectId>) -> ResolvedAbility {
            let mut ability = ResolvedAbility::new(
                Effect::CastFromZone {
                    target: TargetFilter::Typed(
                        TypedFilter::new(TypeFilter::Instant)
                            .controller(ControllerRef::TargetPlayer),
                    ),
                    without_paying_mana_cost: true,
                    mode: CardPlayMode::Cast,
                    cast_transformed: false,
                    alt_ability_cost: None,
                    constraint: None,
                    duration: None,
                    driver: CastFromZoneDriver::DuringResolution,
                    mana_spend_permission: None,
                    additional_cost: None,
                    cast_cost_modifier: None,
                    caster: TargetFilter::Controller,
                },
                targets.into_iter().map(TargetRef::Object).collect(),
                source,
                PlayerId(0),
            );
            ability.multi_target = Some(MultiTargetSpec::up_to(QuantityExpr::Ref {
                qty: QuantityRef::PlayerCount {
                    filter: PlayerFilter::Opponent,
                },
            }));
            ability
        }

        let mut state = GameState::new(FormatConfig::standard(), 3, 1);
        let source = create_object(
            &mut state,
            CardId(910),
            PlayerId(0),
            "Fanout Source".to_string(),
            Zone::Battlefield,
        );
        let p1_card = add_card_to_graveyard(&mut state, PlayerId(1), CardId(911));
        let p2_card = add_card_to_graveyard(&mut state, PlayerId(2), CardId(912));
        for id in [p1_card, p2_card] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Instant);
        }

        // Positive — the opened window carries the rider.
        let mut grant = fanout_grant(source, vec![p1_card, p2_card]);
        grant.sub_ability = Some(Box::new(gains_rider_sub_ability(source)));
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    crate::types::game_state::CastOfferKind::FreeCastWindow {
                        candidates,
                        member_pool,
                        enters_with_modifications,
                        ..
                    },
                ..
            } => {
                assert_eq!(
                    member_pool,
                    &vec![p1_card, p2_card],
                    "reach guard: the fanout pool opened"
                );
                assert_eq!(
                    candidates,
                    &vec![p1_card, p2_card],
                    "reach guard: both fanout candidates are eligible"
                );
                assert_eq!(
                    enters_with_modifications.modifications,
                    vec![crate::types::ability::ContinuousModification::AddKeyword {
                        keyword: crate::types::keywords::Keyword::Haste,
                    }],
                    "the fanout conversion must snapshot the gains rider"
                );
            }
            other => panic!("expected FreeCastWindow, got {other:?}"),
        }
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::AddPendingEntersModifications,
                    ..
                }
            )),
            "the rider is metadata and must never resolve standalone"
        );

        // Negative (paired) — a rider-less sibling opens with an empty rider.
        let mut state = GameState::new(FormatConfig::standard(), 3, 1);
        let source = create_object(
            &mut state,
            CardId(913),
            PlayerId(0),
            "Plain Fanout Source".to_string(),
            Zone::Battlefield,
        );
        let p1_card = add_card_to_graveyard(&mut state, PlayerId(1), CardId(914));
        let p2_card = add_card_to_graveyard(&mut state, PlayerId(2), CardId(915));
        for id in [p1_card, p2_card] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Instant);
        }
        let grant = fanout_grant(source, vec![p1_card, p2_card]);
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    crate::types::game_state::CastOfferKind::FreeCastWindow {
                        enters_with_modifications,
                        ..
                    },
                ..
            } => assert!(
                enters_with_modifications.is_empty(),
                "a rider-less fanout must open an empty rider"
            ),
            other => panic!("expected FreeCastWindow, got {other:?}"),
        }
    }

    /// CR 608.2c + CR 611.2a (row 6.5): the batch (`ResolutionWindow`)
    /// conversion snapshots the ability's gains rider into the window request.
    /// Reverting the conversion leaves it empty. Mirrors
    /// `resolution_window_replaces_forwarded_targets_with_active_linked_batch`.
    #[test]
    fn resolution_window_carries_the_gains_rider() {
        fn batch_grant(source: ObjectId, targets: Vec<ObjectId>) -> ResolvedAbility {
            ResolvedAbility::new(
                Effect::CastFromZone {
                    target: TargetFilter::ExiledBySource,
                    without_paying_mana_cost: true,
                    mode: CardPlayMode::Cast,
                    cast_transformed: false,
                    alt_ability_cost: None,
                    constraint: None,
                    duration: None,
                    driver: CastFromZoneDriver::ResolutionWindow {
                        bounds: ResolutionCastWindow::default(),
                    },
                    mana_spend_permission: None,
                    additional_cost: None,
                    cast_cost_modifier: None,
                    caster: TargetFilter::Controller,
                },
                targets.into_iter().map(TargetRef::Object).collect(),
                source,
                PlayerId(0),
            )
        }

        fn state_with_batch() -> (GameState, ObjectId, ObjectId) {
            let mut state = make_test_state();
            let source = create_object(
                &mut state,
                CardId(920),
                PlayerId(0),
                "Batch Source".to_string(),
                Zone::Battlefield,
            );
            let stale = add_card_to_exile(&mut state, PlayerId(1), CardId(921));
            let current = add_card_to_exile(&mut state, PlayerId(1), CardId(922));
            for exiled_id in [stale, current] {
                state.exile_links.push(ExileLink {
                    exiled_id,
                    source_id: source,
                    kind: ExileLinkKind::TrackedBySource,
                    supplier: None,
                });
            }
            let active_set = TrackedSetId(1);
            state.tracked_object_sets.insert(active_set, vec![current]);
            state.chain_tracked_set_id = Some(active_set);
            (state, source, current)
        }

        // Positive — the opened window carries the rider.
        let (mut state, source, current) = state_with_batch();
        let mut grant = batch_grant(source, vec![ObjectId(0), current]);
        grant.sub_ability = Some(Box::new(gains_rider_sub_ability(source)));
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    crate::types::game_state::CastOfferKind::FreeCastWindow {
                        candidates,
                        member_pool,
                        enters_with_modifications,
                        ..
                    },
                ..
            } => {
                assert_eq!(
                    candidates,
                    &vec![current],
                    "reach guard: the batch window opened over the active set"
                );
                assert_eq!(member_pool, &vec![current]);
                assert_eq!(
                    enters_with_modifications.modifications,
                    vec![crate::types::ability::ContinuousModification::AddKeyword {
                        keyword: crate::types::keywords::Keyword::Haste,
                    }],
                    "the batch conversion must snapshot the gains rider"
                );
            }
            other => panic!("expected FreeCastWindow, got {other:?}"),
        }
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::AddPendingEntersModifications,
                    ..
                }
            )),
            "the rider is metadata and must never resolve standalone"
        );

        // Negative (paired) — a rider-less sibling opens with an empty rider.
        let (mut state, source, current) = state_with_batch();
        let grant = batch_grant(source, vec![ObjectId(0), current]);
        let mut events = vec![];
        resolve(&mut state, &grant, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    crate::types::game_state::CastOfferKind::FreeCastWindow {
                        enters_with_modifications,
                        ..
                    },
                ..
            } => assert!(
                enters_with_modifications.is_empty(),
                "a rider-less batch must open an empty rider"
            ),
            other => panic!("expected FreeCastWindow, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------------
    // CR 701.18b: a free no-duration Play instruction resolves now (B1–B6)
    // -----------------------------------------------------------------------

    fn play_now_ability(card: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Play,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(card)],
            ObjectId(999),
            PlayerId(0),
        )
    }

    fn play_now_state() -> GameState {
        let mut state = make_test_state();
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state
    }

    fn set_front_types(state: &mut GameState, id: ObjectId, core: CoreType) {
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types = vec![core];
        obj.base_card_types = obj.card_types.clone();
    }

    fn set_back_face(state: &mut GameState, id: ObjectId, core: CoreType, layout: LayoutKind) {
        let mut card_types = crate::types::card_type::CardType::default();
        card_types.core_types.push(core);
        state.objects.get_mut(&id).unwrap().back_face =
            Some(crate::game::game_object::BackFaceData {
                name: "Back Face".to_string(),
                card_types,
                layout_kind: Some(layout),
                ..Default::default()
            });
    }

    fn add_exiled_land(state: &mut GameState, card_id: CardId) -> ObjectId {
        let id = add_card_to_exile(state, PlayerId(0), card_id);
        set_front_types(state, id, CoreType::Land);
        state.objects.get_mut(&id).unwrap().mana_cost = ManaCost::NoCost;
        id
    }

    fn has_lingering_play_grant(state: &GameState, id: ObjectId) -> bool {
        let permissions = &state.objects[&id].casting_permissions;
        permissions.iter().any(|p| {
            matches!(
                p,
                CastingPermission::ExileWithAltCost { duration: None, .. }
            )
        }) && permissions
            .iter()
            .any(|p| matches!(p, CastingPermission::PlayFromExile { .. }))
    }

    /// B1 — CR 701.18b + CR 305.2a: the bound land is played as the ability
    /// resolves; no permission lingers.
    #[test]
    fn play_now_plays_an_exiled_land_during_resolution() {
        let mut state = play_now_state();
        let land = add_exiled_land(&mut state, CardId(9_101));
        let mut events = vec![];
        resolve(&mut state, &play_now_ability(land), &mut events).unwrap();
        assert_eq!(state.objects[&land].zone, Zone::Battlefield);
        assert_eq!(state.lands_played_this_turn, 1);
        assert!(state.objects[&land].casting_permissions.is_empty());
    }

    /// B2 — CR 305.2b: at the allowance the instruction is ignored; the ability
    /// still resolves and nothing lingers.
    #[test]
    fn play_now_ignores_a_land_at_the_allowance() {
        let mut state = play_now_state();
        state.lands_played_this_turn = 1;
        state.players[0].lands_played_this_turn = 1;
        let land = add_exiled_land(&mut state, CardId(9_102));
        let mut events = vec![];
        resolve(&mut state, &play_now_ability(land), &mut events).unwrap();
        assert_eq!(state.objects[&land].zone, Zone::Exile);
        assert!(state.objects[&land].casting_permissions.is_empty());
        assert_eq!(state.lands_played_this_turn, 1);
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::CastFromZone,
                ..
            }
        )));
    }

    /// B3 — CR 608.2g: a bound spell is cast during resolution.
    #[test]
    fn play_now_casts_an_exiled_instant_during_resolution() {
        let mut state = play_now_state();
        let instant = add_card_to_exile(&mut state, PlayerId(0), CardId(9_103));
        set_front_types(&mut state, instant, CoreType::Instant);
        let mut events = vec![];
        resolve(&mut state, &play_now_ability(instant), &mut events).unwrap();
        assert_eq!(state.objects[&instant].zone, Zone::Stack);
    }

    /// B3m — CR 712.8b + CR 305.2b + CR 608.2g: at the land allowance the land
    /// face of a spell//land MDFC is unavailable, so the election's single
    /// legal face — the spell face — is cast during resolution (through the
    /// `ElectFace` route); no lingering grant remains.
    #[test]
    fn play_now_casts_a_spell_land_modal_card_by_its_front_face() {
        let mut state = play_now_state();
        let card = add_card_to_exile(&mut state, PlayerId(0), CardId(9_104));
        set_front_types(&mut state, card, CoreType::Instant);
        set_back_face(&mut state, card, CoreType::Land, LayoutKind::Modal);
        state.lands_played_this_turn = 1;
        state.players[0].lands_played_this_turn = 1;
        let mut events = vec![];
        resolve(&mut state, &play_now_ability(card), &mut events).unwrap();
        assert_eq!(state.objects[&card].zone, Zone::Stack);
        assert!(
            !state.objects[&card]
                .casting_permissions
                .iter()
                .any(|p| matches!(
                    p,
                    CastingPermission::ExileWithAltCost { .. }
                        | CastingPermission::PlayFromExile { .. }
                )),
            "the front face was cast; no lingering grant remains"
        );
    }

    /// B3l — CR 712.9: a land//land modal card keeps the lingering grant (the
    /// land-face election fallback); it is not played during resolution.
    #[test]
    fn play_now_keeps_a_land_land_modal_card_on_the_lingering_grant() {
        let mut state = play_now_state();
        let card = add_exiled_land(&mut state, CardId(9_105));
        set_back_face(&mut state, card, CoreType::Land, LayoutKind::Modal);
        let mut events = vec![];
        resolve(&mut state, &play_now_ability(card), &mut events).unwrap();
        assert_eq!(state.objects[&card].zone, Zone::Exile);
        assert!(has_lingering_play_grant(&state, card));
        assert_eq!(state.lands_played_this_turn, 0);
    }

    /// B4 — CR 611.2a: a stated duration stays a lingering grant and both halves
    /// carry it.
    #[test]
    fn play_mode_with_stated_duration_stamps_until_end_of_turn_on_both_halves() {
        let mut state = make_test_state();
        let obj_id = add_card_to_exile(&mut state, PlayerId(1), CardId(9_106));
        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::Any,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Play,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: Some(Duration::UntilEndOfTurn),
                driver: crate::types::ability::CastFromZoneDriver::PER_OBJECT_LINGERING,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(999),
            PlayerId(0),
        );
        let mut events = vec![];
        resolve(&mut state, &ability, &mut events).unwrap();
        let permissions = &state.objects[&obj_id].casting_permissions;
        assert!(permissions.iter().any(|p| matches!(
            p,
            CastingPermission::ExileWithAltCost {
                duration: Some(Duration::UntilEndOfTurn),
                ..
            }
        )));
        assert!(permissions.iter().any(|p| matches!(
            p,
            CastingPermission::PlayFromExile {
                duration: Duration::UntilEndOfTurn,
                ..
            }
        )));
    }

    /// B5 — CR 406.6 + CR 607.2a + CR 701.20e: the unbound "the exiled card"
    /// binding reads the source's live exile link, else the looked-at library.
    #[test]
    fn exiled_by_source_fallback_binding_prefers_linked_exile_then_library_look() {
        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(9_107),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let land = add_exiled_land(&mut state, CardId(9_108));
        state.exile_links.push(ExileLink {
            exiled_id: land,
            source_id: source,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });
        let ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ExiledBySource,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Play,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        match exiled_by_source_fallback_binding(&state, &ability, &TargetFilter::ExiledBySource) {
            ExiledBySourceBinding::LinkedExile(ids) => assert_eq!(ids, vec![land]),
            ExiledBySourceBinding::LookedAtLibrary(_) => panic!("a live link binds the exile"),
        }

        state.exile_links.clear();
        let looked = create_object(
            &mut state,
            CardId(9_109),
            PlayerId(0),
            "Looked Card".to_string(),
            Zone::Library,
        );
        state.last_revealed_ids = vec![looked];
        assert!(matches!(
            exiled_by_source_fallback_binding(&state, &ability, &TargetFilter::ExiledBySource),
            ExiledBySourceBinding::LookedAtLibrary(_)
        ));
    }

    /// Issue #10325 — CR 406.6 + CR 607.2a + CR 400.7 + CR 608.2d: the
    /// empty-link predicate reads the same binding authority `resolve` uses, and
    /// answers only for the unbound resolve-now exile shape.
    #[test]
    fn exiled_card_link_is_empty_mirrors_the_fallback_binding() {
        fn instruction(
            source: ObjectId,
            target: TargetFilter,
            driver: CastFromZoneDriver,
            targets: Vec<TargetRef>,
        ) -> ResolvedAbility {
            ResolvedAbility::new(
                Effect::CastFromZone {
                    target,
                    without_paying_mana_cost: true,
                    mode: CardPlayMode::Play,
                    cast_transformed: false,
                    alt_ability_cost: None,
                    constraint: None,
                    duration: None,
                    driver,
                    mana_spend_permission: None,
                    additional_cost: None,
                    cast_cost_modifier: None,
                    caster: TargetFilter::Controller,
                },
                targets,
                source,
                PlayerId(0),
            )
        }

        let mut state = make_test_state();
        let source = create_object(
            &mut state,
            CardId(9_190),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let land = add_exiled_land(&mut state, CardId(9_191));
        let unbound = instruction(
            source,
            TargetFilter::ExiledBySource,
            CastFromZoneDriver::DuringResolution,
            vec![],
        );

        assert_eq!(
            exiled_card_link_is_empty(&state, &unbound),
            Some(true),
            "no link: the instruction names no card"
        );

        state.exile_links.push(ExileLink {
            exiled_id: land,
            source_id: source,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });
        assert_eq!(
            exiled_card_link_is_empty(&state, &unbound),
            Some(false),
            "reach-guard: a live link to a card in exile binds it"
        );

        // CR 400.7: the linked card left exile, so it is a new object the
        // instruction no longer refers to.
        state.objects.get_mut(&land).unwrap().zone = Zone::Graveyard;
        assert_eq!(
            exiled_card_link_is_empty(&state, &unbound),
            Some(true),
            "a linked card that left exile binds nothing"
        );

        // CR 701.20e: a looked-at library card is a real private selection.
        state.exile_links.clear();
        let looked = create_object(
            &mut state,
            CardId(9_192),
            PlayerId(0),
            "Looked Card".to_string(),
            Zone::Library,
        );
        state.last_revealed_ids = vec![looked];
        assert_eq!(
            exiled_card_link_is_empty(&state, &unbound),
            Some(false),
            "a looked-at library binding is never empty-linked"
        );
        state.last_revealed_ids.clear();

        for (shape, ability) in [
            (
                "a lingering grant",
                instruction(
                    source,
                    TargetFilter::ExiledBySource,
                    CastFromZoneDriver::PER_OBJECT_LINGERING,
                    vec![],
                ),
            ),
            (
                "a resolution window",
                instruction(
                    source,
                    TargetFilter::ExiledBySource,
                    CastFromZoneDriver::ResolutionWindow {
                        bounds: ResolutionCastWindow::default(),
                    },
                    vec![],
                ),
            ),
            (
                "a pre-bound object target",
                instruction(
                    source,
                    TargetFilter::ExiledBySource,
                    CastFromZoneDriver::DuringResolution,
                    vec![TargetRef::Object(land)],
                ),
            ),
            (
                "a parent-target hand-off",
                instruction(
                    source,
                    TargetFilter::ParentTarget,
                    CastFromZoneDriver::DuringResolution,
                    vec![],
                ),
            ),
        ] {
            assert_eq!(
                exiled_card_link_is_empty(&state, &ability),
                None,
                "{shape} is outside the predicate"
            );
        }
    }

    /// B6 — CR 701.18b + CR 712.6a + CR 712.9: the per-card Play route. Only a
    /// land//land MODAL card outside the graveyard keeps the lingering grant; a
    /// spell//land MODAL card elects its face in any zone.
    #[test]
    fn resolution_play_route_classifies_each_card_by_front_face_layout_and_zone() {
        let mut state = make_test_state();
        let route = |state: &GameState, id: ObjectId| resolution_play_route(&state.objects[&id]);

        let land = add_exiled_land(&mut state, CardId(9_110));
        assert_eq!(route(&state, land), ResolutionPlayRoute::PlayLand);

        let instant = add_card_to_exile(&mut state, PlayerId(0), CardId(9_111));
        set_front_types(&mut state, instant, CoreType::Instant);
        assert_eq!(route(&state, instant), ResolutionPlayRoute::CastSpell);

        let spell_land = add_card_to_exile(&mut state, PlayerId(0), CardId(9_112));
        set_front_types(&mut state, spell_land, CoreType::Instant);
        set_back_face(&mut state, spell_land, CoreType::Land, LayoutKind::Modal);
        assert_eq!(route(&state, spell_land), ResolutionPlayRoute::ElectFace);

        let graveyard_spell_land = add_card_to_graveyard(&mut state, PlayerId(0), CardId(9_117));
        set_front_types(&mut state, graveyard_spell_land, CoreType::Sorcery);
        set_back_face(
            &mut state,
            graveyard_spell_land,
            CoreType::Land,
            LayoutKind::Modal,
        );
        assert_eq!(
            route(&state, graveyard_spell_land),
            ResolutionPlayRoute::ElectFace
        );

        // A Transform nonland-front / land-back card is not modal (CR 712.6a):
        // it is cast by its front face.
        let transform_spell_land = add_card_to_exile(&mut state, PlayerId(0), CardId(9_118));
        set_front_types(&mut state, transform_spell_land, CoreType::Creature);
        set_back_face(
            &mut state,
            transform_spell_land,
            CoreType::Land,
            LayoutKind::Transform,
        );
        assert_eq!(
            route(&state, transform_spell_land),
            ResolutionPlayRoute::CastSpell
        );

        let land_land = add_exiled_land(&mut state, CardId(9_113));
        set_back_face(&mut state, land_land, CoreType::Land, LayoutKind::Modal);
        assert_eq!(
            route(&state, land_land),
            ResolutionPlayRoute::LingeringFaceElection
        );

        let library_land_land = create_object(
            &mut state,
            CardId(9_114),
            PlayerId(0),
            "Library Pathway".to_string(),
            Zone::Library,
        );
        set_front_types(&mut state, library_land_land, CoreType::Land);
        set_back_face(
            &mut state,
            library_land_land,
            CoreType::Land,
            LayoutKind::Modal,
        );
        assert_eq!(
            route(&state, library_land_land),
            ResolutionPlayRoute::LingeringFaceElection
        );

        let graveyard_land_land = add_card_to_graveyard(&mut state, PlayerId(0), CardId(9_115));
        set_front_types(&mut state, graveyard_land_land, CoreType::Land);
        set_back_face(
            &mut state,
            graveyard_land_land,
            CoreType::Land,
            LayoutKind::Modal,
        );
        assert_eq!(
            route(&state, graveyard_land_land),
            ResolutionPlayRoute::PlayLand
        );

        // A Transform land-front / land-back card is not modal (CR 712.6a): it is
        // played by its front face as a land.
        let transform_land = add_exiled_land(&mut state, CardId(9_116));
        set_back_face(
            &mut state,
            transform_land,
            CoreType::Land,
            LayoutKind::Transform,
        );
        assert_eq!(route(&state, transform_land), ResolutionPlayRoute::PlayLand);
    }

    fn graveyard_cast_target_filter() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::card().properties(vec![
            FilterProp::InZone {
                zone: Zone::Graveyard,
            },
            FilterProp::Owned {
                controller: ControllerRef::ScopedPlayer,
            },
        ]))
    }

    fn add_graveyard_instant(state: &mut GameState, owner: PlayerId, card_id: CardId) -> ObjectId {
        let id = add_card_to_graveyard(state, owner, card_id);
        state
            .objects
            .get_mut(&id)
            .expect("graveyard card exists")
            .card_types
            .core_types
            .push(CoreType::Instant);
        id
    }

    fn free_graveyard_cast_ability(
        source: ObjectId,
        controller: PlayerId,
        caster: TargetFilter,
    ) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::CastFromZone {
                target: graveyard_cast_target_filter(),
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster,
            },
            vec![],
            source,
            controller,
        );
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        ability
    }

    #[test]
    fn cast_from_zone_default_controller_casts_as_ability_controller() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(9_201),
            PlayerId(0),
            "Cast Actor Source".to_string(),
            Zone::Battlefield,
        );
        let p0_spell = add_graveyard_instant(&mut state, PlayerId(0), CardId(9_202));
        let p1_spell = add_graveyard_instant(&mut state, PlayerId(1), CardId(9_203));
        let mut ability =
            free_graveyard_cast_ability(source, PlayerId(0), TargetFilter::Controller);

        // Legacy payload tie-in: the default caster is omitted and decodes to
        // Controller, and that decoded effect drives the same cast below.
        let encoded = serde_json::to_value(&ability.effect).unwrap();
        assert!(encoded.get("caster").is_none());
        let legacy_effect: Effect = serde_json::from_value(encoded).unwrap();
        match &legacy_effect {
            Effect::CastFromZone { caster, .. } => {
                assert_eq!(*caster, TargetFilter::Controller);
            }
            other => panic!("expected CastFromZone, got {other:?}"),
        }
        ability.effect = legacy_effect;

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                zone,
                effect_kind,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(cards, &vec![p0_spell]);
                assert_eq!(*zone, Zone::Graveyard);
                assert_eq!(*effect_kind, EffectKind::CastFromZone);
            }
            other => panic!("expected graveyard EffectZoneChoice, got {other:?}"),
        }

        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p0_spell],
            },
        )
        .unwrap();
        assert_eq!(state.objects[&p0_spell].zone, Zone::Stack);
        let entry = state.stack.back().expect("cast spell on stack");
        assert_eq!(entry.id, p0_spell);
        assert_eq!(entry.controller, PlayerId(0));
        assert_eq!(state.objects[&p0_spell].owner, PlayerId(0));
        assert_eq!(state.objects[&p1_spell].zone, Zone::Graveyard);
    }

    #[test]
    fn cast_from_zone_original_controller_rebinds_actor_and_keeps_scoped_seat_pool() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(9_210),
            PlayerId(0),
            "Seat Leg Source".to_string(),
            Zone::Battlefield,
        );
        let p0_spell = add_graveyard_instant(&mut state, PlayerId(0), CardId(9_211));
        let p1_spell = add_graveyard_instant(&mut state, PlayerId(1), CardId(9_212));
        let p2_spell = add_graveyard_instant(&mut state, PlayerId(2), CardId(9_213));
        let mut ability =
            free_graveyard_cast_ability(source, PlayerId(1), TargetFilter::OriginalController);
        ability.original_controller = Some(PlayerId(0));
        ability.scoped_player = Some(PlayerId(1));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                zone,
                effect_kind,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(cards, &vec![p1_spell]);
                assert_eq!(*zone, Zone::Graveyard);
                assert_eq!(*effect_kind, EffectKind::CastFromZone);
            }
            other => panic!("expected graveyard EffectZoneChoice, got {other:?}"),
        }
        {
            let pending = state
                .active_ability_continuation()
                .expect("the seat leg must stash its frozen continuation");
            let chain = &pending.chain;
            assert_eq!(chain.controller, PlayerId(0));
            assert_eq!(chain.original_controller, Some(PlayerId(0)));
            assert_eq!(chain.scoped_player, Some(PlayerId(1)));
            match &chain.effect {
                Effect::CastFromZone { caster, .. } => {
                    assert_eq!(*caster, TargetFilter::OriginalController);
                }
                other => panic!("expected CastFromZone, got {other:?}"),
            }
        }
        // The caller's ability is never mutated by the bound working copy.
        assert_eq!(ability.controller, PlayerId(1));
        assert_eq!(ability.original_controller, Some(PlayerId(0)));
        assert_eq!(ability.scoped_player, Some(PlayerId(1)));

        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![p1_spell],
            },
        )
        .unwrap();
        assert_eq!(state.objects[&p1_spell].zone, Zone::Stack);
        let entry = state.stack.back().expect("cast spell on stack");
        assert_eq!(entry.id, p1_spell);
        assert_eq!(entry.controller, PlayerId(0));
        assert_eq!(state.objects[&p1_spell].owner, PlayerId(1));
        assert_eq!(state.objects[&p0_spell].zone, Zone::Graveyard);
        assert_eq!(state.objects[&p2_spell].zone, Zone::Graveyard);

        // Paired contrast: the same seat fixture with the default Controller
        // selector prompts the iterated seat (P1) and casts as P1.
        let mut contrast = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let contrast_source = create_object(
            &mut contrast,
            CardId(9_210),
            PlayerId(0),
            "Seat Leg Source".to_string(),
            Zone::Battlefield,
        );
        let c0_spell = add_graveyard_instant(&mut contrast, PlayerId(0), CardId(9_211));
        let c1_spell = add_graveyard_instant(&mut contrast, PlayerId(1), CardId(9_212));
        let c2_spell = add_graveyard_instant(&mut contrast, PlayerId(2), CardId(9_213));
        let mut seat_ability =
            free_graveyard_cast_ability(contrast_source, PlayerId(1), TargetFilter::Controller);
        seat_ability.original_controller = Some(PlayerId(0));
        seat_ability.scoped_player = Some(PlayerId(1));
        resolve(&mut contrast, &seat_ability, &mut Vec::new()).unwrap();
        match &contrast.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(1));
                assert_eq!(cards, &vec![c1_spell]);
            }
            other => panic!("expected seat Controller prompt, got {other:?}"),
        }
        apply_as_current(
            &mut contrast,
            GameAction::SelectCards {
                cards: vec![c1_spell],
            },
        )
        .unwrap();
        assert_eq!(contrast.objects[&c1_spell].zone, Zone::Stack);
        assert_eq!(
            contrast
                .stack
                .back()
                .expect("contrast spell on stack")
                .controller,
            PlayerId(1)
        );
        assert_eq!(contrast.objects[&c0_spell].zone, Zone::Graveyard);
        assert_eq!(contrast.objects[&c2_spell].zone, Zone::Graveyard);
    }

    #[test]
    fn cast_from_zone_missing_or_dead_caster_noops_fail_closed() {
        // (a) The printed controller (P2) is dead: resolve_effect_player_ref
        // still names P2, and the liveness filter must refuse the cast.
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(9_220),
            PlayerId(0),
            "Dead Caster Source".to_string(),
            Zone::Battlefield,
        );
        let p0_spell = add_graveyard_instant(&mut state, PlayerId(0), CardId(9_221));
        let p1_spell = add_graveyard_instant(&mut state, PlayerId(1), CardId(9_222));
        state
            .players
            .iter_mut()
            .find(|p| p.id == PlayerId(2))
            .expect("three-player game has P2")
            .is_eliminated = true;
        let mut dead_caster =
            free_graveyard_cast_ability(source, PlayerId(1), TargetFilter::OriginalController);
        dead_caster.original_controller = Some(PlayerId(2));
        dead_caster.scoped_player = Some(PlayerId(1));
        let mut events = Vec::new();
        resolve(&mut state, &dead_caster, &mut events).unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::CastFromZone,
                source_id,
                subject: None,
            } if *source_id == source
        )));
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::EffectZoneChoice { .. } | WaitingFor::CastOffer { .. }
        ));
        assert!(state.active_ability_continuation().is_none());
        assert!(state.stack.is_empty());
        assert_eq!(state.objects[&p0_spell].zone, Zone::Graveyard);
        assert_eq!(state.objects[&p1_spell].zone, Zone::Graveyard);
        assert!(state.objects[&p0_spell].casting_permissions.is_empty());
        assert!(state.objects[&p1_spell].casting_permissions.is_empty());

        // (b) ScopedPlayer with no scoped_player binding resolves to None and
        // must not fall back to the controller or source owner.
        let mut missing_state =
            GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let missing_source = create_object(
            &mut missing_state,
            CardId(9_230),
            PlayerId(0),
            "Missing Caster Source".to_string(),
            Zone::Battlefield,
        );
        let m0_spell = add_graveyard_instant(&mut missing_state, PlayerId(0), CardId(9_231));
        let m1_spell = add_graveyard_instant(&mut missing_state, PlayerId(1), CardId(9_232));
        let mut missing_caster =
            free_graveyard_cast_ability(missing_source, PlayerId(1), TargetFilter::ScopedPlayer);
        missing_caster.original_controller = Some(PlayerId(0));
        let mut missing_events = Vec::new();
        resolve(&mut missing_state, &missing_caster, &mut missing_events).unwrap();
        assert!(missing_events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::CastFromZone,
                source_id,
                subject: None,
            } if *source_id == missing_source
        )));
        assert!(!matches!(
            missing_state.waiting_for,
            WaitingFor::EffectZoneChoice { .. } | WaitingFor::CastOffer { .. }
        ));
        assert!(missing_state.active_ability_continuation().is_none());
        assert!(missing_state.stack.is_empty());
        assert_eq!(missing_state.objects[&m0_spell].zone, Zone::Graveyard);
        assert_eq!(missing_state.objects[&m1_spell].zone, Zone::Graveyard);
        assert!(missing_state.objects[&m0_spell]
            .casting_permissions
            .is_empty());
        assert!(missing_state.objects[&m1_spell]
            .casting_permissions
            .is_empty());

        // Positive control: an identical seat leg with a living printed
        // controller (P0) reaches the resolver and opens the prompt.
        let mut live_state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let live_source = create_object(
            &mut live_state,
            CardId(9_240),
            PlayerId(0),
            "Living Caster Source".to_string(),
            Zone::Battlefield,
        );
        let l0_spell = add_graveyard_instant(&mut live_state, PlayerId(0), CardId(9_241));
        let l1_spell = add_graveyard_instant(&mut live_state, PlayerId(1), CardId(9_242));
        let mut live_caster =
            free_graveyard_cast_ability(live_source, PlayerId(1), TargetFilter::OriginalController);
        live_caster.original_controller = Some(PlayerId(0));
        live_caster.scoped_player = Some(PlayerId(1));
        let mut live_events = Vec::new();
        resolve(&mut live_state, &live_caster, &mut live_events).unwrap();
        match &live_state.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(cards, &vec![l1_spell]);
            }
            other => panic!("expected living-caster prompt, got {other:?}"),
        }
        assert!(!live_events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::CastFromZone,
                ..
            }
        )));
        assert_eq!(live_state.objects[&l0_spell].zone, Zone::Graveyard);
        assert_eq!(live_state.objects[&l1_spell].zone, Zone::Graveyard);
    }

    fn scoped_graveyard_cast(source: ObjectId, seat: PlayerId) -> ResolvedAbility {
        let mut ability =
            free_graveyard_cast_ability(source, seat, TargetFilter::OriginalController);
        ability.original_controller = Some(PlayerId(0));
        ability.scoped_player = Some(seat);
        ability
    }

    fn exile_rider_node(source: ObjectId) -> ResolvedAbility {
        let mut rider =
            ResolvedAbility::new(parent_target_move(Zone::Exile), vec![], source, PlayerId(0));
        rider.sub_link = SubAbilityLink::SequentialSibling;
        rider
    }

    fn counters_rider_node(source: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::AddPendingETBCounters {
                counter_type: crate::types::counter::CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
            },
            vec![],
            source,
            PlayerId(0),
        )
    }

    fn modifications_rider_node(source: ObjectId) -> ResolvedAbility {
        use crate::types::keywords::Keyword;
        ResolvedAbility::new(
            Effect::AddPendingEntersModifications {
                rider: crate::types::ability::PendingEntersModifications {
                    modifications: vec![
                        crate::types::ability::ContinuousModification::AddKeyword {
                            keyword: Keyword::Flying,
                        },
                    ],
                    cast_filter: None,
                    duration: None,
                },
            },
            vec![],
            source,
            PlayerId(0),
        )
    }

    fn parked_chain_nodes(state: &GameState) -> Vec<&ResolvedAbility> {
        let mut nodes = Vec::new();
        let Some(pending) = state.active_ability_continuation() else {
            return nodes;
        };
        let mut cursor = Some(pending.chain.as_ref());
        while let Some(node) = cursor {
            nodes.push(node);
            cursor = node.sub_ability.as_deref();
        }
        nodes
    }

    /// CR 608.2c + CR 614.1a + CR 118.12: the metadata skip chains the shared
    /// counter/modification skip and the cast-this-way graveyard destination
    /// rider skip, returning the first surviving printed node, or `None` when
    /// the chain is only consumed cast metadata.
    #[test]
    fn cast_continuation_after_metadata_skips_graveyard_rider() {
        let source = ObjectId(9_301);

        // CastFromZone -> rider -> seat2 returns seat2.
        let mut parent = scoped_graveyard_cast(source, PlayerId(1));
        let mut rider = exile_rider_node(source);
        rider.sub_ability = Some(Box::new(scoped_graveyard_cast(source, PlayerId(2))));
        parent.sub_ability = Some(Box::new(rider));
        let first = parent.sub_ability.as_ref().expect("rider sub-ability");
        let found = cast_continuation_after_metadata(&parent, first)
            .expect("seat2 survives past the graveyard rider");
        let seat2 = parent
            .sub_ability
            .as_ref()
            .expect("rider")
            .sub_ability
            .as_ref()
            .expect("seat2");
        assert!(std::ptr::eq(&**found, &**seat2));
        assert!(matches!(found.effect, Effect::CastFromZone { .. }));
        assert_eq!(found.scoped_player, Some(PlayerId(2)));

        // Pure rider -> None.
        let mut parent = scoped_graveyard_cast(source, PlayerId(1));
        parent.sub_ability = Some(Box::new(exile_rider_node(source)));
        let first = parent.sub_ability.as_ref().expect("rider");
        assert!(cast_continuation_after_metadata(&parent, first).is_none());

        // CastFromZone -> AddPendingETBCounters -> rider -> seat2 returns seat2.
        let mut parent = scoped_graveyard_cast(source, PlayerId(1));
        let mut counters = counters_rider_node(source);
        let mut rider = exile_rider_node(source);
        rider.sub_ability = Some(Box::new(scoped_graveyard_cast(source, PlayerId(2))));
        counters.sub_ability = Some(Box::new(rider));
        parent.sub_ability = Some(Box::new(counters));
        let first = parent.sub_ability.as_ref().expect("counters");
        let found = cast_continuation_after_metadata(&parent, first)
            .expect("seat2 survives counters + rider");
        assert_eq!(found.scoped_player, Some(PlayerId(2)));

        // CastFromZone -> AddPendingEntersModifications -> seat2 returns seat2.
        let mut parent = scoped_graveyard_cast(source, PlayerId(1));
        let mut modifications = modifications_rider_node(source);
        modifications.sub_ability = Some(Box::new(scoped_graveyard_cast(source, PlayerId(2))));
        parent.sub_ability = Some(Box::new(modifications));
        let first = parent.sub_ability.as_ref().expect("modifications");
        let found =
            cast_continuation_after_metadata(&parent, first).expect("seat2 survives modifications");
        assert_eq!(found.scoped_player, Some(PlayerId(2)));

        // Metadata-only: CastFromZone -> AddPendingETBCounters -> rider -> None.
        let mut parent = scoped_graveyard_cast(source, PlayerId(1));
        let mut counters = counters_rider_node(source);
        counters.sub_ability = Some(Box::new(exile_rider_node(source)));
        parent.sub_ability = Some(Box::new(counters));
        let first = parent.sub_ability.as_ref().expect("counters");
        assert!(cast_continuation_after_metadata(&parent, first).is_none());

        // Counter + modifications + rider -> returns the following printed node.
        let mut parent = scoped_graveyard_cast(source, PlayerId(1));
        let mut counters = counters_rider_node(source);
        let mut modifications = modifications_rider_node(source);
        let mut rider = exile_rider_node(source);
        rider.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::Draw {
                target: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 1 },
            },
            vec![],
            source,
            PlayerId(0),
        )));
        modifications.sub_ability = Some(Box::new(rider));
        counters.sub_ability = Some(Box::new(modifications));
        parent.sub_ability = Some(Box::new(counters));
        let first = parent.sub_ability.as_ref().expect("counters");
        let found = cast_continuation_after_metadata(&parent, first)
            .expect("printed Draw survives the metadata run");
        assert!(matches!(found.effect, Effect::Draw { .. }));
    }

    /// CR 608.2c + CR 608.2d + CR 614.1a: `stash_declined_cast_fallback` skips
    /// consumed cast metadata (graveyard rider / counters / modifications)
    /// before the decline-branch authority, while a chain whose head is not
    /// cast metadata behaves unchanged and a remaining seat leg is not a
    /// decline fallback.
    #[test]
    fn stash_declined_cast_fallback_skips_rider_metadata() {
        use crate::types::format::FormatConfig;
        let source = ObjectId(9_310);
        let decline_branch = || {
            let mut decline = ResolvedAbility::new(
                Effect::Draw {
                    target: TargetFilter::Controller,
                    count: QuantityExpr::Fixed { value: 1 },
                },
                vec![],
                source,
                PlayerId(0),
            );
            decline.condition = Some(optional_effect_declined());
            decline.optional = true;
            decline.set_optional_effect_performed_recursive(true);
            decline
        };

        // CastFromZone -> rider -> decline branch: parked head is the decline branch.
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let mut parent = scoped_graveyard_cast(source, PlayerId(1));
        let mut rider = exile_rider_node(source);
        rider.sub_ability = Some(Box::new(decline_branch()));
        parent.sub_ability = Some(Box::new(rider));
        assert!(stash_declined_cast_fallback(&mut state, &parent));
        let nodes = parked_chain_nodes(&state);
        assert_eq!(nodes.len(), 1, "only the decline fallback is parked");
        assert!(matches!(nodes[0].effect, Effect::Draw { .. }));
        assert!(
            nodes[0].condition.is_none(),
            "consumed decline gate stripped"
        );
        assert!(!nodes[0].context.optional_effect_performed);

        // Paired contrast: head is already the decline branch (no metadata).
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let mut parent = scoped_graveyard_cast(source, PlayerId(1));
        parent.sub_ability = Some(Box::new(decline_branch()));
        assert!(stash_declined_cast_fallback(&mut state, &parent));
        let nodes = parked_chain_nodes(&state);
        assert_eq!(nodes.len(), 1);
        assert!(matches!(nodes[0].effect, Effect::Draw { .. }));
        assert!(!nodes[0].context.optional_effect_performed);

        // Counter + modification metadata before the rider is skipped together
        // with the graveyard rider by the shared metadata authority.
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let mut parent = scoped_graveyard_cast(source, PlayerId(1));
        let mut counters = counters_rider_node(source);
        let mut modifications = modifications_rider_node(source);
        let mut rider = exile_rider_node(source);
        rider.sub_ability = Some(Box::new(decline_branch()));
        modifications.sub_ability = Some(Box::new(rider));
        counters.sub_ability = Some(Box::new(modifications));
        parent.sub_ability = Some(Box::new(counters));
        assert!(stash_declined_cast_fallback(&mut state, &parent));
        let nodes = parked_chain_nodes(&state);
        assert_eq!(nodes.len(), 1);
        assert!(matches!(nodes[0].effect, Effect::Draw { .. }));
        assert!(nodes[0].condition.is_none());
        assert!(!nodes[0].context.optional_effect_performed);

        // CastFromZone -> rider -> seat2 is not a decline fallback.
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let mut parent = scoped_graveyard_cast(source, PlayerId(1));
        let mut rider = exile_rider_node(source);
        rider.sub_ability = Some(Box::new(scoped_graveyard_cast(source, PlayerId(2))));
        parent.sub_ability = Some(Box::new(rider));
        assert!(!stash_declined_cast_fallback(&mut state, &parent));
        assert!(state.active_ability_continuation().is_none());
    }

    /// CR 608.2c + CR 608.2d + CR 608.2g + CR 118.12 + CR 614.1a: accepted and
    /// declined `player_scope` seat legs re-park the next seat after skipping
    /// consumed cast metadata, keep the next seat's bindings intact, never
    /// duplicate an "If you do" gate owned by `stash_accepted_cast_if_you_do`
    /// or a printed decline branch owned by `stash_declined_cast_fallback`, and
    /// gate only on scoped during-resolution `CastFromZone` legs.
    #[test]
    fn accepted_and_declined_player_scope_cast_reparks_next_seat_without_duplicate_if_you_do() {
        use crate::types::format::FormatConfig;
        let source = ObjectId(9_320);
        let parent_with_rider_to = |child: ResolvedAbility| {
            let mut parent = scoped_graveyard_cast(source, PlayerId(1));
            let mut rider = exile_rider_node(source);
            rider.sub_ability = Some(Box::new(child));
            parent.sub_ability = Some(Box::new(rider));
            parent
        };
        let seat2_with_rider = || {
            let mut seat2 = scoped_graveyard_cast(source, PlayerId(2));
            seat2.sub_ability = Some(Box::new(exile_rider_node(source)));
            seat2
        };

        // Accepted: CastFromZone(P1) -> rider -> seat2(P2) -> rider2.
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let parent = parent_with_rider_to(seat2_with_rider());
        assert!(!stash_accepted_cast_if_you_do(&mut state, &parent));
        assert!(
            state.active_ability_continuation().is_none(),
            "nothing parked before the remainder helper"
        );
        assert!(stash_accepted_player_scope_cast_remainder(
            &mut state, &parent
        ));
        let nodes = parked_chain_nodes(&state);
        assert_eq!(nodes.len(), 2, "seat2 + its retained rider2");
        match &nodes[0].effect {
            Effect::CastFromZone { .. } => {}
            other => panic!("expected parked seat2 CastFromZone, got {other:?}"),
        }
        assert_eq!(nodes[0].scoped_player, Some(PlayerId(2)));
        assert_eq!(nodes[0].controller, PlayerId(2));
        assert_eq!(nodes[0].original_controller, Some(PlayerId(0)));
        assert!(matches!(nodes[1].effect, Effect::ChangeZone { .. }));
        assert_eq!(nodes[0].sub_link, SubAbilityLink::ContinuationStep);
        assert_eq!(
            nodes
                .iter()
                .filter(|node| node.scoped_player == Some(PlayerId(2)))
                .count(),
            1,
            "exactly one P2 seat node parked"
        );
        // A parked seat2 whose chain ends after its own rider parks nothing more.
        let parked_seat2 = (*nodes[0]).clone();
        drop(nodes);
        assert!(!stash_accepted_player_scope_cast_remainder(
            &mut state,
            &parked_seat2,
        ));
        assert_eq!(
            parked_chain_nodes(&state).len(),
            2,
            "no duplicate parking from the last seat leg"
        );

        // Accepted "If you do" precedence: owned by stash_accepted_cast_if_you_do;
        // the remainder helper refuses to double-park it.
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let mut if_you_do = ResolvedAbility::new(Effect::NoOp, vec![], source, PlayerId(0));
        if_you_do.condition = Some(optional_effect_performed());
        if_you_do.optional = true;
        if_you_do.sub_ability = Some(Box::new(seat2_with_rider()));
        let parent = parent_with_rider_to(if_you_do);
        assert!(stash_accepted_cast_if_you_do(&mut state, &parent));
        assert!(!stash_accepted_player_scope_cast_remainder(
            &mut state, &parent
        ));
        let nodes = parked_chain_nodes(&state);
        assert_eq!(nodes[0].condition, Some(optional_effect_performed()));
        assert_eq!(
            nodes
                .iter()
                .filter(|node| node.scoped_player == Some(PlayerId(2)))
                .count(),
            1,
            "IfYouDo parks seat2 exactly once"
        );

        // Accepted decline-only gate: skipped, parks seat2.
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let mut decline_gate = ResolvedAbility::new(Effect::NoOp, vec![], source, PlayerId(0));
        decline_gate.condition = Some(optional_effect_declined());
        decline_gate.optional = true;
        decline_gate.sub_ability = Some(Box::new(seat2_with_rider()));
        let parent = parent_with_rider_to(decline_gate);
        assert!(!stash_accepted_cast_if_you_do(&mut state, &parent));
        assert!(stash_accepted_player_scope_cast_remainder(
            &mut state, &parent
        ));
        let nodes = parked_chain_nodes(&state);
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].scoped_player, Some(PlayerId(2)));
        assert!(matches!(nodes[0].effect, Effect::CastFromZone { .. }));

        // Declined: CastFromZone -> rider -> seat2.
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let parent = parent_with_rider_to(seat2_with_rider());
        assert!(!stash_declined_cast_fallback(&mut state, &parent));
        assert!(stash_declined_player_scope_cast_remainder(
            &mut state, &parent
        ));
        let nodes = parked_chain_nodes(&state);
        assert_eq!(nodes.len(), 2, "seat2 + its retained rider2, no rider head");
        assert_eq!(nodes[0].scoped_player, Some(PlayerId(2)));
        assert_eq!(nodes[0].controller, PlayerId(2));
        assert_eq!(nodes[0].original_controller, Some(PlayerId(0)));
        assert!(matches!(nodes[0].effect, Effect::CastFromZone { .. }));
        assert!(matches!(nodes[1].effect, Effect::ChangeZone { .. }));

        // Declined with positive-only "If you do" gate: skipped, parks seat2.
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let mut positive_gate = ResolvedAbility::new(Effect::NoOp, vec![], source, PlayerId(0));
        positive_gate.condition = Some(optional_effect_performed());
        positive_gate.optional = true;
        positive_gate.sub_ability = Some(Box::new(seat2_with_rider()));
        let parent = parent_with_rider_to(positive_gate);
        assert!(!stash_declined_cast_fallback(&mut state, &parent));
        assert!(stash_declined_player_scope_cast_remainder(
            &mut state, &parent
        ));
        let nodes = parked_chain_nodes(&state);
        assert_eq!(nodes[0].scoped_player, Some(PlayerId(2)));
        assert!(matches!(nodes[0].effect, Effect::CastFromZone { .. }));
        assert!(
            nodes
                .iter()
                .all(|node| node.condition != Some(optional_effect_performed())),
            "positive gate is skipped without running it"
        );

        // Declined printed fallback: owned by stash_declined_cast_fallback;
        // remainder helper returns false and never double-parks.
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let mut decline = ResolvedAbility::new(
            Effect::Draw {
                target: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 1 },
            },
            vec![],
            source,
            PlayerId(0),
        );
        decline.condition = Some(optional_effect_declined());
        decline.optional = true;
        let parent = parent_with_rider_to(decline);
        assert!(stash_declined_cast_fallback(&mut state, &parent));
        assert!(!stash_declined_player_scope_cast_remainder(
            &mut state, &parent
        ));
        let nodes = parked_chain_nodes(&state);
        assert_eq!(nodes.len(), 1, "printed decline fallback parked once");
        assert!(matches!(nodes[0].effect, Effect::Draw { .. }));

        // Gates: no scoped_player, lingering/non-during driver, and non-CastFromZone
        // effect all refuse (no active continuation); the scoped
        // during-resolution pair is the in-test positive control.
        for (label, configure) in [
            (
                "unscoped",
                (|ability: &mut ResolvedAbility| ability.scoped_player = None)
                    as fn(&mut ResolvedAbility),
            ),
            (
                "lingering driver",
                (|ability: &mut ResolvedAbility| {
                    if let Effect::CastFromZone { driver, .. } = &mut ability.effect {
                        *driver = CastFromZoneDriver::PER_OBJECT_LINGERING;
                    }
                }) as fn(&mut ResolvedAbility),
            ),
            (
                "resolution-window driver",
                (|ability: &mut ResolvedAbility| {
                    if let Effect::CastFromZone { driver, .. } = &mut ability.effect {
                        *driver = CastFromZoneDriver::ResolutionWindow {
                            bounds: ResolutionCastWindow {
                                pool: crate::types::ability::ResolutionCastPool::CurrentResolution,
                                max_casts: Some(1),
                                max_total_mv: None,
                            },
                        };
                    }
                }) as fn(&mut ResolvedAbility),
            ),
            (
                "non-CastFromZone effect",
                (|ability: &mut ResolvedAbility| {
                    ability.effect = Effect::Draw {
                        target: TargetFilter::Controller,
                        count: QuantityExpr::Fixed { value: 1 },
                    };
                }) as fn(&mut ResolvedAbility),
            ),
        ] {
            let mut state = GameState::new(FormatConfig::standard(), 3, 42);
            let mut parent = parent_with_rider_to(seat2_with_rider());
            configure(&mut parent);
            assert!(
                !stash_accepted_cast_if_you_do(&mut state, &parent),
                "{label}: no accepted IfYouDo"
            );
            assert!(
                !stash_accepted_player_scope_cast_remainder(&mut state, &parent),
                "{label}: accepted remainder must refuse"
            );
            assert!(
                !stash_declined_player_scope_cast_remainder(&mut state, &parent),
                "{label}: declined remainder must refuse"
            );
            assert!(
                state.active_ability_continuation().is_none(),
                "{label}: no continuation parked"
            );
        }
    }
}
