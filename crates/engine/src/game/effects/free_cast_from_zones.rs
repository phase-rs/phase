use crate::types::ability::{Effect, EffectError, EffectKind, ResolvedAbility, TargetFilter};
use crate::types::events::GameEvent;
use crate::types::game_state::{CastOfferKind, GameState, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// Complete, already-frozen input for opening a resolution-scoped free-cast
/// window.  Keeping the policy and its window budget in one value prevents a
/// caller from accidentally replacing policy provenance while forwarding the
/// other pause-state fields.
pub(crate) struct FreeCastWindowRequest {
    pub(crate) count: Option<u8>,
    pub(crate) max_total_mv: Option<u32>,
    pub(crate) zones: Vec<Zone>,
    pub(crate) graveyard_replacement:
        Option<crate::types::ability::SpellStackToGraveyardReplacement>,
    /// CR 608.2c + CR 611.2a: the gains-modifications rider snapshotted from a
    /// converting `CastFromZone` (Strago and Relm). It threads into every
    /// cast's `ResolutionCastRequest` (the elected-permission application
    /// point) and into the re-offer carrier, so each cast of the window
    /// receives it exactly once. Empty for every window without a rider.
    pub(crate) enters_with_modifications: crate::types::ability::PendingEntersModifications,
    pub(crate) face_policy: crate::types::ability::ResolutionCastFacePolicy,
}

/// Build the exact request for one free cast from a current window.
///
/// CR 608.2g + CR 118.9b: an effect may let a player cast a spell during its
/// resolution without paying its mana cost as an alternative cost.
///
/// The cleanup retains the window's re-offer authority, while the request
/// itself deliberately carries no graveyard rider: `FreeCastOfferRemaining`
/// installs that one rider after the cast finalizes. The gains-modifications
/// rider is the opposite: it rides the request into the elected permission
/// (its only application point) AND the success action, so every remaining
/// cast of the window receives it (CR 608.2c).
#[allow(clippy::too_many_arguments)] // one parameter per serialized window field; the pause state is the shape authority
pub(in crate::game) fn free_cast_window_resolution_request(
    controller: PlayerId,
    remaining_casts: Option<u8>,
    remaining_mv_budget: Option<u32>,
    face_policy: crate::types::ability::ResolutionCastFacePolicy,
    zones: Vec<Zone>,
    graveyard_replacement: Option<crate::types::ability::SpellStackToGraveyardReplacement>,
    enters_with_modifications: crate::types::ability::PendingEntersModifications,
    member_pool: Vec<ObjectId>,
) -> crate::game::casting::ResolutionCastRequest {
    let cleanup = crate::types::ability::ResolutionCastCleanup {
        source_id: face_policy.source_id,
        offer_id: None,
        face_policy: face_policy.clone(),
        exiled_misses: Vec::new(),
        reject_action: crate::types::ability::ResolutionMvRejectAction::RemainExiled,
        success_action:
            crate::types::ability::ResolutionCastSuccessAction::FreeCastOfferRemaining {
                controller,
                remaining_casts,
                remaining_mv_budget,
                face_policy: Box::new(face_policy.clone()),
                zones,
                graveyard_replacement,
                enters_with_modifications: enters_with_modifications.clone(),
                member_pool,
            },
        delayed_trigger_receipts: Vec::new(),
        // CR 603.2h: a free-cast window is never a CR 603.2h indicated instruction:
        // the lowering guard admits only a single-card `DuringResolution`
        // `CastFromZone`, so a `ResolutionWindow` driver and a `FreeCastFromZones`
        // node strict-fail.
        indicated_action: None,
    };
    crate::game::casting::ResolutionCastRequest {
        face_policy,
        cast_transformed: false,
        cleanup,
        graveyard_replacement: None,
        // CR 608.2c + CR 611.2c: the gains rider rides the request into the
        // elected `ExileWithAltCost` permission, whose finalize application is
        // the only point it is applied.
        enters_with_modifications,
        cost: crate::types::ability::ResolutionCastCost::Free,
    }
}

/// CR 406.3: whether the window's member batch is hidden — a member still in
/// exile face down. The SINGLE face-down-pile verdict for the free-cast
/// window's private-offer rule, consumed through
/// [`free_cast_window_should_offer`]. An empty pool (a zone-scan window,
/// which never forwards a batch) reads hidden for no member and keeps the
/// skip.
pub(in crate::game) fn free_cast_window_batch_hidden(
    state: &GameState,
    member_pool: &[ObjectId],
) -> bool {
    member_pool.iter().any(|id| {
        state
            .objects
            .get(id)
            .is_some_and(|obj| obj.zone == Zone::Exile && obj.face_down)
    })
}

/// CR 601.2 + CR 406.3: THE offer verdict for the free-cast window's
/// private-offer rule — the single verdict [`free_cast_window_offer`]
/// applies for the same candidates and member pool, so the same pool opens,
/// re-opens, and resumes identically. Cast-count exhaustion (`Some(0)`, the
/// printed-zero case included) closes even over a hidden batch; otherwise
/// the window opens unless its candidates run dry over a public pool.
/// `None` is the unbounded "any number of spells" form and never exhausts.
pub(in crate::game) fn free_cast_window_should_offer(
    state: &GameState,
    candidates: &[ObjectId],
    member_pool: &[ObjectId],
    remaining_casts: Option<u8>,
) -> bool {
    if remaining_casts == Some(0) {
        return false;
    }
    !candidates.is_empty() || free_cast_window_batch_hidden(state, member_pool)
}

/// CR 601.2 + CR 406.3 + CR 608.2c: THE free-cast offer boundary — the one
/// decision the entry open (`resolve_with_face_policy`), the success
/// re-offer (`FreeCastOfferRemaining`), and the resume re-offer
/// (`FreeCastWindowResume::reoffer`) all consume for the same member pool.
/// It owns candidate projection: it takes the projector lazily and
/// short-circuits internally, so exhaustion (`Some(0)`) returns before
/// projecting any candidate — even over a hidden batch — and no caller can
/// reintroduce a scan after the count. Returns the projected candidates
/// when the window offers, `None` when it closes.
pub(in crate::game) fn free_cast_window_offer(
    state: &GameState,
    member_pool: &[ObjectId],
    remaining_casts: Option<u8>,
    project: impl FnOnce() -> Vec<ObjectId>,
) -> Option<Vec<ObjectId>> {
    if remaining_casts == Some(0) {
        return None;
    }
    let candidates = project();
    if !free_cast_window_should_offer(state, &candidates, member_pool, remaining_casts) {
        return None;
    }
    Some(candidates)
}

/// CR 608.2g + CR 601.2 + CR 118.9: Open an interactive free-cast window.
///
/// The controller may cast up to `count` spells matching `filter` from their
/// own graveyard and/or hand (`zones`) — or ANY NUMBER of them when `count` is
/// `None`, the unbounded "any number of spells" form whose only bound is
/// candidate exhaustion — each without paying its mana cost,
/// casting them one at a time during this resolution (CR 608.2g). When
/// `max_total_mv` is `Some(n)`, the *running total* mana value of the spells
/// cast this way must not exceed `n` (CR 202.3); the engine handler shrinks the
/// budget after each cast and re-filters the candidate list.
///
/// The resolver only computes the initial candidate set and sets the
/// `WaitingFor::CastOffer { FreeCastWindow }` pause. The accept/decline loop —
/// casting each chosen spell via `initiate_cast_during_resolution`, decrementing
/// the count and budget, and re-offering — lives in `engine_resolution_choices`,
/// matching the Cascade/Discover/Ripple pattern. The "Exile ~" sub-ability is
/// stashed as a `pending_continuation` and runs after the window finishes.
///
/// Invoke Calamity is the type specimen. The optional CR 614.1a destination
/// rider is carried on the offer so each cast spell is stamped with it.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (count, max_total_mv, filter, zones, graveyard_replacement) = match &ability.effect {
        Effect::FreeCastFromZones {
            count,
            max_total_mv,
            filter,
            zones,
            graveyard_replacement,
        } => (
            *count,
            *max_total_mv,
            filter.clone(),
            zones.clone(),
            graveyard_replacement.clone(),
        ),
        _ => return Err(EffectError::MissingParam("FreeCastFromZones".to_string())),
    };
    let face_policy = crate::types::ability::ResolutionCastFacePolicy::new(
        crate::game::effects::cast_from_zone::freeze_resolution_cast_filter(
            state, ability, filter, None,
        ),
        ability.source_id,
        ability.controller,
        None,
    );
    resolve_with_face_policy(
        state,
        ability,
        FreeCastWindowRequest {
            count,
            max_total_mv,
            zones,
            graveyard_replacement,
            // A directly parsed `FreeCastFromZones` keeps a following rider as
            // a sequential sibling rather than a sub-ability, so the
            // chain-metadata skip does not claim it and no rider reaches these
            // casts (BF-P2-9); the effect also carries no rider field (BF-P2-8).
            // Only the `CastFromZone` conversions snapshot one.
            enters_with_modifications: Default::default(),
            face_policy,
        },
        events,
    )
}

/// Open a free-cast window using a policy fixed by the caller while its
/// resolution context is still live.  `CastFromZone` uses this for a frozen
/// constraint; ordinary `FreeCastFromZones` calls [`resolve`] above.
pub(crate) fn resolve_with_face_policy(
    state: &mut GameState,
    ability: &ResolvedAbility,
    request: FreeCastWindowRequest,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let FreeCastWindowRequest {
        count,
        max_total_mv,
        zones,
        graveyard_replacement,
        enters_with_modifications,
        face_policy,
    } = request;

    // CR 603.3a: Resolve the acting player from the ability's controller (the
    // resolving spell's controller). Invoke Calamity grants the window to its
    // own controller — "you may cast ... from your graveyard and/or hand".
    let controller = ability.controller;
    if !state.players.iter().any(|p| p.id == controller) {
        return Err(EffectError::PlayerNotFound);
    }

    // CR 607.2a + CR 608.2g: When this window is the continuation of a
    // `ChooseFromZone` over "cards exiled this way" (Plargg and Nassari), the
    // answer handler forwards the choose's FULL candidate pool — THIS
    // resolution's typed exile batch — as this ability's object targets. That
    // concrete member pool confines the offer to the current resolution's
    // batch: `ExiledBySource` alone reads the source's complete live
    // linked-exile ledger, which would wrongly re-offer a linked nonland card
    // left in exile by a PREVIOUS resolution. Empty with no producer
    // (Invoke Calamity's graveyard/hand window — no choose head) means no batch
    // restriction; an emptied batch is told apart below.
    let member_pool: Vec<ObjectId> = ability
        .targets
        .iter()
        .filter_map(|t| match t {
            crate::types::ability::TargetRef::Object(id) => Some(*id),
            _ => None,
        })
        .collect();

    // CR 608.2c + CR 609.3: an empty pool is THIS resolution's batch with
    // nothing in it, not the absence of a batch, when the choice that produces
    // the batch ran: either it found no card to choose from
    // (`ParentTargetMissingReason::ChooseFromZone`, Plargg and Nassari exiling
    // no nonland card) or it completed with no objects
    // (`SpellContext::forwarded_result_context` is `Some([])`, every card
    // exiled this way having left the game with a departed player before the
    // choice was made). Nothing can be cast from it, so the window offers
    // nothing rather than scanning the source's whole linked exile.
    if member_pool.is_empty()
        && (super::bound_result_is_empty(ability)
            || ability.parent_target_missing_reason
                == Some(crate::types::ability::ParentTargetMissingReason::ChooseFromZone))
    {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::FreeCastFromZones,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // A member pool has already consumed any player-target leg from its parent
    // resolution.  Freeze that residual form into the one policy carried by
    // this window so initial enumeration and every re-offer evaluate exactly
    // the same authority.
    let face_policy = if member_pool.is_empty() {
        face_policy
    } else {
        crate::types::ability::ResolutionCastFacePolicy::new(
            member_pool_filter(&face_policy.filter),
            face_policy.source_id,
            face_policy.controller,
            face_policy.constraint,
        )
        // CR 701.18b: residualizing the filter must not narrow a Play
        // instruction back to Cast.
        .with_play_mode(face_policy.play_mode)
    };

    let cast_request = free_cast_window_resolution_request(
        controller,
        count,
        max_total_mv,
        face_policy.clone(),
        zones.clone(),
        graveyard_replacement.clone(),
        enters_with_modifications.clone(),
        member_pool.clone(),
    );

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::FreeCastFromZones,
        source_id: ability.source_id,
        subject: None,
    });

    // CR 601.2 + CR 406.3 + CR 608.2c: the open consumes the window's single
    // offer decision, shared with the success and resume re-offers.
    // Exhaustion (`Some(0)`, the printed-zero case) closes here before
    // projecting any candidate, even over a hidden batch. Otherwise, with no
    // eligible candidate over a public pool, the window skips the pause
    // entirely and lets the continuation run; over a hidden batch it still
    // opens with zero candidates — skipping it would disclose that no
    // castable card exists — and the chooser's decline closes it. `None` is
    // the unbounded "any number of spells" form: its only bound is the
    // candidate list. The member pool only carries a batch when one was
    // forwarded, so a zone-scan window keeps the skip.
    let Some(candidates) = free_cast_window_offer(state, &member_pool, count, || {
        eligible_candidates(state, &zones, &member_pool, &cast_request)
    }) else {
        return Ok(());
    };

    state.set_waiting_for(WaitingFor::CastOffer {
        player: controller,
        kind: CastOfferKind::FreeCastWindow {
            candidates,
            remaining_casts: count,
            remaining_mv_budget: max_total_mv,
            face_policy,
            zones,
            graveyard_replacement,
            member_pool,
            enters_with_modifications,
        },
    });

    Ok(())
}

/// CR 601.2a + CR 202.3: Gather the cards in `zones` that `request` could cast
/// now. Its cleanup carries the window's remaining total mana value, which the
/// projection compares with the spell each face or form would be.
/// Shared by the resolver and the handler's re-offer loop so the candidate set
/// stays consistent across both entry points.
///
/// `member_pool`, when non-empty, is THIS resolution's concrete approved pool:
/// candidates are enumerated from those exact ids, rather than from a zone scan.
/// It originally served "exiled this way" batches, and also carries paired
/// opponent-graveyard targets into the same window. In the latter case the
/// player target has intentionally been consumed before this resolver runs, so
/// `TargetPlayer`/`Owned(TargetPlayer)` are not evaluated again; zone, type,
/// cast legality, and every unrelated filter property remain authoritative.
/// Empty retains Invoke Calamity's existing controller-zone enumeration.
/// `request` is the exact free resolution-cast transaction that will be used
/// for a chosen candidate. Its policy, cleanup, payment shape, and rider must
/// all survive the clone projection unchanged.
pub(in crate::game) fn eligible_candidates(
    state: &GameState,
    zones: &[Zone],
    member_pool: &[ObjectId],
    request: &crate::game::casting::ResolutionCastRequest,
) -> Vec<ObjectId> {
    let face_policy = &request.face_policy;
    let controller = face_policy.controller;
    let Some(player) = state.players.iter().find(|p| p.id == controller) else {
        return Vec::new();
    };
    // One immutable, layer-flushed baseline serves this entire enumeration.
    // Each card/face probe below derives its own projection, so neither a
    // rejected candidate nor a swapped face can contaminate a later candidate.
    let projection = crate::game::casting::ResolutionCastProjection::new(state);

    let mut candidates = Vec::new();
    let candidate_ids: Vec<ObjectId> = if member_pool.is_empty() {
        let mut ids = Vec::new();
        for &zone in zones {
            let zone_ids = match zone {
                Zone::Graveyard => state.graveyard_of(player.id),
                Zone::Hand => &player.hand,
                // CR 400.1 + CR 608.2g: Exile is a shared zone — the whole pile
                // is scanned and the `filter` (e.g. `ExiledBySource` +
                // `Not(InTrackedSet)`) narrows it to this resolution's linked set
                // regardless of who owns the exiled cards (Plargg and Nassari
                // exiles from EVERY player's library).
                Zone::Exile => &state.exile,
                // CR 601.2a: Other zones would need a parser/effect change, so an
                // unexpected zone contributes no candidates rather than silently
                // scanning the wrong pile.
                _ => continue,
            };
            ids.extend(zone_ids.iter().copied());
        }
        ids
    } else {
        member_pool.to_vec()
    };

    for id in candidate_ids {
        // CR 108.2 + CR 109.1: the pool is the CARDS in the named zones; the
        // CR 723.3c retained prepare copy in exile is not a card and is cast
        // only through its own CR 723.3c permission. CR 800.4a: a card left the
        // game with its owner, although its record stays in exile.
        if !state.objects.get(&id).is_some_and(|object| {
            zones.contains(&object.zone)
                && object.is_card_population_member()
                && crate::game::players::is_alive(state, object.owner)
        }) {
            continue;
        }
        // CR 601.2b-c + CR 608.2g: discover candidates by projecting each
        // spell face through the exact request that will be announced. A
        // policy-only front check would admit a spell with no legal targets or
        // erase a legal back-only spell before it could be elected.
        //
        // CR 701.18b: under a Play policy the window also offers a land — a
        // spell//land modal card's land face (`face_legality`, which equals the
        // spell-face legality under a Cast policy) or a land card played as a
        // land now (`resolution_land_front_admission`). A Cast policy admits
        // neither.
        let playable_land = projection.with_flushed_baseline(|baseline| {
            crate::game::casting::resolution_land_front_admission(
                baseline,
                face_policy.controller,
                id,
                face_policy,
            )
        });
        if !playable_land
            && projection
                .face_legality(face_policy.controller, id, request)
                .count()
                == 0
        {
            continue;
        }
        candidates.push(id);
    }
    candidates
}

/// CR 608.2g + CR 115.1a: A fixed member pool already proves which paired
/// player selected each object. Strip only that consumed player binding before
/// re-offering the exact ids; every type, zone, and cast-legality check remains.
fn member_pool_filter(filter: &TargetFilter) -> TargetFilter {
    use crate::types::ability::{ControllerRef, FilterProp};

    match filter {
        TargetFilter::Typed(tf) => {
            let mut tf = tf.clone();
            if tf.controller == Some(ControllerRef::TargetPlayer) {
                tf.controller = None;
            }
            tf.properties.retain(|prop| {
                !matches!(
                    prop,
                    FilterProp::Owned {
                        controller: ControllerRef::TargetPlayer
                    }
                )
            });
            TargetFilter::Typed(tf)
        }
        TargetFilter::And { filters } => TargetFilter::And {
            filters: filters.iter().map(member_pool_filter).collect(),
        },
        TargetFilter::Or { filters } => TargetFilter::Or {
            filters: filters.iter().map(member_pool_filter).collect(),
        },
        TargetFilter::Not { filter } => TargetFilter::Not {
            filter: Box::new(member_pool_filter(filter)),
        },
        TargetFilter::TrackedSetFiltered {
            id,
            filter,
            caused_by,
        } => TargetFilter::TrackedSetFiltered {
            id: *id,
            filter: Box::new(member_pool_filter(filter)),
            caused_by: *caused_by,
        },
        TargetFilter::ChosenDamageSource { filter } => TargetFilter::ChosenDamageSource {
            filter: filter
                .as_ref()
                .map(|filter| Box::new(member_pool_filter(filter))),
        },
        unchanged @ (TargetFilter::None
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
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::ChoiceResult
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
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
        | TargetFilter::AllPlayers) => unchanged.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        CastPermissionConstraint, Comparator, ControllerRef, FilterProp, QuantityExpr,
        SpellStackToGraveyardReplacement, ThisWayCause, TypeFilter, TypedFilter,
    };
    use crate::types::card::LayoutKind;
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;
    use crate::types::mana::{ManaCost, ManaCostShard};

    fn instant_sorcery_filter() -> TargetFilter {
        TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)),
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Sorcery)),
            ],
        }
    }

    fn test_face_policy(
        filter: TargetFilter,
        source_id: ObjectId,
        controller: PlayerId,
    ) -> crate::types::ability::ResolutionCastFacePolicy {
        crate::types::ability::ResolutionCastFacePolicy::new(filter, source_id, controller, None)
    }

    fn test_eligible_candidates(
        state: &GameState,
        zones: &[Zone],
        max_total_mv: Option<u32>,
        member_pool: &[ObjectId],
        face_policy: crate::types::ability::ResolutionCastFacePolicy,
    ) -> Vec<ObjectId> {
        // A pooled production window normalizes away its already-consumed
        // paired-player binding before it persists the request. Keep these
        // direct enumerator tests on that same serialized request shape.
        let face_policy = if member_pool.is_empty() {
            face_policy
        } else {
            crate::types::ability::ResolutionCastFacePolicy::new(
                member_pool_filter(&face_policy.filter),
                face_policy.source_id,
                face_policy.controller,
                face_policy.constraint,
            )
        };
        let request = free_cast_window_resolution_request(
            face_policy.controller,
            None,
            max_total_mv,
            face_policy,
            zones.to_vec(),
            None,
            Default::default(),
            member_pool.to_vec(),
        );
        eligible_candidates(state, zones, member_pool, &request)
    }

    fn add_card(
        state: &mut GameState,
        owner: PlayerId,
        zone: Zone,
        core: CoreType,
        mv: u32,
    ) -> ObjectId {
        // `create_object` already files the object into the correct zone vector
        // via `add_to_zone`; only the characteristics need setting here.
        let card_id = CardId(state.next_object_id);
        let id = create_object(state, card_id, owner, "Spell".to_string(), zone);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(core);
        obj.mana_cost = ManaCost::generic(mv);
        id
    }

    fn add_modal_spell_card(state: &mut GameState, front: CoreType, back: CoreType) -> ObjectId {
        let id = add_card(state, PlayerId(0), Zone::Graveyard, front, 1);
        let mut back_types = crate::types::card_type::CardType::default();
        back_types.core_types.push(back);
        state.objects.get_mut(&id).unwrap().back_face =
            Some(crate::game::game_object::BackFaceData {
                name: format!("Back face {id:?}"),
                card_types: back_types,
                mana_cost: ManaCost::generic(1),
                layout_kind: Some(LayoutKind::Modal),
                ..Default::default()
            });
        id
    }

    #[test]
    fn capped_resolution_window_trials_only_when_announcement_can_matter() {
        use crate::game::scenario::{GameScenario, P0};

        let mut scenario = GameScenario::new();
        let deduce = scenario
            .add_spell_to_exile(P0, "Deduce", true)
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Blue],
            })
            .from_oracle_text("Draw a card. Investigate. (Create a Clue token. It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")")
            .id();
        let stroke = scenario
            .add_spell_to_exile(P0, "Stroke of Genius", true)
            .with_mana_cost(ManaCost::Cost {
                generic: 2,
                shards: vec![ManaCostShard::X, ManaCostShard::Blue],
            })
            .from_oracle_text("Target player draws X cards.")
            .id();
        let runner = scenario.build();
        let policy = crate::types::ability::ResolutionCastFacePolicy::new(
            instant_sorcery_filter(),
            ObjectId(900),
            P0,
            Some(CastPermissionConstraint::ManaValue {
                comparator: Comparator::LE,
                value: QuantityExpr::Fixed { value: 3 },
            }),
        );

        // CR 107.3b: Stroke of Genius needs an announcement trial with X = 0.
        for (spell, trials) in [(deduce, 0), (stroke, 1)] {
            crate::game::casting::reset_resolution_cast_projection_measurements();
            assert_eq!(
                test_eligible_candidates(
                    runner.state(),
                    &[Zone::Exile],
                    None,
                    &[spell],
                    policy.clone()
                ),
                vec![spell]
            );
            assert_eq!(
                crate::game::casting::resolution_cast_projection_measurements().trial_casts,
                trials
            );
        }
    }

    fn dragonstorm_scapegoat_scenario(
        red_mana: usize,
        cadet_count: usize,
    ) -> (
        crate::game::scenario::GameScenario,
        ObjectId,
        ObjectId,
        ObjectId,
        ObjectId,
    ) {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            (0..red_mana)
                .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
                .collect(),
        );
        let sacrifice = scenario.add_creature(P0, "Eager Cadet", 1, 1).id();
        for _ in 1..cadet_count {
            scenario.add_creature(P0, "Eager Cadet", 1, 1);
        }
        let target = scenario.add_creature_from_oracle(
            P0,
            "Killian, Ink Duelist",
            2,
            2,
            "Lifelink\nMenace (This creature can't be blocked except by two or more creatures.)\nSpells you cast that target a creature cost {2} less to cast.",
        ).id();
        let hit = scenario
            .add_spell_to_library_top(P0, "Scapegoat", true)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 0,
            })
            .from_oracle_text(
                "As an additional cost to cast this spell, sacrifice a creature.\nReturn any number of target creatures you control to their owner's hand.",
            )
            .id();
        let storm = add_breaching_dragonstorm(&mut scenario);

        (scenario, storm, hit, target, sacrifice)
    }

    fn add_breaching_dragonstorm(scenario: &mut crate::game::scenario::GameScenario) -> ObjectId {
        use crate::game::scenario::P0;

        scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Breaching Dragonstorm",
                false,
                "When this enchantment enters, exile cards from the top of your library until you exile a nonland card. You may cast it without paying its mana cost if that spell's mana value is 8 or less. If you don't, put that card into your hand.\nWhen a Dragon you control enters, return this enchantment to its owner's hand.",
            )
            .as_enchantment()
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 4,
            })
            .id()
    }

    fn add_terror_of_the_peaks(
        scenario: &mut crate::game::scenario::GameScenario,
        controller: PlayerId,
    ) -> ObjectId {
        scenario.add_creature_from_oracle(
            controller,
            "Terror of the Peaks",
            5,
            4,
            "Flying\nSpells your opponents cast that target this creature cost an additional 3 life to cast.\nWhenever another creature you control enters, this creature deals damage equal to that creature's power to any target.",
        ).id()
    }

    fn dragonstorm_terror_trial_scenario() -> (crate::game::scenario::GameScenario, ObjectId) {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain).with_life(P0, 2);
        scenario.with_mana_pool(
            P0,
            (0..5)
                .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
                .collect(),
        );
        let fodder = scenario
            .add_creature(P0, "Nimble Mongoose", 1, 1)
            .from_oracle_text_with_keywords(
                &["Shroud"],
                "Shroud (This creature can't be the target of spells or abilities.)\nThreshold — This creature gets +2/+2 as long as there are seven or more cards in your graveyard.",
            )
            .id();
        (scenario, fodder)
    }

    #[test]
    fn dragonstorm_bone_splinters_keeps_untaxed_target_after_terror() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::scenario::{P0, P1};
        use crate::types::ability::TargetRef;
        use crate::types::actions::GameAction;

        let (mut scenario, fodder) = dragonstorm_terror_trial_scenario();
        let terror = add_terror_of_the_peaks(&mut scenario, P1);
        let cadet = scenario.add_creature(P1, "Eager Cadet", 1, 1).id();
        let hit = scenario
            .add_spell_to_library_top(P0, "Bone Splinters", false)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 0,
            })
            .from_oracle_text(
                "As an additional cost to cast this spell, sacrifice a creature.\nDestroy target creature.",
            )
            .id();
        let storm = add_breaching_dragonstorm(&mut scenario);
        let mut runner = scenario.build();
        runner.cast(storm).commit();
        reset_resolution_cast_projection_measurements();
        runner.advance_until_stack_empty();

        // CR 119.4 + CR 601.2f: the first target's life cost is unaffordable.
        assert_eq!(runner.state().objects[&hit].zone, Zone::Exile);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        let measurements = resolution_cast_projection_measurements();
        assert_eq!(measurements.trial_target_assignments, 2, "{measurements:?}");
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
        let WaitingFor::TargetSelection {
            player: P0,
            target_slots,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected Bone Splinters target selection");
        };
        assert_eq!(
            target_slots[0].legal_targets,
            [TargetRef::Object(terror), TargetRef::Object(cadet)]
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(cadet)),
            })
            .unwrap();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost { player: P0, .. }
        ));
        runner
            .act(GameAction::SelectCards {
                cards: vec![fodder],
            })
            .unwrap();
        assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
        runner.advance_until_stack_empty();

        let state = runner.state();
        assert_eq!(state.objects[&storm].zone, Zone::Battlefield);
        assert_eq!(state.objects[&terror].zone, Zone::Battlefield);
        for object in [cadet, fodder, hit] {
            assert_eq!(state.objects[&object].zone, Zone::Graveyard);
        }
        assert_eq!(runner.life(P0), 2);
        assert!(state.stack.is_empty());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    fn add_ruthless_disposal(scenario: &mut crate::game::scenario::GameScenario) -> ObjectId {
        use crate::game::scenario::P0;

        scenario
            .add_spell_to_library_top(P0, "Ruthless Disposal", false)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 4,
            })
            .from_oracle_text(
                "As an additional cost to cast this spell, discard a card and sacrifice a creature.\nTwo target creatures each get -13/-13 until end of turn.",
            )
            .id()
    }

    #[test]
    fn dragonstorm_ruthless_disposal_visits_each_unpayable_pair_once() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::scenario::{P0, P1};

        let (mut scenario, _) = dragonstorm_terror_trial_scenario();
        let discard = scenario.add_creature_to_hand(P0, "Eager Cadet", 1, 1).id();
        for _ in 0..8 {
            add_terror_of_the_peaks(&mut scenario, P1);
        }
        let hit = add_ruthless_disposal(&mut scenario);
        let storm = add_breaching_dragonstorm(&mut scenario);
        let mut runner = scenario.build();
        runner.cast(storm).commit();
        reset_resolution_cast_projection_measurements();
        runner.advance_until_stack_empty();

        let state = runner.state();
        assert_eq!(runner.battlefield_count(P1), 8);
        assert_eq!(state.objects[&storm].zone, Zone::Battlefield);
        assert_eq!(state.objects[&discard].zone, Zone::Hand);
        assert_eq!(state.objects[&hit].zone, Zone::Hand);
        assert_eq!(runner.life(P0), 2);
        assert!(state.stack.is_empty());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        let measurements = resolution_cast_projection_measurements();
        // Discard prevents sharing. Its fixed count does not read either
        // target, so replay one trial per unordered pair of Terrors.
        assert_eq!(
            measurements.visited_target_assignments, 28,
            "{measurements:?}"
        );
        assert_eq!(
            measurements.trial_target_assignments, 28,
            "{measurements:?}"
        );
    }

    #[test]
    fn dragonstorm_ruthless_disposal_finds_and_resolves_the_only_payable_pair() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::scenario::{P0, P1};
        use crate::types::ability::TargetRef;
        use crate::types::actions::GameAction;
        use crate::types::game_state::PayCostKind;

        let (mut scenario, fodder) = dragonstorm_terror_trial_scenario();
        let discard = scenario.add_creature_to_hand(P0, "Eager Cadet", 1, 1).id();
        let terrors: Vec<_> = (0..8)
            .map(|_| add_terror_of_the_peaks(&mut scenario, P1))
            .collect();
        let targets = [
            scenario.add_creature(P1, "Eager Cadet", 1, 1).id(),
            scenario.add_creature(P1, "Eager Cadet", 1, 1).id(),
        ];
        let hit = add_ruthless_disposal(&mut scenario);
        let storm = add_breaching_dragonstorm(&mut scenario);
        let mut runner = scenario.build();
        runner.cast(storm).commit();
        reset_resolution_cast_projection_measurements();
        runner.advance_until_stack_empty();

        assert_eq!(runner.state().objects[&hit].zone, Zone::Exile);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        let measurements = resolution_cast_projection_measurements();
        // CR 119.4: the caster cannot pay the life tax for any of the 44
        // pairs containing a Terror. The untaxed pair is visited last.
        assert_eq!(
            measurements.visited_target_assignments, 45,
            "{measurements:?}"
        );
        assert_eq!(
            measurements.trial_target_assignments, 45,
            "{measurements:?}"
        );
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
        for target in targets {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { player: P0, .. }
            ));
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                })
                .unwrap();
        }
        // CR 601.2h + CR 701.9b: select the sacrifice before committing
        // the forced discard. Only the sacrifice needs a prompt.
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::PayCost { player: P0, kind: PayCostKind::Sacrifice, choices, count: 1, .. }
                    if choices.contains(&fodder)
            ),
            "{:?}",
            runner.state().waiting_for
        );
        assert_eq!(runner.state().objects[&discard].zone, Zone::Hand);
        runner
            .act(GameAction::SelectCards {
                cards: vec![fodder],
            })
            .unwrap();
        assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
        assert_eq!(runner.state().objects[&discard].zone, Zone::Graveyard);
        runner.advance_until_stack_empty();

        let state = runner.state();
        assert_eq!(state.objects[&storm].zone, Zone::Battlefield);
        assert_eq!(runner.life(P0), 2);
        for terror in terrors {
            assert_eq!(state.objects[&terror].zone, Zone::Battlefield);
        }
        for object in targets.into_iter().chain([discard, fodder, hit]) {
            assert_eq!(state.objects[&object].zone, Zone::Graveyard);
        }
        assert!(state.stack.is_empty());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    #[test]
    fn dragonstorm_scapegoat_blocked_by_angel_before_target_trials() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::scenario::{P0, P1};

        let (mut scenario, storm, hit, _, _) = dragonstorm_scapegoat_scenario(5, 19);
        add_terror_of_the_peaks(&mut scenario, crate::game::scenario::P1);
        scenario.add_creature_from_oracle(
            P1,
            "Angel of Jubilation",
            3,
            3,
            "Flying\nOther nonblack creatures you control get +1/+1.\nPlayers can't pay life or sacrifice creatures to cast spells or activate abilities.",
        );
        let mut runner = scenario.build();
        assert_eq!(runner.battlefield_count(P0), 20);
        runner.cast(storm).commit();
        reset_resolution_cast_projection_measurements();
        runner.advance_until_stack_empty();

        let state = runner.state();
        assert_eq!(state.objects[&storm].zone, Zone::Battlefield);
        assert_eq!(state.objects[&hit].zone, Zone::Hand);
        assert!(state.stack.is_empty());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        let measurements = resolution_cast_projection_measurements();
        assert_eq!(
            measurements.visited_target_assignments, 0,
            "{measurements:?}"
        );
    }

    #[test]
    fn dragonstorm_scapegoat_offer_visits_only_zero_targets() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::scenario::P0;
        use crate::types::actions::GameAction;

        let (mut scenario, storm, hit, target, sacrifice) = dragonstorm_scapegoat_scenario(5, 19);
        add_terror_of_the_peaks(&mut scenario, crate::game::scenario::P1);
        let mut runner = scenario.build();
        assert_eq!(runner.battlefield_count(P0), 20);
        runner.cast(storm).commit();
        reset_resolution_cast_projection_measurements();
        runner.advance_until_stack_empty();

        assert_eq!(runner.state().objects[&storm].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&hit].zone, Zone::Exile);
        assert!(runner.state().players[0].mana_pool.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        let measurements = resolution_cast_projection_measurements();
        assert_eq!(
            measurements.visited_target_assignments, 1,
            "{measurements:?}"
        );
        assert_eq!(measurements.trial_target_assignments, 1, "{measurements:?}");

        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ));
        runner
            .act(GameAction::SelectTargets { targets: vec![] })
            .unwrap();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost { player: P0, .. }
        ));
        runner
            .act(GameAction::SelectCards {
                cards: vec![sacrifice],
            })
            .unwrap();
        assert_eq!(runner.state().objects[&sacrifice].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&hit].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&target].zone, Zone::Battlefield);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }

    #[test]
    fn dragonstorm_rejects_unpayable_scapegoat_without_visiting_target_assignments() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::scenario::P0;

        let (mut scenario, storm, hit, _, _) = dragonstorm_scapegoat_scenario(5, 19);
        let trinisphere = scenario
            .add_artifact_from_oracle(
                P0,
                "Trinisphere",
                "As long as this artifact is untapped, each spell that would cost less than three mana to cast costs three mana to cast. (Additional mana in the cost may be paid with any color of mana or colorless mana. For example, a spell that would cost {1}{B} to cast costs {2}{B} to cast instead.)",
            )
            .id();
        let mut runner = scenario.build();
        runner.cast(storm).commit();
        reset_resolution_cast_projection_measurements();
        runner.advance_until_stack_empty();

        let state = runner.state();
        assert_eq!(state.objects[&storm].zone, Zone::Battlefield);
        assert!(!state.objects[&trinisphere].tapped);
        assert!(state.players[0].mana_pool.is_empty());
        assert_eq!(state.objects[&hit].zone, Zone::Hand);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        let measurements = resolution_cast_projection_measurements();
        assert!(measurements.trial_casts > 0, "{measurements:?}");
        assert_eq!(measurements.trial_target_assignments, 0, "{measurements:?}");
    }

    #[test]
    fn dragonstorm_bounds_unpayable_water_whip_with_twenty_targets() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            (0..5)
                .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
                .collect(),
        );
        for _ in 0..20 {
            scenario.add_creature(P1, "Eager Cadet", 1, 1);
        }
        // Kasmina keeps the mana obligation target-sensitive so the test
        // exercises the walk even when the stable-cost precheck is available.
        scenario.add_planeswalker_from_oracle(
            P1,
            "Kasmina, Enigmatic Mentor",
            "Kasmina",
            5,
            "Spells your opponents cast that target a creature or planeswalker you control cost {2} more to cast.\n[−2]: Create a 2/2 blue Wizard creature token. Draw a card, then discard a card.",
        );
        let whip = scenario
            .add_spell_to_library_top(P0, "Water Whip", false)
            .with_mana_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Blue; 2],
            })
            .from_oracle_text("As an additional cost to cast this spell, waterbend {5}. (While paying a waterbend cost, you can tap your artifacts and creatures to help. Each one pays for {1}.)\nReturn up to two target creatures to their owners' hands. Draw two cards.")
            .id();
        let storm = add_breaching_dragonstorm(&mut scenario);
        let mut runner = scenario.build();
        runner.cast(storm).commit();
        reset_resolution_cast_projection_measurements();
        runner.advance_until_stack_empty();

        let state = runner.state();
        assert_eq!(runner.battlefield_count(P1), 21);
        assert_eq!(state.objects[&storm].zone, Zone::Battlefield);
        assert_eq!(state.objects[&whip].zone, Zone::Hand);
        assert!(state.players[0].mana_pool.is_empty());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        let measurements = resolution_cast_projection_measurements();
        assert!(measurements.trial_casts > 0, "{measurements:?}");
        assert!(
            (1..=3).contains(&measurements.visited_target_assignments),
            "{measurements:?}"
        );
        assert!(
            (1..=2).contains(&measurements.trial_target_assignments),
            "{measurements:?}"
        );
    }

    #[test]
    fn dragonstorm_groups_scapegoat_targets_with_terror_and_trinisphere() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::functioning_abilities::static_kind_present;
        use crate::game::scenario::P1;
        use crate::types::statics::StaticModeKind;

        let (mut scenario, storm, hit, _, _) = dragonstorm_scapegoat_scenario(5, 19);
        add_terror_of_the_peaks(&mut scenario, P1);
        scenario.add_artifact_from_oracle(
            P1,
            "Trinisphere",
            "As long as this artifact is untapped, each spell that would cost less than three mana to cast costs three mana to cast. (Additional mana in the cost may be paid with any color of mana or colorless mana. For example, a spell that would cost {1}{B} to cast costs {2}{B} to cast instead.)",
        );
        let mut runner = scenario.build();
        runner.cast(storm).commit();
        reset_resolution_cast_projection_measurements();
        runner.advance_until_stack_empty();

        let state = runner.state();
        assert!(static_kind_present(
            state,
            StaticModeKind::ImposeAdditionalCost
        ));
        assert_eq!(state.objects[&hit].zone, Zone::Hand);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        let measurements = resolution_cast_projection_measurements();
        // The 20 eligible creatures have one signature. Scapegoat can't
        // target the opponent's Terror of the Peaks.
        assert!(
            (1..=21).contains(&measurements.visited_target_assignments),
            "{measurements:?}"
        );
    }

    #[test]
    fn dragonstorm_scapegoat_groups_terrors_that_cannot_tax_the_caster() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::functioning_abilities::static_kind_present;
        use crate::game::scenario::{P0, P1};
        use crate::types::statics::StaticModeKind;

        let (mut scenario, storm, hit, _, _) = dragonstorm_scapegoat_scenario(5, 1);
        for _ in 0..4 {
            add_terror_of_the_peaks(&mut scenario, P0);
        }
        scenario.add_artifact_from_oracle(
            P1,
            "Trinisphere",
            "As long as this artifact is untapped, each spell that would cost less than three mana to cast costs three mana to cast. (Additional mana in the cost may be paid with any color of mana or colorless mana. For example, a spell that would cost {1}{B} to cast costs {2}{B} to cast instead.)",
        );
        let mut runner = scenario.build();
        runner.cast(storm).commit();
        reset_resolution_cast_projection_measurements();
        runner.advance_until_stack_empty();

        let state = runner.state();
        assert!(static_kind_present(
            state,
            StaticModeKind::ImposeAdditionalCost
        ));
        assert_eq!(state.players[0].mana_pool.total(), 0);
        assert_eq!(runner.battlefield_count(P0), 7);
        assert_eq!(state.objects[&storm].zone, Zone::Battlefield);
        assert_eq!(state.objects[&hit].zone, Zone::Hand);
        assert!(state.stack.is_empty());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        let measurements = resolution_cast_projection_measurements();
        assert!(
            (1..=7).contains(&measurements.visited_target_assignments),
            "{measurements:?}"
        );
    }

    #[test]
    fn dragonstorm_bounds_scapegoat_cost_after_sphere_taxes_and_killian_discount() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::scenario::{P0, P1};
        use crate::types::ability::TargetRef;
        use crate::types::actions::GameAction;

        for remaining_mana in [0, 1] {
            let (mut scenario, storm, hit, target, sacrifice) =
                dragonstorm_scapegoat_scenario(8 + remaining_mana, 19);
            for _ in 0..3 {
                scenario.add_artifact_from_oracle(
                    P1,
                    "Sphere of Resistance",
                    "Spells cost {1} more to cast.",
                );
            }

            let mut runner = scenario.build();
            runner.cast(storm).commit();
            reset_resolution_cast_projection_measurements();
            runner.advance_until_stack_empty();

            assert_eq!(runner.state().objects[&storm].zone, Zone::Battlefield);
            assert_eq!(runner.state().players[0].mana_pool.total(), remaining_mana);
            let measurements = resolution_cast_projection_measurements();
            assert!(measurements.trial_casts > 0, "{measurements:?}");
            if remaining_mana == 0 {
                assert_eq!(runner.state().objects[&hit].zone, Zone::Hand);
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { .. }
                ));
                assert_eq!(measurements.trial_target_assignments, 0, "{measurements:?}");
                continue;
            }

            assert_eq!(measurements.trial_target_assignments, 2, "{measurements:?}");
            assert_eq!(runner.state().objects[&hit].zone, Zone::Exile);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ));
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .expect("accept the Dragonstorm offer");
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { player: P0, .. }
            ));
            runner
                .act(GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(target)],
                })
                .expect("target Killian with Scapegoat");
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::PayCost { player: P0, .. }
            ));
            runner
                .act(GameAction::SelectCards {
                    cards: vec![sacrifice],
                })
                .expect("sacrifice another creature");
            if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pay the remaining generic mana from the pool");
            }
            assert_eq!(runner.state().objects[&sacrifice].zone, Zone::Graveyard);
            assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
            assert!(runner.state().players[0].mana_pool.is_empty());
            runner.advance_until_stack_empty();
            assert_eq!(runner.state().objects[&target].zone, Zone::Hand);
        }
    }

    #[test]
    fn dragonstorm_offers_fumarole_only_if_kasminas_target_tax_is_payable() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::ability::TargetRef;
        use crate::types::actions::GameAction;
        use crate::types::mana::{ManaColor, ManaType, ManaUnit};
        use crate::types::phase::Phase;

        for remaining_mana in [0, 2] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain).with_life(P0, 20);
            scenario.with_mana_pool(
                P0,
                (0..5 + remaining_mana)
                    .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
                    .collect(),
            );
            scenario.add_planeswalker_from_oracle(
                P1,
                "Kasmina, Enigmatic Mentor",
                "Kasmina",
                5,
                "Spells your opponents cast that target a creature or planeswalker you control cost {2} more to cast.\n[−2]: Create a 2/2 blue Wizard creature token. Draw a card, then discard a card.",
            );
            let wizards: Vec<_> = (0..2)
                .map(|_| {
                    scenario
                        .add_creature(P1, "Wizard", 2, 2)
                        .with_subtypes(vec!["Wizard"])
                        .with_color(vec![ManaColor::Blue])
                        .id()
                })
                .collect();
            let lands: Vec<_> = (0..33)
                .map(|_| scenario.add_basic_land(P1, ManaColor::Blue))
                .collect();
            let hit = scenario
                .add_spell_to_library_top(P0, "Fumarole", false)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Black, ManaCostShard::Red],
                    generic: 3,
                })
                .from_oracle_text("As an additional cost to cast this spell, pay 3 life.\nDestroy target creature and target land.")
                .id();
            let storm = scenario
                .add_spell_to_hand_from_oracle(
                    P0,
                    "Breaching Dragonstorm",
                    false,
                    "When this enchantment enters, exile cards from the top of your library until you exile a nonland card. You may cast it without paying its mana cost if that spell's mana value is 8 or less. If you don't, put that card into your hand.\nWhen a Dragon you control enters, return this enchantment to its owner's hand.",
                )
                .as_enchantment()
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Red],
                    generic: 4,
                })
                .id();
            let mut runner = scenario.build();
            for wizard in &wizards {
                runner.state_mut().objects.get_mut(wizard).unwrap().is_token = true;
            }
            runner.cast(storm).commit();
            reset_resolution_cast_projection_measurements();
            runner.advance_until_stack_empty();

            assert_eq!(runner.state().objects[&storm].zone, Zone::Battlefield);
            assert_eq!(runner.state().players[0].mana_pool.total(), remaining_mana);
            let measurements = resolution_cast_projection_measurements();
            assert!(measurements.trial_casts > 0, "{measurements:?}");
            assert_eq!(measurements.trial_target_assignments, 1, "{measurements:?}");
            if remaining_mana == 0 {
                assert_eq!(runner.state().objects[&hit].zone, Zone::Hand);
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { .. }
                ));
                assert_eq!(runner.life(P0), 20);
                continue;
            }

            assert_eq!(runner.state().objects[&hit].zone, Zone::Exile);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ));
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .expect("accept the Dragonstorm offer");
            for target in [wizards[0], lands[0]] {
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::TargetSelection { player: P0, .. }
                ));
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(target)),
                    })
                    .expect("announce a Fumarole target");
            }
            if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pay Kasmina's tax from the mana pool");
            }
            assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
            assert_eq!(runner.life(P0), 17);
            assert!(runner.state().players[0].mana_pool.is_empty());
            runner.advance_until_stack_empty();
            assert_eq!(runner.state().objects[&hit].zone, Zone::Graveyard);
            assert_eq!(runner.state().objects[&lands[0]].zone, Zone::Graveyard);
            assert_ne!(
                runner
                    .state()
                    .objects
                    .get(&wizards[0])
                    .map(|wizard| wizard.zone),
                Some(Zone::Battlefield)
            );
            assert_eq!(runner.state().objects[&wizards[1]].zone, Zone::Battlefield);
        }
    }

    #[test]
    fn discover_fumarole_can_use_an_untaxed_target_after_a_taxed_one() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::ability::TargetRef;
        use crate::types::actions::{CastChoice, GameAction};
        use crate::types::game_state::CastOfferKind;
        use crate::types::mana::{ManaColor, ManaType, ManaUnit};
        use crate::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain).with_life(P0, 20);
        scenario.with_mana_pool(
            P0,
            (0..6)
                .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
                .collect(),
        );
        // Kasmina has already used her loyalty ability to create the Wizard.
        scenario.add_planeswalker_from_oracle(
            P1,
            "Kasmina, Enigmatic Mentor",
            "Kasmina",
            3,
            "Spells your opponents cast that target a creature or planeswalker you control cost {2} more to cast.\n[−2]: Create a 2/2 blue Wizard creature token. Draw a card, then discard a card.",
        );
        let wizard = scenario
            .add_creature(P1, "Wizard", 2, 2)
            .with_subtypes(vec!["Wizard"])
            .with_color(vec![ManaColor::Blue])
            .id();
        let land = scenario.add_basic_land(P1, ManaColor::Blue);
        let carnosaur = scenario
            .add_creature_to_hand_from_oracle(
                P0,
                "Trumpeting Carnosaur",
                7,
                6,
                "Trample\nWhen this creature enters, discover 5.\n{2}{R}, Discard this card: It deals 3 damage to target creature or planeswalker.",
            )
            .with_subtypes(vec!["Dinosaur"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red; 2],
                generic: 4,
            })
            .id();
        let hit = scenario
            .add_spell_to_library_top(P0, "Fumarole", false)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black, ManaCostShard::Red],
                generic: 3,
            })
            .from_oracle_text("As an additional cost to cast this spell, pay 3 life.\nDestroy target creature and target land.")
            .id();
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&wizard)
            .unwrap()
            .is_token = true;
        runner.cast(carnosaur).commit();
        runner.advance_until_stack_empty();

        assert!(runner.state().players[0].mana_pool.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                player: P0,
                kind: CastOfferKind::Discover { hit_card, source_id, discover_value: 5, .. },
            } if hit_card == hit && source_id == carnosaur
        ));
        runner
            .act(GameAction::DiscoverChoice {
                choice: CastChoice::Cast,
            })
            .unwrap();

        let WaitingFor::TargetSelection {
            player: P0,
            target_slots,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "Discover must let Fumarole announce targets: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(
            target_slots[0].legal_targets,
            [TargetRef::Object(wizard), TargetRef::Object(carnosaur)],
        );
        for target in [carnosaur, land] {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { player: P0, .. }
            ));
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                })
                .unwrap();
        }
        assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
        assert_eq!(runner.life(P0), 17);
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&hit].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&carnosaur].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&land].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&wizard].zone, Zone::Battlefield);
        assert!(runner.state().players[0].mana_pool.is_empty());
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }

    fn add_targeted_aura_card(state: &mut GameState, zone: Zone) -> ObjectId {
        let id = add_card(state, PlayerId(0), zone, CoreType::Enchantment, 1);
        let object = state.objects.get_mut(&id).unwrap();
        object.card_types.subtypes.push("Aura".to_string());
        object
            .keywords
            .push(crate::types::keywords::Keyword::Enchant(
                TargetFilter::Typed(TypedFilter::creature()),
            ));
        object.base_card_types = object.card_types.clone();
        object.base_keywords = object.keywords.clone();
        object.base_mana_cost = object.mana_cost.clone();
        id
    }

    fn add_targeted_modal_aura_card(state: &mut GameState, zone: Zone) -> ObjectId {
        let id = add_targeted_aura_card(state, zone);
        let mut back_types = crate::types::card_type::CardType::default();
        back_types.core_types.push(CoreType::Enchantment);
        back_types.subtypes.push("Aura".to_string());
        state.objects.get_mut(&id).unwrap().back_face =
            Some(crate::game::game_object::BackFaceData {
                name: format!("Targeted Aura Back {id:?}"),
                card_types: back_types,
                mana_cost: ManaCost::generic(1),
                keywords: vec![crate::types::keywords::Keyword::Enchant(
                    TargetFilter::Typed(TypedFilter::creature()),
                )],
                layout_kind: Some(LayoutKind::Modal),
                ..Default::default()
            });
        id
    }

    fn add_target_creature(state: &mut GameState) -> ObjectId {
        let id = add_card(state, PlayerId(1), Zone::Battlefield, CoreType::Creature, 1);
        let object = state.objects.get_mut(&id).unwrap();
        object.base_card_types = object.card_types.clone();
        id
    }

    /// CR 108.2 + CR 109.1 + CR 723.3c: a free-cast window over exile offers
    /// the CARDS in exile. A non-card copy of a card (the CR 723.3c retained
    /// prepare copy's shape: `is_copy`, not a token, an Instant owned by P0) is
    /// not offered — it is cast only through its own CR 723.3c permission —
    /// while a real Instant card of the same shape is.
    #[test]
    fn exile_card_population_free_cast_pool_offers_only_cards() {
        let mut state = GameState::new_two_player(1);
        let card = add_card(&mut state, PlayerId(0), Zone::Exile, CoreType::Instant, 0);
        let copy = add_card(&mut state, PlayerId(0), Zone::Exile, CoreType::Instant, 0);
        state.objects.get_mut(&copy).unwrap().is_copy = true;
        assert!(state.exile.contains(&copy));
        assert!(!state.objects[&copy].is_represented_by_a_card());

        let candidates = test_eligible_candidates(
            &state,
            &[Zone::Exile],
            None,
            &[],
            test_face_policy(
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)),
                ObjectId(900),
                PlayerId(0),
            ),
        );
        assert_eq!(candidates, vec![card], "the copy {copy:?} is not offered");
    }

    #[test]
    fn candidate_projections_isolate_rejected_and_face_swapped_siblings() {
        let mut state = GameState::new_two_player(1);
        let rejected = add_card(
            &mut state,
            PlayerId(0),
            Zone::Graveyard,
            CoreType::Creature,
            1,
        );
        let back_only = add_modal_spell_card(&mut state, CoreType::Sorcery, CoreType::Instant);
        let later = add_card(
            &mut state,
            PlayerId(0),
            Zone::Graveyard,
            CoreType::Instant,
            1,
        );

        let candidates = test_eligible_candidates(
            &state,
            &[Zone::Graveyard],
            None,
            &[],
            test_face_policy(
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)),
                ObjectId(900),
                PlayerId(0),
            ),
        );

        assert_eq!(candidates, vec![back_only, later]);
        assert_eq!(
            state.objects[&back_only].name, "Spell",
            "the back-face probe must not swap the authoritative candidate"
        );
        assert!(
            !state.objects[&back_only].modal_back_face,
            "the next candidate must not inherit the prior face projection"
        );
        assert_eq!(state.objects[&rejected].name, "Spell");
        assert_eq!(state.objects[&later].name, "Spell");
    }

    /// The shared free-cast traversal flushes one baseline for the whole pool;
    /// target-bearing one- and two-face candidates still receive distinct
    /// candidate and elected-face projections. The target helper fallback must
    /// not clone and flush once again for each face.
    #[test]
    fn targeted_candidate_projection_uses_one_baseline_without_target_fallback() {
        for (face_count, make_card) in [
            (
                1_u32,
                add_targeted_aura_card as fn(&mut GameState, Zone) -> ObjectId,
            ),
            (2_u32, add_targeted_modal_aura_card),
        ] {
            for candidate_count in [1_u32, 3] {
                let mut state = GameState::new_two_player(1);
                let _target = add_target_creature(&mut state);
                let expected: Vec<_> = (0..candidate_count)
                    .map(|_| make_card(&mut state, Zone::Graveyard))
                    .collect();
                let original_state = serde_json::to_value(&state).unwrap();

                crate::game::casting::reset_resolution_cast_projection_measurements();
                let candidates = test_eligible_candidates(
                    &state,
                    &[Zone::Graveyard],
                    None,
                    &[],
                    test_face_policy(
                        TargetFilter::Typed(TypedFilter::new(TypeFilter::Enchantment)),
                        ObjectId(900),
                        PlayerId(0),
                    ),
                );
                let measurements = crate::game::casting::resolution_cast_projection_measurements();

                assert_eq!(candidates, expected, "all targeted faces stay eligible");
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

    #[test]
    fn member_pool_filter_recurses_through_its_two_direct_nested_carriers() {
        let consumed_binding = TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Instant)
                .controller(ControllerRef::TargetPlayer)
                .properties(vec![
                    FilterProp::Owned {
                        controller: ControllerRef::TargetPlayer,
                    },
                    FilterProp::InZone {
                        zone: Zone::Graveyard,
                    },
                ]),
        );
        let retained = TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant).properties(vec![
            FilterProp::InZone {
                zone: Zone::Graveyard,
            },
        ]));
        let filtered = TargetFilter::And {
            filters: vec![
                TargetFilter::TrackedSetFiltered {
                    id: crate::types::identifiers::TrackedSetId(44),
                    filter: Box::new(consumed_binding.clone()),
                    caused_by: Some(ThisWayCause::Exiled),
                },
                TargetFilter::ChosenDamageSource {
                    filter: Some(Box::new(TargetFilter::Not {
                        filter: Box::new(consumed_binding),
                    })),
                },
                TargetFilter::ChosenDamageSource { filter: None },
            ],
        };

        assert_eq!(
            member_pool_filter(&filtered),
            TargetFilter::And {
                filters: vec![
                    TargetFilter::TrackedSetFiltered {
                        id: crate::types::identifiers::TrackedSetId(44),
                        filter: Box::new(retained.clone()),
                        caused_by: Some(ThisWayCause::Exiled),
                    },
                    TargetFilter::ChosenDamageSource {
                        filter: Some(Box::new(TargetFilter::Not {
                            filter: Box::new(retained),
                        })),
                    },
                    TargetFilter::ChosenDamageSource { filter: None },
                ],
            },
            "only the already-consumed TargetPlayer binding is removed inside the direct carriers"
        );
    }

    /// CR 601.2a: Candidates are gathered from BOTH the graveyard and the hand,
    /// restricted to the instant/sorcery filter (a creature in either zone is
    /// excluded).
    #[test]
    fn gathers_instant_sorcery_from_graveyard_and_hand() {
        let mut state = GameState::new_two_player(1);
        let gy_instant = add_card(
            &mut state,
            PlayerId(0),
            Zone::Graveyard,
            CoreType::Instant,
            2,
        );
        let hand_sorcery = add_card(&mut state, PlayerId(0), Zone::Hand, CoreType::Sorcery, 3);
        let _gy_creature = add_card(
            &mut state,
            PlayerId(0),
            Zone::Graveyard,
            CoreType::Creature,
            1,
        );

        let candidates = test_eligible_candidates(
            &state,
            &[Zone::Graveyard, Zone::Hand],
            None,
            &[],
            test_face_policy(instant_sorcery_filter(), ObjectId(0), PlayerId(0)),
        );
        assert!(candidates.contains(&gy_instant));
        assert!(candidates.contains(&hand_sorcery));
        assert_eq!(
            candidates.len(),
            2,
            "creature must be excluded by the filter"
        );
    }

    /// CR 202.3: A candidate whose mana value exceeds the remaining budget is
    /// excluded; one within budget is kept.
    #[test]
    fn mv_budget_excludes_over_budget_candidates() {
        let mut state = GameState::new_two_player(1);
        let cheap = add_card(
            &mut state,
            PlayerId(0),
            Zone::Graveyard,
            CoreType::Instant,
            4,
        );
        let _expensive = add_card(&mut state, PlayerId(0), Zone::Hand, CoreType::Sorcery, 7);

        let candidates = test_eligible_candidates(
            &state,
            &[Zone::Graveyard, Zone::Hand],
            Some(6),
            &[],
            test_face_policy(instant_sorcery_filter(), ObjectId(0), PlayerId(0)),
        );
        assert_eq!(candidates, vec![cheap]);
    }

    /// CR 601.2a: The window only sees the controller's own cards — an
    /// opponent's graveyard instant is never a candidate.
    #[test]
    fn opponent_cards_are_not_candidates() {
        let mut state = GameState::new_two_player(1);
        let _opp = add_card(
            &mut state,
            PlayerId(1),
            Zone::Graveyard,
            CoreType::Instant,
            1,
        );
        let mine = add_card(
            &mut state,
            PlayerId(0),
            Zone::Graveyard,
            CoreType::Instant,
            1,
        );

        let candidates = test_eligible_candidates(
            &state,
            &[Zone::Graveyard, Zone::Hand],
            None,
            &[],
            test_face_policy(instant_sorcery_filter(), ObjectId(0), PlayerId(0)),
        );
        assert_eq!(candidates, vec![mine]);
    }

    /// CR 608.2g + CR 115.1a: A nonempty member pool is the enumeration
    /// authority. It preserves exactly the paired opponent-graveyard targets,
    /// skips their consumed TargetPlayer/Owned binding even below the linked
    /// `TrackedSetFiltered` carrier, and never substitutes another matching
    /// card from either graveyard on the initial offer or a re-offer after one
    /// pool member becomes illegal.
    #[test]
    fn member_pool_keeps_exact_opponent_graveyard_targets_without_substitutes() {
        use crate::types::ability::{ControllerRef, FilterProp};
        use crate::types::FormatConfig;

        let mut state = GameState::new(FormatConfig::standard(), 3, 1);
        let selected_p1 = add_card(
            &mut state,
            PlayerId(1),
            Zone::Graveyard,
            CoreType::Instant,
            1,
        );
        let selected_p2 = add_card(
            &mut state,
            PlayerId(2),
            Zone::Graveyard,
            CoreType::Sorcery,
            1,
        );
        let _p1_extra = add_card(
            &mut state,
            PlayerId(1),
            Zone::Graveyard,
            CoreType::Instant,
            1,
        );
        let _p2_extra = add_card(
            &mut state,
            PlayerId(2),
            Zone::Graveyard,
            CoreType::Sorcery,
            1,
        );
        let tracked_set = crate::types::identifiers::TrackedSetId(71);
        state.tracked_object_sets.insert(
            tracked_set,
            vec![selected_p1, selected_p2, _p1_extra, _p2_extra],
        );
        let filter = TargetFilter::TrackedSetFiltered {
            id: tracked_set,
            filter: Box::new(TargetFilter::Typed(
                TypedFilter::new(TypeFilter::AnyOf(vec![
                    TypeFilter::Instant,
                    TypeFilter::Sorcery,
                ]))
                .controller(ControllerRef::TargetPlayer)
                .properties(vec![
                    FilterProp::Owned {
                        controller: ControllerRef::TargetPlayer,
                    },
                    FilterProp::InZone {
                        zone: Zone::Graveyard,
                    },
                ]),
            )),
            caused_by: None,
        };

        let pool = [selected_p1, selected_p2];
        let face_policy = test_face_policy(filter.clone(), ObjectId(900), PlayerId(0));
        let candidates =
            test_eligible_candidates(&state, &[Zone::Graveyard], None, &pool, face_policy.clone());
        assert_eq!(
            candidates,
            vec![selected_p1, selected_p2],
            "the type filter still applies, but only the approved paired targets may be offered"
        );

        state.objects.get_mut(&selected_p1).unwrap().zone = Zone::Exile;
        let reoffered =
            test_eligible_candidates(&state, &[Zone::Graveyard], None, &pool, face_policy);
        assert!(
            reoffered == vec![selected_p2],
            "an illegal selected target must disappear rather than be replaced by a graveyard extra"
        );
    }

    /// Invoke Calamity has no fixed pool, so its established own-zone scan must
    /// remain the authority rather than attempting paired-target semantics.
    #[test]
    fn empty_member_pool_retains_invoke_calamity_controller_zone_scan() {
        let mut state = GameState::new_two_player(1);
        let mine = add_card(
            &mut state,
            PlayerId(0),
            Zone::Graveyard,
            CoreType::Instant,
            1,
        );
        let _opponent = add_card(
            &mut state,
            PlayerId(1),
            Zone::Graveyard,
            CoreType::Instant,
            1,
        );
        assert_eq!(
            test_eligible_candidates(
                &state,
                &[Zone::Graveyard],
                None,
                &[],
                test_face_policy(instant_sorcery_filter(), ObjectId(900), PlayerId(0)),
            ),
            vec![mine],
            "empty pool preserves Invoke Calamity's controller-graveyard scan"
        );
    }

    /// CR 608.2g: An empty candidate set sets no pause and emits EffectResolved,
    /// so the continuation (Exile ~) runs immediately.
    #[test]
    fn no_candidates_skips_the_pause() {
        let mut state = GameState::new_two_player(1);
        let source = create_object(
            &mut state,
            CardId(9000),
            PlayerId(0),
            "Invoke Calamity".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::FreeCastFromZones {
                count: Some(2),
                max_total_mv: Some(6),
                filter: instant_sorcery_filter(),
                zones: vec![Zone::Graveyard, Zone::Hand],
                graveyard_replacement: Some(SpellStackToGraveyardReplacement::Exile),
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(
            !matches!(
                state.waiting_for,
                WaitingFor::CastOffer {
                    kind: CastOfferKind::FreeCastWindow { .. },
                    ..
                }
            ),
            "no candidates must not open a window"
        );
    }

    /// CR 608.2g + CR 601.2: With eligible candidates, the resolver opens the
    /// free-cast window carrying the count, budget, candidate set, and exile
    /// rider.
    #[test]
    fn opens_window_with_candidates() {
        let mut state = GameState::new_two_player(1);
        let source = create_object(
            &mut state,
            CardId(9000),
            PlayerId(0),
            "Invoke Calamity".to_string(),
            Zone::Stack,
        );
        let instant = add_card(
            &mut state,
            PlayerId(0),
            Zone::Graveyard,
            CoreType::Instant,
            2,
        );
        let ability = ResolvedAbility::new(
            Effect::FreeCastFromZones {
                count: Some(2),
                max_total_mv: Some(6),
                filter: instant_sorcery_filter(),
                zones: vec![Zone::Graveyard, Zone::Hand],
                graveyard_replacement: Some(SpellStackToGraveyardReplacement::Exile),
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                player,
                kind:
                    CastOfferKind::FreeCastWindow {
                        candidates,
                        remaining_casts,
                        remaining_mv_budget,
                        graveyard_replacement,
                        ..
                    },
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(candidates, &vec![instant]);
                assert_eq!(*remaining_casts, Some(2));
                assert_eq!(*remaining_mv_budget, Some(6));
                assert_eq!(
                    graveyard_replacement.as_ref(),
                    Some(&SpellStackToGraveyardReplacement::Exile)
                );
            }
            other => panic!("expected FreeCastWindow, got {other:?}"),
        }
    }

    /// CR 608.2c + CR 611.2a: a `CastFromZone` conversion's gains-modifications
    /// rider is carried by the window request into the serialized pause state,
    /// so the accept and every re-offer can hand it to each cast of the
    /// window. Reverting the pause-state pass-through opens the window with an
    /// empty rider.
    #[test]
    fn window_request_threads_the_gains_rider_into_the_pause_state() {
        use crate::types::ability::ContinuousModification;
        use crate::types::keywords::Keyword;

        let mut state = GameState::new_two_player(1);
        let source = create_object(
            &mut state,
            CardId(9000),
            PlayerId(0),
            "Rider Window Source".to_string(),
            Zone::Stack,
        );
        let instant = add_card(
            &mut state,
            PlayerId(0),
            Zone::Graveyard,
            CoreType::Instant,
            2,
        );
        let ability = ResolvedAbility::new(
            Effect::FreeCastFromZones {
                count: Some(1),
                max_total_mv: None,
                filter: instant_sorcery_filter(),
                zones: vec![Zone::Graveyard],
                graveyard_replacement: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let rider = crate::types::ability::PendingEntersModifications {
            modifications: vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Haste,
            }],
            cast_filter: None,
            duration: None,
        };
        let mut events = Vec::new();
        resolve_with_face_policy(
            &mut state,
            &ability,
            FreeCastWindowRequest {
                count: Some(1),
                max_total_mv: None,
                zones: vec![Zone::Graveyard],
                graveyard_replacement: None,
                enters_with_modifications: rider.clone(),
                face_policy: test_face_policy(instant_sorcery_filter(), source, PlayerId(0)),
            },
            &mut events,
        )
        .unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    CastOfferKind::FreeCastWindow {
                        candidates,
                        enters_with_modifications,
                        ..
                    },
                ..
            } => {
                assert_eq!(candidates, &vec![instant], "reach guard: the window opened");
                assert_eq!(
                    enters_with_modifications, &rider,
                    "the request's rider must reach the serialized pause state"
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
    }

    /// F1 (round 9): THE offer decision — one verdict for the entry open and
    /// both re-offers. Cast-count exhaustion closes even over a hidden batch;
    /// otherwise an empty pool opens only while a member hides face down.
    #[test]
    fn one_offer_decision_closes_on_exhaustion_and_public_empties() {
        let mut state = GameState::new_two_player(1);
        let hidden = add_card(&mut state, PlayerId(0), Zone::Exile, CoreType::Instant, 1);
        state.objects.get_mut(&hidden).unwrap().face_down = true;
        let public = add_card(&mut state, PlayerId(0), Zone::Exile, CoreType::Instant, 1);
        let hidden_pool = vec![hidden];
        let public_pool = vec![public];

        // Exhaustion closes even over a hidden batch, with or without candidates.
        assert!(
            !free_cast_window_should_offer(&state, &[], &hidden_pool, Some(0)),
            "exhaustion closes the hidden empty"
        );
        assert!(
            !free_cast_window_should_offer(&state, &[hidden], &hidden_pool, Some(0)),
            "exhaustion closes under candidates too"
        );
        assert!(
            !free_cast_window_should_offer(&state, &[public], &public_pool, Some(0)),
            "exhaustion closes over a public pool"
        );
        // A public empty closes at every remaining count, bounded or not.
        assert!(
            !free_cast_window_should_offer(&state, &[], &public_pool, Some(1)),
            "a public empty closes"
        );
        assert!(
            !free_cast_window_should_offer(&state, &[], &public_pool, None),
            "a public empty closes unbounded too"
        );
        assert!(
            !free_cast_window_should_offer(&state, &[], &[], Some(1)),
            "a zone-scan empty closes"
        );
        // A hidden empty opens while casts remain.
        assert!(
            free_cast_window_should_offer(&state, &[], &hidden_pool, Some(1)),
            "a hidden empty opens"
        );
        assert!(
            free_cast_window_should_offer(&state, &[], &hidden_pool, None),
            "a hidden empty opens unbounded too"
        );
        // Candidates open while casts remain, even over a public pool.
        assert!(
            free_cast_window_should_offer(&state, &[public], &public_pool, Some(1)),
            "candidates open"
        );
    }

    /// F1 (round 11): the offer boundary owns projection — exhaustion
    /// returns before the projector runs, so no caller can reintroduce a
    /// scan after the count. A spy projector proves the short-circuit;
    /// non-exhausted cases still project and follow the shared verdict.
    #[test]
    fn one_offer_decision_returns_before_projection_when_exhausted() {
        let mut state = GameState::new_two_player(1);
        let hidden = add_card(&mut state, PlayerId(0), Zone::Exile, CoreType::Instant, 1);
        state.objects.get_mut(&hidden).unwrap().face_down = true;
        let public = add_card(&mut state, PlayerId(0), Zone::Exile, CoreType::Instant, 1);
        let hidden_pool = vec![hidden];
        let public_pool = vec![public];

        // Exhaustion closes before projecting, even over a hidden batch.
        let projected = std::cell::Cell::new(false);
        assert!(
            free_cast_window_offer(&state, &hidden_pool, Some(0), || {
                projected.set(true);
                vec![hidden]
            })
            .is_none(),
            "exhaustion closes the hidden batch"
        );
        assert!(
            !projected.get(),
            "the exhausted window must not project any candidate"
        );
        // Exhaustion closes before projecting even when candidates exist.
        let projected = std::cell::Cell::new(false);
        assert!(
            free_cast_window_offer(&state, &public_pool, Some(0), || {
                projected.set(true);
                vec![public]
            })
            .is_none(),
            "exhaustion closes over a public pool"
        );
        assert!(
            !projected.get(),
            "the exhausted window must not project any candidate"
        );
        // A public empty still projects, then closes on the shared verdict.
        let projected = std::cell::Cell::new(false);
        assert!(
            free_cast_window_offer(&state, &public_pool, Some(1), || {
                projected.set(true);
                Vec::new()
            })
            .is_none(),
            "a public empty closes"
        );
        assert!(
            projected.get(),
            "the non-exhausted window must project before deciding"
        );
        // A hidden empty still projects, then opens on the shared verdict.
        let projected = std::cell::Cell::new(false);
        assert_eq!(
            free_cast_window_offer(&state, &hidden_pool, Some(1), || {
                projected.set(true);
                Vec::new()
            }),
            Some(Vec::new()),
            "a hidden empty opens"
        );
        assert!(
            projected.get(),
            "the non-exhausted window must project before deciding"
        );
        // Candidates still project and open while casts remain.
        let projected = std::cell::Cell::new(false);
        assert_eq!(
            free_cast_window_offer(&state, &public_pool, Some(1), || {
                projected.set(true);
                vec![public]
            }),
            Some(vec![public]),
            "candidates open"
        );
        assert!(
            projected.get(),
            "the non-exhausted window must project before deciding"
        );
    }
}

#[cfg(test)]
mod dandan_read_sweep_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{ResolutionCastFacePolicy, TypeFilter, TypedFilter};
    use crate::types::card_type::CoreType;
    use crate::types::format::FormatConfig;
    use crate::types::identifiers::CardId;

    /// CR 400.1: a free-cast window over "your graveyard" enumerates the
    /// shared pile for the non-canonical seat.
    #[test]
    fn the_graveyard_candidates_come_from_the_shared_pile() {
        let mut state = GameState::new(FormatConfig::dandan(), 2, 1);
        let spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Spell".into(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&spell)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);
        let face_policy = ResolutionCastFacePolicy::new(
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)),
            ObjectId(900),
            PlayerId(1),
            None,
        );
        let request = free_cast_window_resolution_request(
            PlayerId(1),
            None,
            None,
            face_policy,
            vec![Zone::Graveyard],
            None,
            Default::default(),
            Vec::new(),
        );

        let candidates = eligible_candidates(&state, &[Zone::Graveyard], &[], &request);

        assert_eq!(candidates, vec![spell]);
    }
}
