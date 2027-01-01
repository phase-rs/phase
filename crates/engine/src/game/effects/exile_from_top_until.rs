use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::object_reads::Reader;
use crate::game::quantity::resolve_quantity_with_targets;
use crate::types::ability::{
    Effect, EffectError, EffectKind, ObjectProperty, QuantityExpr, ResolvedAbility, TargetFilter,
    TargetRef, UntilCondition,
};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef, TrackedSetId};
use crate::types::zones::Zone;

/// CR 701.13a + CR 608.2c: Exile cards from the top of the acting player's
/// library one at a time until the typed `until` predicate is satisfied.
///
/// The `UntilCondition` axis selects between two stop-condition families:
///
/// * `NextMatches(filter)` — Etali / Cascade / Discover-shape (CR 701.57a /
///   CR 702.85a). The just-exiled card is checked against the filter; the loop
///   ends on the `count`th match (the first, for "a/an"). The hit `ObjectId`s
///   are injected into the sub_ability chain as targets so downstream "cast
///   that card" / "put it onto the battlefield" sub-effects can address them.
///
/// * `CumulativeThreshold { property, comparator, threshold }` — Tasha's
///   Hideous Laughter / Dream Harvest / Improvisation Capstone (CR 202.3 +
///   CR 107.3e). Every exiled card contributes `property` (mana value /
///   power / toughness) to a running sum; the loop ends as soon as the
///   comparator vs the threshold is satisfied. No hit card is injected.
///   Source-linked consumers such as Improvisation Capstone ("you may cast any
///   number of spells from among them") read the linked batch via
///   `TargetFilter::ExiledBySource`. Dream Harvest's detached player-scope
///   tail reads the tracked set published by the player-scope driver.
///
/// In both modes:
///
/// * If the library is exhausted without satisfying the predicate, every card
///   in the library is exiled and the loop terminates naturally. For
///   `NextMatches`, the "cast that card" link is skipped (no hit to inject) —
///   but the cleanup still runs, using either this loop's tracked batch or
///   the source-linked placement form. With no match, Jodah's ruling puts
///   every card from the exiled library on the bottom in a random order
///   (CR 608.2c + CR 701.13a). For
///   `CumulativeThreshold`, the sub_ability chain still runs because the
///   per-resolution exile links are independently meaningful.
///
/// * CR 400.7j + CR 607.2a: local cleanup captures the new exile
///   incarnations. Source-linked consumers use `state.exile_links`.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let events_before = events.len();
    let (player_filter, until) = match &ability.effect {
        Effect::ExileFromTopUntil { player, until } => (player, until),
        _ => return Err(EffectError::MissingParam("until".to_string())),
    };

    // CR 109.5 + CR 608.2c: "your library" lowers to `TargetFilter::Controller`
    // (the ability's controller). Mirror `exile_top::resolve` — do not consult
    // `scoped_player`, which carries event-bound players on combat-damage triggers
    // (The Infamous Cruelclaw, issue #2881) and would exile from the wrong library.
    // Per-iteration "their library" uses `TargetFilter::ScopedPlayer` or a typed
    // `ControllerRef::ScopedPlayer` filter instead.
    let Some(acting_player) = super::resolve_player_for_context_ref(state, ability, player_filter)
    else {
        return Ok(());
    };
    let resume = state.pending_exile_from_top_until.take();
    let player = state
        .players
        .iter()
        .find(|p| p.id == acting_player)
        .ok_or(EffectError::PlayerNotFound)?;

    let resume = resume.as_deref();
    let mut library: Vec<ObjectId> = resume
        .map(|resume| resume.remaining.clone())
        .unwrap_or_else(|| state.library_of(player.id).iter().copied().collect());
    let resumed_card = resume.map(|resume| resume.pending_card);
    if let Some(card) = resumed_card {
        library.insert(0, card);
    }

    // CR 107.3a + CR 601.2b: ability-context evaluation so dynamic thresholds
    // resolve against the resolving ability's `chosen_x`.
    let ctx = FilterContext::from_ability(ability);

    // For `CumulativeThreshold`, resolve the threshold once up-front so X /
    // dynamic refs read from the same context the ability is resolving in.
    let threshold_value: Option<i32> = match until {
        UntilCondition::NextMatches { .. } => None,
        UntilCondition::CumulativeThreshold { threshold, .. } => {
            Some(resolve_quantity_with_targets(state, threshold, ability))
        }
    };

    // CR 608.2c + CR 107.3a: how many matching cards end a `NextMatches` loop
    // ("until you exile two nonland cards …"), resolved once in the resolving
    // ability's context so an X count reads the X its controller announced.
    let match_count: usize = match until {
        UntilCondition::NextMatches { count, .. } => {
            usize::try_from(resolve_quantity_with_targets(state, count, ability)).unwrap_or(0)
        }
        UntilCondition::CumulativeThreshold { .. } => 0,
    };

    let mut hits: Vec<ObjectId> = resume.map(|resume| resume.hits.clone()).unwrap_or_default();
    // "until you exile X … cards" with X = 0 is satisfied before the first
    // card moves, so nothing is exiled.
    if matches!(until, UntilCondition::NextMatches { .. }) && hits.len() >= match_count {
        library.clear();
    }
    let mut cumulative = resume.map_or(0, |resume| resume.cumulative);
    let mut linked_batch = resume
        .map(|resume| resume.linked_batch.clone())
        .unwrap_or_default();
    let track_exiled_by_source =
        crate::game::exile_links::should_track_exiled_by_source(state, ability.source_id, ability);
    let cleanup = ability.sub_ability.as_deref().and_then(first_exile_cleanup);
    let local_cleanup = cleanup.is_some_and(|node| node.effect.is_random_bottom_from_exile());

    for (index, &obj_id) in library.iter().enumerate() {
        let completed_pending_move = resumed_card == Some(obj_id) && index == 0;
        // CR 701.13a: Exile the card through the shared zone-change pipeline so
        // replacement effects, exile links, and zone bookkeeping stay identical
        // to `Effect::ChangeZone`.
        let move_result = if completed_pending_move {
            super::change_zone::ZoneMoveResult::Done
        } else {
            super::change_zone::execute_zone_move(
                state,
                obj_id,
                Zone::Library,
                Zone::Exile,
                ability.source_id,
                ability.duration.as_ref(),
                false,
                crate::types::zones::EtbTapState::Unspecified,
                false,
                None,
                &[],
                None,
                track_exiled_by_source,
                None,
                None,
                events,
            )
        };
        match move_result {
            super::change_zone::ZoneMoveResult::Done => {}
            super::change_zone::ZoneMoveResult::NeedsChoice(player) => {
                if !local_cleanup {
                    for pin in super::linked_exile_batch_from_events(
                        state,
                        ability.source_id,
                        &events[events_before..],
                    ) {
                        if !linked_batch.contains(&pin) {
                            linked_batch.push(pin);
                        }
                    }
                }
                state.pending_exile_from_top_until = Some(Box::new(
                    crate::types::game_state::PendingExileFromTopUntil {
                        pending_card: obj_id,
                        remaining: library[index + 1..].to_vec(),
                        linked_batch,
                        cumulative,
                        hits,
                    },
                ));
                super::append_to_pending_continuation(
                    state,
                    Some(Box::new(ability_with_resolved_until(
                        ability,
                        match_count,
                        threshold_value,
                    ))),
                );
                state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                    player, state,
                ));
                return Ok(());
            }
            super::change_zone::ZoneMoveResult::NeedsAuraAttachmentChoice => return Ok(()),
        }

        // CR 616.1: a resumed replacement result is inspected exactly once;
        // if it moved elsewhere, it contributes nothing and iteration resumes.
        let Some(object) = state
            .objects
            .get(&obj_id)
            .filter(|object| object.zone == Zone::Exile)
        else {
            continue;
        };

        // CR 400.7j: local cleanup follows each card that actually reached
        // exile. CR 607.2a: for linked consumers, recover a resumed move only
        // if it created the source link, since its event predates this invocation.
        if local_cleanup
            || (completed_pending_move
                && crate::game::exile_links::tracked_exile_of_acting_incarnation(
                    state,
                    ability.source_id,
                    obj_id,
                ))
        {
            let pin = ObjectIncarnationRef::from_object(object);
            if !linked_batch.contains(&pin) {
                linked_batch.push(pin);
            }
        }
        let stopped = match until {
            UntilCondition::NextMatches { filter, .. } => {
                if matches_target_filter(state, obj_id, filter, &ctx) {
                    hits.push(obj_id);
                }
                hits.len() >= match_count
            }
            UntilCondition::CumulativeThreshold {
                property,
                comparator,
                ..
            } => {
                cumulative = cumulative.saturating_add(extract_property(state, obj_id, *property));
                comparator.evaluate(cumulative, threshold_value.expect("resolved threshold"))
            }
        };
        if stopped {
            break;
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::ExileFromTopUntil,
        source_id: ability.source_id,
        subject: None,
    });
    if !local_cleanup {
        for pin in super::linked_exile_batch_from_events(
            state,
            ability.source_id,
            &events[events_before..],
        ) {
            if !linked_batch.contains(&pin) {
                linked_batch.push(pin);
            }
        }
    }

    // CR 400.7: An object that moves from one zone to another becomes a new
    // object. Sub-ability chaining differs per stop-condition kind:
    //
    // * NextMatches: inject the hit cards as the sub-ability's targets so
    //   "cast that card" / "you may put it onto the battlefield" address the
    //   right object. If no hit was found, the "cast that card" link is
    //   skipped, but the downstream cleanup still runs
    //   (CR 608.2c + CR 701.13a).
    //
    // * CumulativeThreshold: there is no single hit card. Source-linked
    //   consumers such as Improvisation Capstone read the linked batch
    //   (`TargetFilter::ExiledBySource`). Dream Harvest's detached
    //   player-scope tail reads the tracked set published by the player-scope
    //   driver. Run the sub_ability chain (if any) with the original target
    //   list intact.
    if let Some(ref sub) = ability.sub_ability {
        match until {
            UntilCondition::NextMatches { .. } => {
                // CR 400.7j + CR 608.2c: bind a fresh population even when empty.
                // The concrete id remains attached to the cleanup across cast choices.
                let cleanup_set = local_cleanup.then(|| {
                    super::publish_fresh_tracked_set(
                        state,
                        linked_batch.iter().map(|pin| pin.object_id).collect(),
                    )
                });
                if !hits.is_empty() {
                    let mut sub_clone = sub.as_ref().clone();
                    // CR 608.2c + CR 610.3: Sub-ability target injection is conditional
                    // on the sub-ability's effect filter:
                    //
                    // * Filter references `ExiledBySource` (Etali Primal Conqueror's
                    //   "cast any number of spells from among the nonland cards exiled
                    //   this way", Improvisation Capstone class) — leave `targets`
                    //   untouched (parser-emitted, empty) so `cast_from_zone::resolve`
                    //   enumerates the full per-resolution exile-link set via
                    //   `linked_exile_cards_for_source`. Pre-binding the single hit
                    //   here would limit the offer to one card per player-iteration
                    //   rather than the union across players.
                    //
                    // * Filter does NOT reference `ExiledBySource` (Chaos Wand /
                    //   Fallen Shinobi "cast that card" with `ParentTarget`, "put N
                    //   counters on it" `PutCounter { target: ParentTarget }`,
                    //   Cascade-shape "put it onto the battlefield") — inject the hit
                    //   as the parent target so anaphoric `ParentTarget` / `SelfRef`
                    //   references resolve to the just-exiled card.
                    if !sub_effect_references_exiled_by_source(&sub_clone) {
                        sub_clone.set_unpinned_targets(
                            hits.iter().copied().map(TargetRef::Object).collect(),
                        );
                    }
                    sub_clone.context = ability.context.clone();
                    // CR 400.7j: the rest of this ability finds the cards this
                    // loop exiled through the exact batch, not through a
                    // source-wide ledger or a trigger's earlier snapshot.
                    sub_clone.context.exile_until_batch = linked_batch.clone();
                    if let Some(set) = cleanup_set {
                        bind_random_bottom_cleanup(&mut sub_clone, set, &linked_batch);
                    }
                    super::bind_resolution_exile_batch_paths(&mut sub_clone, &linked_batch);
                    super::resolve_ability_chain(state, &sub_clone, events, 1)?;
                } else if let Some(cleanup) = cleanup {
                    // CR 608.2c: exhaustion skips the hit-dependent cast but
                    // still performs cleanup with its original placement order.
                    let mut cleanup = cleanup.clone();
                    cleanup.context = ability.context.clone();
                    if let Some(set) = cleanup_set {
                        bind_random_bottom_cleanup(&mut cleanup, set, &linked_batch);
                    } else if let Effect::PutAtLibraryPosition { target, .. } = &cleanup.effect {
                        // CR 607.2a: the original spell exiled before Possibility
                        // Storm's loop is still part of its source-linked pool.
                        if linked_batch.is_empty() && target.without_exile_anaphor().is_none() {
                            linked_batch.extend(
                                super::put_on_top::cards_exiled_with_source_now(
                                    state,
                                    ability.source_id,
                                )
                                .into_iter()
                                .map(|id| ObjectIncarnationRef::from_object(&state.objects[&id])),
                            );
                        }
                        if linked_batch.is_empty() {
                            return Ok(());
                        }
                        cleanup.set_unpinned_targets(Vec::new());
                        cleanup.context.exile_until_batch = linked_batch;
                    } else {
                        if linked_batch.is_empty() {
                            return Ok(());
                        }
                        cleanup.set_unpinned_targets(
                            linked_batch
                                .iter()
                                .map(|pin| TargetRef::Object(pin.object_id))
                                .collect(),
                        );
                        cleanup.target_incarnations = linked_batch;
                    }
                    super::resolve_ability_chain(state, &cleanup, events, 1)?;
                }
            }
            UntilCondition::CumulativeThreshold { .. } => {
                let mut sub_clone = sub.as_ref().clone();
                sub_clone.context = ability.context.clone();
                super::bind_resolution_exile_batch_paths(&mut sub_clone, &linked_batch);
                super::resolve_ability_chain(state, &sub_clone, events, 1)?;
            }
        }
    }

    Ok(())
}

/// CR 608.2h: the loop's match count and cumulative threshold are determined
/// once, when the effect is applied. A loop paused for a replacement choice
/// resumes from this clone, which carries both as the fixed values this
/// resolution resolved, so a population that changed during the pause ("until
/// you exile X cards, where X is the number of cards in your graveyard") cannot
/// move the stopping point.
fn ability_with_resolved_until(
    ability: &ResolvedAbility,
    match_count: usize,
    threshold_value: Option<i32>,
) -> ResolvedAbility {
    let mut parked = ability.clone();
    if let Effect::ExileFromTopUntil { until, .. } = &mut parked.effect {
        match until {
            UntilCondition::NextMatches { count, .. } => {
                *count = QuantityExpr::Fixed {
                    value: i32::try_from(match_count).unwrap_or(i32::MAX),
                };
            }
            UntilCondition::CumulativeThreshold { threshold, .. } => {
                if let Some(value) = threshold_value {
                    *threshold = QuantityExpr::Fixed { value };
                }
            }
        }
    }
    parked
}

/// CR 608.2c: Decide whether the sub-ability's effect filter forwards the
/// per-resolution single hit (`ParentTarget` / `SelfRef` consumers) or the
/// whole tracked-exile set (`ExiledBySource` consumers). Delegates to
/// `extract_target_filter_from_effect` so target-filter extraction stays
/// in lockstep with the canonical accessor used by stack/trigger code.
fn sub_effect_references_exiled_by_source(sub: &ResolvedAbility) -> bool {
    crate::types::ability::extract_target_filter_from_effect(&sub.effect)
        .map(crate::types::ability::TargetFilter::references_exiled_by_source)
        .unwrap_or(false)
}

/// CR 608.2c + CR 701.13a: True when an effect's RAW target filter references
/// `ExiledBySource`. Distinct from [`sub_effect_references_exiled_by_source`],
/// which routes through `extract_target_filter_from_effect` — that accessor
/// strips context refs (and `ExiledBySource` IS a context ref via
/// `is_context_ref`), so it returns `None` for the very cleanup this walk is
/// looking for. Read the un-stripped `Effect::target_filter` instead.
fn effect_target_references_exiled_by_source(sub: &ResolvedAbility) -> bool {
    sub.effect
        .target_filter()
        .is_some_and(crate::types::ability::TargetFilter::references_exiled_by_source)
}

/// CR 608.2c: find the cleanup even when there is no hit to pass to the cast.
/// The explicit random placement form is recognized by its operation, and
/// archived source-linked forms continue to use their existing discriminator.
fn first_exile_cleanup(sub: &ResolvedAbility) -> Option<&ResolvedAbility> {
    if matches!(sub.effect, Effect::ExileFromTopUntil { .. }) {
        return None;
    }
    if sub.effect.is_random_bottom_from_exile() || effect_target_references_exiled_by_source(sub) {
        return Some(sub);
    }
    sub.sub_ability
        .as_deref()
        .and_then(first_exile_cleanup)
        .or_else(|| sub.else_ability.as_deref().and_then(first_exile_cleanup))
}

/// CR 400.7j: the population contains only incarnations this loop exiled.
/// Binding both cast branches retains the same population through a pause.
/// The generic chain (`effects::bind_resolution_window_batch_cleanup`) applies
/// the same pin to an ExileTop window's cleanup.
/// Returns whether it bound this node or any descendant.
pub(super) fn bind_random_bottom_cleanup(
    ability: &mut ResolvedAbility,
    set: TrackedSetId,
    batch: &[ObjectIncarnationRef],
) -> bool {
    if matches!(ability.effect, Effect::ExileFromTopUntil { .. }) {
        return false;
    }
    let mut bound = false;
    if ability.effect.is_random_bottom_from_exile() {
        if let Effect::ChangeZoneAll {
            target: TargetFilter::TrackedSet { id },
            ..
        } = &mut ability.effect
        {
            *id = set;
            ability.target_incarnations = batch.to_vec();
            bound = true;
        }
    }
    for (_, child) in ability.child_links_mut() {
        bound |= bind_random_bottom_cleanup(child, set, batch);
    }
    bound
}

/// CR 202.3 / CR 208 / CR 209: Look up the requested measurable property of an
/// exiled object. Mirrors the per-property dispatch used by
/// `quantity::resolve_quantity`'s aggregate-of-objects branch so both
/// callers compute the same number for the same card.
fn extract_property(state: &GameState, obj_id: ObjectId, property: ObjectProperty) -> i32 {
    let Some(obj) = state.objects.get(&obj_id) else {
        return 0;
    };
    match property {
        ObjectProperty::Power => obj.power(Reader::Ability).unwrap_or(0),
        // CR 202.3d + CR 202.3e + CR 709.4b: combined MV for a split card off the
        // stack (X treated as 0 off the stack, chosen half on the stack).
        ObjectProperty::ManaValue => i32::try_from(obj.effective_mana_value()).unwrap_or(i32::MAX),
        ObjectProperty::Toughness => obj.toughness(Reader::Ability).unwrap_or(0),
        // CR 107.4a + CR 202.1: colored mana symbols of `color` in the cost.
        ObjectProperty::ManaSymbolCount(color) => i32::try_from(
            crate::game::devotion::count_cost_color_symbols(&obj.mana_cost, color),
        )
        .unwrap_or(i32::MAX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::engine::apply;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, CardPlayMode, CastFromZoneDriver, Comparator,
        ControllerRef, FilterProp, LibraryPosition, PlayerFilter, QuantityExpr,
        ReplacementDefinition, ReplacementMode, ResolvedAbility, SubAbilityLink, TargetFilter,
        TargetRef, TypeFilter, TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::card_type::{CoreType, Supertype};
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{CastOfferKind, WaitingFor};
    use crate::types::identifiers::CardId;
    use crate::types::mana::ManaCost;
    use crate::types::player::PlayerId;
    use crate::types::replacements::ReplacementEvent;

    /// Helper: set up a card in a player's library with the given core type.
    fn add_library_card(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        is_land: bool,
    ) -> ObjectId {
        let card_id = CardId(state.next_object_id);
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Library);
        let obj = state.objects.get_mut(&id).unwrap();
        if is_land {
            obj.card_types.core_types.push(CoreType::Land);
        } else {
            obj.card_types.core_types.push(CoreType::Creature);
        }
        id
    }

    fn nonland_filter() -> TargetFilter {
        TargetFilter::Typed(
            TypedFilter::default().with_type(TypeFilter::Non(Box::new(TypeFilter::Land))),
        )
    }

    fn instant_or_sorcery_filter() -> TargetFilter {
        TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)),
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Sorcery)),
            ],
        }
    }

    /// CR 701.57a + CR 702.85a: When the iterator hits a nonland, it stops and
    /// reports the hit. This bare effect has no linked-exile consumer, so it
    /// moves cards to exile without adding source display links.
    #[test]
    fn exiles_lands_then_stops_at_nonland_without_links_without_consumer() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Etali, Primal Conqueror".to_string(),
            Zone::Battlefield,
        );

        let land1 = add_library_card(&mut state, PlayerId(0), "Forest", true);
        let land2 = add_library_card(&mut state, PlayerId(0), "Mountain", true);
        let hit = add_library_card(&mut state, PlayerId(0), "Bear", false);
        let unreached = add_library_card(&mut state, PlayerId(0), "Unreached", false);
        state.players[0].library = crate::im::vector![land1, land2, hit, unreached];

        let ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: nonland_filter(),
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Library: only `unreached` should remain (top three exiled).
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            vec![unreached]
        );
        for &id in &[land1, land2, hit] {
            assert_eq!(
                state.objects.get(&id).unwrap().zone,
                Zone::Exile,
                "exiled card should be in exile zone"
            );
        }
        let linked: Vec<ObjectId> = state
            .exile_links
            .iter()
            .filter(|l| l.source_id == source)
            .map(|l| l.exiled_id)
            .collect();
        assert_eq!(
            linked.len(),
            0,
            "bare exile-until effects should not create source display links"
        );
    }

    #[test]
    fn scoped_player_exiles_from_faced_players_library() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Ensnared by the Mara".to_string(),
            Zone::Battlefield,
        );

        let controller_hit = add_library_card(&mut state, PlayerId(0), "Controller Bear", false);
        state.players[0].library = crate::im::vector![controller_hit];

        let faced_land = add_library_card(&mut state, PlayerId(1), "Faced Forest", true);
        let faced_hit = add_library_card(&mut state, PlayerId(1), "Faced Bear", false);
        state.players[1].library = crate::im::vector![faced_land, faced_hit];

        let mut ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                // CR 608.2c: faced-player villainous-choice branches bind
                // "their library" to the scoped event player, not Controller.
                player: TargetFilter::ScopedPlayer,
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: nonland_filter(),
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        ability.set_scoped_player_recursive(PlayerId(1));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects.get(&controller_hit).unwrap().zone,
            Zone::Library,
            "controller library must not be used for a faced-player branch"
        );
        assert_eq!(state.objects.get(&faced_land).unwrap().zone, Zone::Exile);
        assert_eq!(state.objects.get(&faced_hit).unwrap().zone, Zone::Exile);
    }

    /// CR 701.13a + CR 601.2 + CR 118.9: A targeted-player
    /// ExileFromTopUntil chain uses the chosen player's library. If the caster
    /// accepts the optional free-cast branch, CastFromZone grants permission but
    /// does not move the hit to the stack in this resolver pipeline. The hit
    /// remains source-linked, so cleanup moves it with the misses.
    #[test]
    fn targeted_player_accept_cast_offer_cleans_up_uncast_hit_and_misses() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Chaos Wand".to_string(),
            Zone::Battlefield,
        );

        let controller_card = add_library_card(&mut state, PlayerId(0), "Controller Bear", false);
        state.players[0].library = crate::im::vector![controller_card];

        let miss_a = add_library_card(&mut state, PlayerId(1), "Opponent Bear", false);
        let miss_b = add_library_card(&mut state, PlayerId(1), "Opponent Elk", false);
        let hit = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Lightning Bolt".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&hit)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);
        let unreached = add_library_card(&mut state, PlayerId(1), "Unreached Bear", false);
        state.players[1].library = crate::im::vector![miss_a, miss_b, hit, unreached];

        let cleanup = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::ExiledBySource,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Bottom,
                arranger: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut cast = ResolvedAbility::new(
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
            vec![],
            source,
            PlayerId(0),
        );
        cast.optional = true;
        cast.sub_ability = Some(Box::new(cleanup.clone()));
        cast.else_ability = Some(Box::new(cleanup));

        let mut ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                ),
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: instant_or_sorcery_filter(),
                },
            },
            vec![TargetRef::Player(PlayerId(1))],
            source,
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(cast));

        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        assert!(matches!(
            state.waiting_for,
            crate::types::game_state::WaitingFor::OptionalEffectChoice { .. }
        ));

        apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: true },
        )
        .unwrap();

        assert_eq!(state.objects[&controller_card].zone, Zone::Library);
        assert_eq!(state.objects[&hit].zone, Zone::Library);
        assert!(state.objects[&hit].casting_permissions.is_empty());
        assert_eq!(state.objects[&miss_a].zone, Zone::Library);
        assert_eq!(state.objects[&miss_b].zone, Zone::Library);
        assert!(state.players[1].library.contains(&miss_a));
        assert!(state.players[1].library.contains(&miss_b));
        assert!(state.players[1].library.contains(&hit));
        assert!(state.players[1].library.contains(&unreached));
        assert!(!state
            .exile_links
            .iter()
            .any(|link| link.source_id == source));
    }

    /// CR 608.2c: Declining the optional cast branch leaves the hit
    /// source-linked, so the same ExiledBySource cleanup moves misses and hit.
    #[test]
    fn targeted_player_decline_cast_offer_cleans_up_hit_and_misses() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Chaos Wand".to_string(),
            Zone::Battlefield,
        );

        let miss = add_library_card(&mut state, PlayerId(1), "Opponent Bear", false);
        let hit = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Lightning Bolt".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&hit)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);
        let unreached = add_library_card(&mut state, PlayerId(1), "Unreached Bear", false);
        state.players[1].library = crate::im::vector![miss, hit, unreached];

        let cleanup = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: TargetFilter::ExiledBySource,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Bottom,
                arranger: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut cast = ResolvedAbility::new(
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
            vec![],
            source,
            PlayerId(0),
        );
        cast.optional = true;
        cast.sub_ability = Some(Box::new(cleanup.clone()));
        cast.else_ability = Some(Box::new(cleanup));

        let mut ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                ),
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: instant_or_sorcery_filter(),
                },
            },
            vec![TargetRef::Player(PlayerId(1))],
            source,
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(cast));

        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: false },
        )
        .unwrap();

        assert_eq!(state.objects[&miss].zone, Zone::Library);
        assert_eq!(state.objects[&hit].zone, Zone::Library);
        assert!(state.players[1].library.contains(&miss));
        assert!(state.players[1].library.contains(&hit));
        assert!(state.players[1].library.contains(&unreached));
        assert!(state.objects[&hit].casting_permissions.is_empty());
        assert!(!state
            .exile_links
            .iter()
            .any(|link| link.source_id == source));
    }

    #[test]
    fn exile_from_top_until_routes_each_move_through_replacement_pipeline() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Replacement Source".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.replacement_definitions.push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::ChangeZone {
                            actor: crate::types::ability::LibraryInstructionActor::Controller,
                            library_shuffle: Default::default(),
                            origin: None,
                            destination: Zone::Graveyard,
                            target: TargetFilter::Any,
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
                    .destination_zone(Zone::Exile)
                    .valid_card(nonland_filter()),
            );
            obj.replacement_definitions
                .push(obj.replacement_definitions[0].clone());
        }

        let land = add_library_card(&mut state, PlayerId(0), "Forest", true);
        let hit = add_library_card(&mut state, PlayerId(0), "Bear", false);
        let tail = add_library_card(&mut state, PlayerId(0), "Wolf", false);
        state.players[0].library = crate::im::vector![land, hit, tail];

        let mut ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: nonland_filter(),
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        ability.sub_ability = jodah_chain(source).sub_ability.unwrap().sub_ability;
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        for remaining in [1, 0] {
            assert!(matches!(
                state.waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ));
            let pending = state.pending_exile_from_top_until.as_ref().unwrap();
            assert_eq!(pending.linked_batch[0].object_id, land);
            assert_eq!(pending.remaining.len(), remaining);
            assert_eq!(pending.cumulative, 0);
            crate::game::engine::apply_as_current(
                &mut state,
                GameAction::ChooseReplacement { index: 0 },
            )
            .unwrap();
        }

        assert_eq!(
            state.objects[&hit].zone,
            Zone::Graveyard,
            "Moved replacement should redirect the top-card exile"
        );
        assert!(
            state.players[0].graveyard.contains(&hit),
            "redirected card should be tracked in graveyard"
        );
        assert!(
            !state.exile.contains(&hit),
            "redirected card must not remain in exile"
        );
        assert_eq!(state.objects[&tail].zone, Zone::Graveyard);
        assert_eq!(state.objects[&land].zone, Zone::Library);
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            vec![land]
        );
    }

    /// Saved shapes from before the counted loop still load: a `NextMatches`
    /// without `count` is a one-match loop, a paused loop without `hits` has
    /// found nothing, and a context without `exile_until_batch` has no batch.
    #[test]
    fn shapes_saved_before_the_counted_loop_still_load() {
        let until: UntilCondition =
            serde_json::from_str(r#"{"type":"NextMatches","filter":{"type":"Any"}}"#).unwrap();
        assert_eq!(
            until,
            UntilCondition::NextMatches {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
            }
        );

        let pending: crate::types::game_state::PendingExileFromTopUntil = serde_json::from_str(
            r#"{"pending_card":7,"remaining":[8],"linked_batch":[],"cumulative":0}"#,
        )
        .unwrap();
        assert!(pending.hits.is_empty());

        let context = serde_json::to_value(crate::types::ability::SpellContext::default()).unwrap();
        assert!(context.get("exile_until_batch").is_none());
        let loaded: crate::types::ability::SpellContext = serde_json::from_value(context).unwrap();
        assert!(loaded.exile_until_batch.is_empty());
    }

    /// CR 616.1: a counted loop paused for a replacement choice stores the
    /// matches it already found, so the resumed loop still stops on the second.
    #[test]
    fn a_counted_loop_paused_for_a_replacement_choice_stores_its_matches() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Replacement Source".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.replacement_definitions.push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::ChangeZone {
                            actor: crate::types::ability::LibraryInstructionActor::Controller,
                            library_shuffle: Default::default(),
                            origin: None,
                            destination: Zone::Graveyard,
                            target: TargetFilter::Any,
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
                    .destination_zone(Zone::Exile)
                    .valid_card(TargetFilter::Typed(TypedFilter::new(TypeFilter::Land))),
            );
            obj.replacement_definitions
                .push(obj.replacement_definitions[0].clone());
        }

        let first = add_library_card(&mut state, PlayerId(0), "Bear", false);
        let land = add_library_card(&mut state, PlayerId(0), "Forest", true);
        let second = add_library_card(&mut state, PlayerId(0), "Wolf", false);
        let tail = add_library_card(&mut state, PlayerId(0), "Elk", false);
        state.players[0].library = crate::im::vector![first, land, second, tail];

        let ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 2 },
                    filter: nonland_filter(),
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert_eq!(
            state.pending_exile_from_top_until.as_ref().unwrap().hits,
            vec![first]
        );
        while matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
            crate::game::engine::apply_as_current(
                &mut state,
                GameAction::ChooseReplacement { index: 0 },
            )
            .unwrap();
        }

        assert_eq!(state.objects[&first].zone, Zone::Exile);
        assert_eq!(state.objects[&second].zone, Zone::Exile);
        assert_eq!(
            state.objects[&tail].zone,
            Zone::Library,
            "the loop stops on its second match"
        );
    }

    /// A source whose two identical replacements send `card` to its owner's
    /// graveyard instead of exile, so that card's move pauses for a
    /// replacement choice (CR 616.1).
    fn redirect_to_graveyard_source(state: &mut GameState, card: ObjectId) -> ObjectId {
        let source = create_object(
            state,
            CardId(100),
            PlayerId(0),
            "Replacement Source".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&source).unwrap();
        obj.replacement_definitions.push(
            ReplacementDefinition::new(ReplacementEvent::Moved)
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::ChangeZone {
                        actor: crate::types::ability::LibraryInstructionActor::Controller,
                        library_shuffle: Default::default(),
                        origin: None,
                        destination: Zone::Graveyard,
                        target: TargetFilter::Any,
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
                .destination_zone(Zone::Exile)
                .valid_card(TargetFilter::SpecificObject { id: card }),
        );
        obj.replacement_definitions
            .push(obj.replacement_definitions[0].clone());
        source
    }

    /// Four mana-value-1 cards on top of P0's library, the second of which a
    /// replacement sends to the graveyard; two cards already in that
    /// graveyard. Returns the source and the cards, top first.
    fn graveyard_count_board(state: &mut GameState) -> (ObjectId, [ObjectId; 4]) {
        let cards = ["First", "Redirected", "Second", "Third"]
            .map(|name| add_library_card_with_mv(state, PlayerId(0), name, 1));
        state.players[0].library = cards.iter().copied().collect();
        for name in ["Old One", "Old Two"] {
            let id = add_library_card(state, PlayerId(0), name, true);
            let mut events = Vec::new();
            crate::game::zones::move_to_zone(state, id, Zone::Graveyard, &mut events);
        }
        let source = redirect_to_graveyard_source(state, cards[1]);
        (source, cards)
    }

    fn graveyard_count() -> QuantityExpr {
        QuantityExpr::Ref {
            qty: crate::parser::oracle_quantity::parse_quantity_ref(
                "the number of cards in your graveyard",
            )
            .expect("graveyard count quantity"),
        }
    }

    /// Resolve `until` over [`graveyard_count_board`], declining nothing: the
    /// replacement choice pauses the second move and sends that card to the
    /// graveyard, which grows the counted population from two to three.
    fn resolve_through_the_pause(
        until: UntilCondition,
        chosen_x: Option<u32>,
    ) -> (GameState, [ObjectId; 4]) {
        let mut state = GameState::new_two_player(42);
        let (source, cards) = graveyard_count_board(&mut state);
        let mut ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until,
            },
            vec![],
            source,
            PlayerId(0),
        );
        ability.chosen_x = chosen_x;
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "reach guard: the second move paused for the replacement choice"
        );
        while matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
            crate::game::engine::apply_as_current(
                &mut state,
                GameAction::ChooseReplacement { index: 0 },
            )
            .unwrap();
        }
        assert_eq!(state.objects[&cards[1]].zone, Zone::Graveyard);
        assert_eq!(state.players[0].graveyard.len(), 3, "the population grew");
        (state, cards)
    }

    /// CR 608.2h: the match count is determined once, when the effect is
    /// applied — two, the graveyard's size then. A count read again on resume
    /// would be three, and the loop would run on to the third card.
    #[test]
    fn a_paused_counted_loop_keeps_the_count_it_resolved_before_the_pause() {
        let (state, [first, _, second, third]) = resolve_through_the_pause(
            UntilCondition::NextMatches {
                count: graveyard_count(),
                filter: nonland_filter(),
            },
            None,
        );
        assert_eq!(state.objects[&first].zone, Zone::Exile);
        assert_eq!(state.objects[&second].zone, Zone::Exile);
        assert_eq!(
            state.objects[&third].zone,
            Zone::Library,
            "the loop stops on the two matches its count resolved to"
        );
    }

    /// CR 608.2h: the same for a cumulative threshold — total mana value two,
    /// reached by the first and second card.
    #[test]
    fn a_paused_threshold_loop_keeps_the_threshold_it_resolved_before_the_pause() {
        let (state, [first, _, second, third]) = resolve_through_the_pause(
            UntilCondition::CumulativeThreshold {
                property: ObjectProperty::ManaValue,
                comparator: Comparator::GE,
                threshold: graveyard_count(),
            },
            None,
        );
        assert_eq!(state.objects[&first].zone, Zone::Exile);
        assert_eq!(state.objects[&second].zone, Zone::Exile);
        assert_eq!(
            state.objects[&third].zone,
            Zone::Library,
            "the loop stops on the total its threshold resolved to"
        );
    }

    /// Control: an announced X count crosses the same pause unchanged (CR
    /// 107.3a). X = 3 reaches the third card although the counted graveyard
    /// plays no part. Green with or without the snapshot, since the parked
    /// clone keeps the same `chosen_x`.
    #[test]
    fn a_paused_announced_x_loop_keeps_its_x() {
        let (state, [first, _, second, third]) = resolve_through_the_pause(
            UntilCondition::NextMatches {
                count: QuantityExpr::Ref {
                    qty: crate::types::ability::QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                filter: nonland_filter(),
            },
            Some(3),
        );
        for card in [first, second, third] {
            assert_eq!(state.objects[&card].zone, Zone::Exile);
        }
    }

    #[test]
    fn declined_replacement_keeps_resumed_exile_in_exact_cast_batch() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Replacement Source".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::ChangeZone {
                            actor: crate::types::ability::LibraryInstructionActor::Controller,
                            library_shuffle: Default::default(),
                            origin: None,
                            destination: Zone::Graveyard,
                            target: TargetFilter::Any,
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
                    .mode(ReplacementMode::Optional { decline: None })
                    .destination_zone(Zone::Exile)
                    .valid_card(nonland_filter()),
            );

        let stale = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Old Exiled Spell".to_string(),
            Zone::Exile,
        );
        state
            .objects
            .get_mut(&stale)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        crate::game::exile_links::push_tracked_by_source(&mut state, stale, source);

        let hit = add_library_card(&mut state, PlayerId(0), "Fresh Hit", false);
        state.players[0].library = crate::im::vector![hit];

        let cast_sub = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::And {
                    filters: vec![TargetFilter::ExiledBySource, nonland_filter()],
                },
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::ResolutionWindow {
                    bounds: crate::types::ability::ResolutionCastWindow::UNBOUNDED,
                },
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: nonland_filter(),
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(cast_sub));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));

        crate::game::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: 1 },
        )
        .unwrap();

        assert_eq!(state.objects[&hit].zone, Zone::Exile);
        assert!(state.pending_exile_from_top_until.is_none());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::CastOffer {
                player: PlayerId(0),
                kind: CastOfferKind::FreeCastWindow { ref candidates, .. },
            } if candidates == &vec![hit]
        ));
    }

    /// CR 608.2 + CR 701.57a + CR 702.85a: Etali-shape — `player_scope: All`
    /// drives per-player iteration; each iteration runs ExileFromTopUntil
    /// against the iterating player's library, exiling lands until a nonland
    /// is hit, and links all exiled cards to the resolving Etali source. After
    /// all iterations, `state.exile_links` reflects exiles from every player's
    /// library through the same source — the per-resolution channel
    /// `TargetFilter::ExiledBySource` consumes for "the nonland cards exiled
    /// this way" lookups.
    #[test]
    fn etali_player_scope_all_iterates_each_library_and_links_all() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Etali, Primal Conqueror".to_string(),
            Zone::Battlefield,
        );

        // Each player's library: one Land then one Creature (so each iteration
        // exiles one land + one creature, linking both).
        let p0_land = add_library_card(&mut state, PlayerId(0), "P0 Forest", true);
        let p0_hit = add_library_card(&mut state, PlayerId(0), "P0 Beast", false);
        state.players[0].library = crate::im::vector![p0_land, p0_hit];

        let p1_land = add_library_card(&mut state, PlayerId(1), "P1 Mountain", true);
        let p1_hit = add_library_card(&mut state, PlayerId(1), "P1 Goblin", false);
        state.players[1].library = crate::im::vector![p1_land, p1_hit];

        let p2_land = add_library_card(&mut state, PlayerId(2), "P2 Plains", true);
        let p2_hit = add_library_card(&mut state, PlayerId(2), "P2 Soldier", false);
        state.players[2].library = crate::im::vector![p2_land, p2_hit];

        // Build the player_scope-wrapped ability via the standard
        // resolve_ability_chain entrypoint so the per-iterating-player rebind
        // is exercised by the same path Etali's runtime uses.
        let mut wrapped = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: nonland_filter(),
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        wrapped.player_scope = Some(PlayerFilter::All);

        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &wrapped, &mut events, 0).unwrap();

        // No typed linked-exile consumer exists in this test ability, so the
        // six cards move to exile without source display links.
        let linked: Vec<ObjectId> = state
            .exile_links
            .iter()
            .filter(|l| l.source_id == source)
            .map(|l| l.exiled_id)
            .collect();
        assert_eq!(
            linked.len(),
            0,
            "bare exile-until effects should not create source display links"
        );
        for id in &[p0_land, p0_hit, p1_land, p1_hit, p2_land, p2_hit] {
            assert_eq!(
                state.objects.get(id).unwrap().zone,
                Zone::Exile,
                "card should be in exile"
            );
        }
    }

    /// CR 608.2c + CR 610.3 + CR 118.9 + CR 701.13a: Etali Primal Conqueror —
    /// `player_scope: All` outer + `NextMatches` exile-until + `CastFromZone`
    /// sub-ability whose filter references `ExiledBySource`. After per-player
    /// iteration writes one ExileLink per hit per player, the guard at the
    /// `NextMatches` sub-ability dispatch must skip the single-hit pre-bind
    /// so `cast_from_zone::resolve` enumerates every linked card via
    /// `linked_exile_cards_for_source` and grants `ExileWithAltCost { zero }`
    /// to each — NOT just the single-hit `ObjectId`.
    ///
    /// Negative-control siblings (Chaos Wand `targeted_player_accept_cast_...`,
    /// `put_counter_it_after_exile_from_top_until_resolves_to_parent_target`)
    /// must remain green, proving the guard preserves the pre-bind for
    /// `ParentTarget`-shape consumers.
    #[test]
    fn etali_each_player_exile_until_opens_window_for_every_nonland_hit() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Etali, Primal Conqueror".to_string(),
            Zone::Battlefield,
        );

        // Each player's library: one Land then one Creature (the nonland hit).
        let p0_land = add_library_card(&mut state, PlayerId(0), "P0 Forest", true);
        let p0_hit = add_library_card(&mut state, PlayerId(0), "P0 Beast", false);
        state.players[0].library = crate::im::vector![p0_land, p0_hit];

        let p1_land = add_library_card(&mut state, PlayerId(1), "P1 Mountain", true);
        let p1_hit = add_library_card(&mut state, PlayerId(1), "P1 Goblin", false);
        state.players[1].library = crate::im::vector![p1_land, p1_hit];

        let p2_land = add_library_card(&mut state, PlayerId(2), "P2 Plains", true);
        let p2_hit = add_library_card(&mut state, PlayerId(2), "P2 Soldier", false);
        state.players[2].library = crate::im::vector![p2_land, p2_hit];

        // Sub-ability: CastFromZone with filter referencing ExiledBySource (the
        // Etali shape after the parser fix). With empty targets, the guard at
        // the NextMatches dispatch must skip the single-hit pre-bind so
        // cast_from_zone::resolve materializes every linked exile card.
        let cast_sub = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::And {
                    filters: vec![TargetFilter::ExiledBySource, nonland_filter()],
                },
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::ResolutionWindow {
                    bounds: crate::types::ability::ResolutionCastWindow::UNBOUNDED,
                },
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
                caster: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut wrapped = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: nonland_filter(),
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        wrapped.player_scope = Some(PlayerFilter::All);
        wrapped.sub_ability = Some(Box::new(cast_sub));

        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &wrapped, &mut events, 0).unwrap();

        // All six cards should be in exile (lands + nonland hits).
        for id in &[p0_land, p0_hit, p1_land, p1_hit, p2_land, p2_hit] {
            assert_eq!(
                state.objects.get(id).unwrap().zone,
                Zone::Exile,
                "card {:?} should be in exile",
                id
            );
        }

        // CR 608.2 + CR 406.6: Exactly six TrackedBySource links — one per
        // exiled card per player-iteration. A regression that collapsed
        // `player_scope: All` to a single iteration (or that double-counted
        // a single player's library) would fail this count check even if the
        // permission-grant assertions below happened to still pass.
        let linked_count = state
            .exile_links
            .iter()
            .filter(|l| l.source_id == source)
            .count();
        assert_eq!(
            linked_count, 6,
            "expected 6 source-linked exiles (3 lands + 3 hits), got {linked_count}",
        );

        assert!(matches!(
            state.waiting_for,
            WaitingFor::CastOffer {
                player: PlayerId(0),
                kind: CastOfferKind::FreeCastWindow { ref candidates, .. },
            } if candidates.iter().copied().collect::<std::collections::HashSet<_>>()
                == [p0_hit, p1_hit, p2_hit].into_iter().collect()
        ));
        apply(
            &mut state,
            PlayerId(0),
            GameAction::FreeCastWindowChoice {
                selection: Some(p0_hit),
            },
        )
        .unwrap();
        assert_eq!(state.objects[&p0_hit].zone, Zone::Stack);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::FreeCastWindow { ref candidates, .. },
                ..
            } if candidates.iter().copied().collect::<std::collections::HashSet<_>>()
                == [p1_hit, p2_hit].into_iter().collect()
        ));
        apply(
            &mut state,
            PlayerId(0),
            GameAction::FreeCastWindowChoice { selection: None },
        )
        .unwrap();
    }

    /// CR 607.2a + CR 608.2d + CR 101.4: Plargg and Nassari — `player_scope: All`
    /// exile-until with a DETACHED opponent-chooser continuation. In a
    /// four-player game the tail runs once and pauses THREE times in order:
    /// (1) `ChooseFromZoneOpponentChooser` — the CONTROLLER picks which of the
    /// three live opponents makes the choice (Plargg's release notes: "you
    /// choose which opponent gets to choose one of the exiled nonland cards");
    /// (2) `ChooseFromZoneChoice` — the picked opponent chooses over exactly
    /// the linked nonland hits (never the lands); (3) `CastOffer` with a
    /// `FreeCastWindow` capped at TWO casts ("up to two spells") whose
    /// candidate pool is the UNCHOSEN hits only — the opponent's pick is
    /// excluded by `Not(InTrackedSet 0)` over the freshly-published chosen
    /// set, and lands are excluded by the cast-mode land guard (CR 305.1).
    #[test]
    fn plargg_opponent_chooses_nonland_hit_then_cast_pool_is_the_other_hits() {
        use crate::types::ability::{CardSelectionMode, Chooser, ZoneOwner};
        use crate::types::game_state::{CastOfferKind, WaitingFor};
        let mut state = GameState::new(FormatConfig::standard(), 4, 42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Plargg and Nassari".to_string(),
            Zone::Battlefield,
        );

        // Each player's library: one Land then one Creature (the nonland hit).
        let p0_land = add_library_card(&mut state, PlayerId(0), "P0 Forest", true);
        let p0_hit = add_library_card(&mut state, PlayerId(0), "P0 Beast", false);
        state.players[0].library = crate::im::vector![p0_land, p0_hit];

        let p1_land = add_library_card(&mut state, PlayerId(1), "P1 Mountain", true);
        let p1_hit = add_library_card(&mut state, PlayerId(1), "P1 Goblin", false);
        state.players[1].library = crate::im::vector![p1_land, p1_hit];

        let p2_land = add_library_card(&mut state, PlayerId(2), "P2 Plains", true);
        let p2_hit = add_library_card(&mut state, PlayerId(2), "P2 Soldier", false);
        state.players[2].library = crate::im::vector![p2_land, p2_hit];

        let p3_land = add_library_card(&mut state, PlayerId(3), "P3 Island", true);
        let p3_hit = add_library_card(&mut state, PlayerId(3), "P3 Merfolk", false);
        state.players[3].library = crate::im::vector![p3_land, p3_hit];

        // Sentence 3: "You may cast up to two spells from among the OTHER cards
        // exiled this way without paying their mana costs" — the parser lowers
        // this to a during-resolution free-cast window (ruling 2021-04-16: the
        // spells are cast during the ability's resolution) capped at two casts,
        // with "other" rewritten to `Not(InTrackedSet 0)` over the chosen set.
        let cast_sub = ResolvedAbility::new(
            Effect::FreeCastFromZones {
                count: Some(2),
                max_total_mv: None,
                filter: TargetFilter::And {
                    filters: vec![
                        TargetFilter::ExiledBySource,
                        TargetFilter::Typed(
                            TypedFilter::default()
                                .with_type(TypeFilter::Card)
                                .properties(vec![
                                    FilterProp::Not {
                                        prop: Box::new(FilterProp::InTrackedSet {
                                            id: crate::types::identifiers::TrackedSetId(0),
                                        }),
                                    },
                                    FilterProp::InZone { zone: Zone::Exile },
                                ]),
                        ),
                    ],
                },
                zones: vec![Zone::Exile],
                graveyard_replacement: None,
            },
            vec![],
            source,
            PlayerId(0),
        );

        // Sentence 2: "An opponent chooses a nonland card exiled this way" — the
        // new typed exiled-this-way anaphor shape.
        let mut choose_sub = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: vec![],
                zone_owner: ZoneOwner::AllOwners,
                filter: Some(TargetFilter::And {
                    filters: vec![nonland_filter(), TargetFilter::ExiledBySource],
                }),
                chooser: Chooser::Opponent.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                selection: CardSelectionMode::Chosen,
                constraint: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        choose_sub.sub_ability = Some(Box::new(cast_sub));

        let mut wrapped = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: nonland_filter(),
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        wrapped.player_scope = Some(PlayerFilter::All);
        wrapped.sub_ability = Some(Box::new(choose_sub));

        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &wrapped, &mut events, 0).unwrap();

        // All eight cards are exiled and linked before the detached choose parks.
        for id in &[
            p0_land, p0_hit, p1_land, p1_hit, p2_land, p2_hit, p3_land, p3_hit,
        ] {
            assert_eq!(state.objects[id].zone, Zone::Exile, "{id:?} must be exiled");
        }

        // Pause 1 — CR 608.2d: with three live opponents, the CONTROLLER must
        // first be asked which opponent makes the choice.
        let picker_candidates = match &state.waiting_for {
            WaitingFor::ChooseFromZoneOpponentChooser {
                player, candidates, ..
            } => {
                assert_eq!(
                    *player,
                    PlayerId(0),
                    "the CONTROLLER picks which opponent chooses"
                );
                candidates.clone()
            }
            other => panic!("expected ChooseFromZoneOpponentChooser pause, got {other:?}"),
        };
        let mut sorted_candidates = picker_candidates.clone();
        sorted_candidates.sort();
        assert_eq!(
            sorted_candidates,
            vec![PlayerId(1), PlayerId(2), PlayerId(3)],
            "every live opponent must be offered as the chooser"
        );

        // The controller picks PlayerId(2) as the chooser.
        apply(
            &mut state,
            PlayerId(0),
            GameAction::ChooseZoneOpponentChooser {
                opponent: PlayerId(2),
            },
        )
        .unwrap();

        // Pause 2 — CR 608.2d: the zone choice must belong to the PICKED
        // opponent, offering exactly the four nonland hits (lands filtered).
        let offered = match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice {
                player,
                cards,
                count,
                ..
            } => {
                assert_eq!(*count, 1, "exactly one card is chosen");
                assert_eq!(
                    *player,
                    PlayerId(2),
                    "the zone choice must go to the opponent the controller picked"
                );
                cards.clone()
            }
            other => panic!("expected ChooseFromZoneChoice pause, got {other:?}"),
        };
        let mut offered_sorted = offered.clone();
        offered_sorted.sort();
        let mut expected_hits = vec![p0_hit, p1_hit, p2_hit, p3_hit];
        expected_hits.sort();
        assert_eq!(
            offered_sorted, expected_hits,
            "choice pool must be the nonland hits exiled this way (no lands)"
        );

        // The picked opponent chooses P1's Goblin.
        apply(
            &mut state,
            PlayerId(2),
            GameAction::SelectCards {
                cards: vec![p1_hit],
            },
        )
        .unwrap();

        // Pause 3 — CR 607.2a + ruling 2021-04-16: the free-cast window opens
        // for the CONTROLLER, capped at TWO casts, over "the OTHER cards exiled
        // this way" — the three unchosen hits. The chosen Goblin is excluded by
        // `Not(InTrackedSet 0)` over the freshly-published chosen set, and the
        // lands are excluded by the cast-mode land guard (CR 305.1).
        match &state.waiting_for {
            WaitingFor::CastOffer {
                player,
                kind:
                    CastOfferKind::FreeCastWindow {
                        candidates,
                        remaining_casts,
                        ..
                    },
            } => {
                assert_eq!(
                    *player,
                    PlayerId(0),
                    "the free-cast window belongs to Plargg's controller"
                );
                assert_eq!(
                    *remaining_casts,
                    Some(2),
                    "'up to two spells' — the window is capped at two casts"
                );
                let mut pool = candidates.clone();
                pool.sort();
                let mut expected_pool = vec![p0_hit, p2_hit, p3_hit];
                expected_pool.sort();
                assert_eq!(
                    pool, expected_pool,
                    "cast pool must be the UNCHOSEN hits only (no chosen card, no lands)"
                );
            }
            other => panic!("expected FreeCastWindow cast offer, got {other:?}"),
        }
    }

    /// CR 607.2a two-upkeep regression: "exiled this way" is scoped to THIS
    /// trigger resolution, not the source's lifetime linked-exile ledger. A
    /// linked nonland card left in exile by a PREVIOUS resolution (declined
    /// free cast) must appear in NEITHER the next resolution's opponent choice
    /// pool NOR its free-cast window — `ExiledBySource` alone is the source's
    /// complete live ledger, so without the resolution-scoped member pool the
    /// second window would wrongly offer the first upkeep's leftover.
    #[test]
    fn plargg_second_resolution_excludes_previous_resolutions_leftovers() {
        use crate::types::ability::{CardSelectionMode, Chooser, ZoneOwner};
        use crate::types::game_state::{CastOfferKind, WaitingFor};
        let mut state = GameState::new_two_player(11);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Plargg and Nassari".to_string(),
            Zone::Battlefield,
        );

        // The full sentence-2 + sentence-3 chain, rebuilt per resolution the
        // way the trigger system re-instantiates the ability each upkeep.
        let build_chain = |source: ObjectId| -> ResolvedAbility {
            let cast_sub = ResolvedAbility::new(
                Effect::FreeCastFromZones {
                    count: Some(2),
                    max_total_mv: None,
                    filter: TargetFilter::And {
                        filters: vec![
                            TargetFilter::ExiledBySource,
                            TargetFilter::Typed(
                                TypedFilter::default()
                                    .with_type(TypeFilter::Card)
                                    .properties(vec![
                                        FilterProp::Not {
                                            prop: Box::new(FilterProp::InTrackedSet {
                                                id: crate::types::identifiers::TrackedSetId(0),
                                            }),
                                        },
                                        FilterProp::InZone { zone: Zone::Exile },
                                    ]),
                            ),
                        ],
                    },
                    zones: vec![Zone::Exile],
                    graveyard_replacement: None,
                },
                vec![],
                source,
                PlayerId(0),
            );
            let mut choose_sub = ResolvedAbility::new(
                Effect::ChooseFromZone {
                    count: 1,
                    zone: Zone::Exile,
                    additional_zones: vec![],
                    zone_owner: ZoneOwner::AllOwners,
                    filter: Some(TargetFilter::And {
                        filters: vec![nonland_filter(), TargetFilter::ExiledBySource],
                    }),
                    chooser: Chooser::Opponent.into(),
                    candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                    reciprocal_role: None,
                    gather_role: None,
                    up_to: false,
                    selection: CardSelectionMode::Chosen,
                    constraint: None,
                },
                vec![],
                source,
                PlayerId(0),
            );
            choose_sub.sub_ability = Some(Box::new(cast_sub));
            let mut wrapped = ResolvedAbility::new(
                Effect::ExileFromTopUntil {
                    player: TargetFilter::Controller,
                    until: UntilCondition::NextMatches {
                        count: QuantityExpr::Fixed { value: 1 },
                        filter: nonland_filter(),
                    },
                },
                vec![],
                source,
                PlayerId(0),
            );
            wrapped.player_scope = Some(PlayerFilter::All);
            wrapped.sub_ability = Some(Box::new(choose_sub));
            wrapped
        };

        // UPKEEP 1 — each library holds one nonland hit.
        let p0_old = add_library_card(&mut state, PlayerId(0), "P0 Old Beast", false);
        state.players[0].library = crate::im::vector![p0_old];
        let p1_old = add_library_card(&mut state, PlayerId(1), "P1 Old Goblin", false);
        state.players[1].library = crate::im::vector![p1_old];

        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &build_chain(source), &mut events, 0)
            .unwrap();

        // The lone opponent chooses P1's old Goblin; the window then offers
        // ONLY P0's old Beast (the other card exiled this way).
        apply(
            &mut state,
            PlayerId(1),
            GameAction::SelectCards {
                cards: vec![p1_old],
            },
        )
        .unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind: CastOfferKind::FreeCastWindow { candidates, .. },
                ..
            } => assert_eq!(
                candidates,
                &vec![p0_old],
                "upkeep 1 window offers the other card exiled this way"
            ),
            other => panic!("expected upkeep-1 FreeCastWindow, got {other:?}"),
        }
        // The controller DECLINES — the linked, uncast Beast stays in exile
        // ("If you don't, it remains exiled" has no cleanup for this shape),
        // so the source's live exile-link ledger still carries it.
        apply(
            &mut state,
            PlayerId(0),
            GameAction::FreeCastWindowChoice { selection: None },
        )
        .unwrap();
        assert_eq!(
            state.objects[&p0_old].zone,
            Zone::Exile,
            "the declined card must remain exiled (and linked) after upkeep 1"
        );
        assert!(
            state
                .exile_links
                .iter()
                .any(|link| link.source_id == source && link.exiled_id == p0_old),
            "the declined card must remain linked to the source after upkeep 1 \u{2014} \
             upkeep 2's exclusion is only meaningful if the stale link still exists"
        );

        // UPKEEP 2 — fresh libraries, fresh hits, the same source re-resolves.
        let p0_new = add_library_card(&mut state, PlayerId(0), "P0 New Wurm", false);
        state.players[0].library = crate::im::vector![p0_new];
        let p1_new = add_library_card(&mut state, PlayerId(1), "P1 New Orc", false);
        state.players[1].library = crate::im::vector![p1_new];

        let mut events2 = Vec::new();
        super::super::resolve_ability_chain(&mut state, &build_chain(source), &mut events2, 0)
            .unwrap();

        // The opponent's choice pool is THIS resolution's batch only — the
        // first upkeep's leftovers are linked to the source but were not
        // "exiled this way" now.
        let offered = match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(1));
                cards.clone()
            }
            other => panic!("expected upkeep-2 ChooseFromZoneChoice, got {other:?}"),
        };
        let mut offered_sorted = offered;
        offered_sorted.sort();
        let mut expected = vec![p0_new, p1_new];
        expected.sort();
        assert_eq!(
            offered_sorted, expected,
            "upkeep-2 choice pool must exclude upkeep-1 leftovers"
        );

        // The opponent chooses P1's new Orc; the window must offer ONLY P0's
        // new Wurm. Without the resolution-scoped member pool, the stale
        // still-linked Beast from upkeep 1 would pass `ExiledBySource` +
        // `Not(InTrackedSet)` and be wrongly offered here.
        apply(
            &mut state,
            PlayerId(1),
            GameAction::SelectCards {
                cards: vec![p1_new],
            },
        )
        .unwrap();
        match &state.waiting_for {
            WaitingFor::CastOffer {
                kind: CastOfferKind::FreeCastWindow { candidates, .. },
                ..
            } => {
                assert!(
                    !candidates.contains(&p0_old),
                    "upkeep-2 window must NOT offer upkeep 1's leftover (stale ledger)"
                );
                assert_eq!(
                    candidates,
                    &vec![p0_new],
                    "upkeep-2 window offers exactly this resolution's other hit"
                );
            }
            other => panic!("expected upkeep-2 FreeCastWindow, got {other:?}"),
        }
    }

    /// CR 608.2d two-player regression: with exactly ONE live opponent there is
    /// nothing for the controller to decide, so the opponent-picker pause must
    /// be skipped and the zone choice presented directly to that opponent.
    #[test]
    fn plargg_two_player_skips_the_opponent_picker_pause() {
        use crate::types::ability::{CardSelectionMode, Chooser, ZoneOwner};
        use crate::types::game_state::WaitingFor;
        let mut state = GameState::new_two_player(7);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Plargg and Nassari".to_string(),
            Zone::Battlefield,
        );

        let p0_hit = add_library_card(&mut state, PlayerId(0), "P0 Beast", false);
        state.players[0].library = crate::im::vector![p0_hit];
        let p1_hit = add_library_card(&mut state, PlayerId(1), "P1 Goblin", false);
        state.players[1].library = crate::im::vector![p1_hit];

        let mut choose_sub = ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Exile,
                additional_zones: vec![],
                zone_owner: ZoneOwner::AllOwners,
                filter: Some(TargetFilter::And {
                    filters: vec![nonland_filter(), TargetFilter::ExiledBySource],
                }),
                chooser: Chooser::Opponent.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                selection: CardSelectionMode::Chosen,
                constraint: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        choose_sub.sub_ability = None;

        let mut wrapped = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: nonland_filter(),
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        wrapped.player_scope = Some(PlayerFilter::All);
        wrapped.sub_ability = Some(Box::new(choose_sub));

        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &wrapped, &mut events, 0).unwrap();

        // No picker pause — the single opponent gets the zone choice directly.
        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice { player, .. } => {
                assert_eq!(
                    *player,
                    PlayerId(1),
                    "the lone opponent must be the chooser without a picker pause"
                );
            }
            other => {
                panic!("expected a direct ChooseFromZoneChoice with one opponent, got {other:?}")
            }
        }
    }

    /// CR 608.2 + CR 111.2: Akroan Horse-shape — `Effect::Token` with
    /// `owner: TargetFilter::Controller` under `player_scope: Opponent`
    /// rebinds Controller per-iteration so each opponent owns the token they
    /// create. Pinning regression test for the per-iterating-player Token
    /// owner rebind path that already works through the existing
    /// `scoped.controller = *pid` rebinding at `resolve_ability_chain`'s
    /// player_scope iteration loop.
    #[test]
    fn akroan_horse_each_opponent_creates_token_per_opponent_ownership() {
        use crate::types::ability::PtValue;
        use crate::types::mana::ManaColor;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Akroan Horse".to_string(),
            Zone::Battlefield,
        );

        let mut ability = ResolvedAbility::new(
            Effect::Token {
                attack_requirement: None,
                enters_blocking: None,
                name: "Soldier".to_string(),
                power: PtValue::Fixed(1),
                toughness: PtValue::Fixed(1),
                types: vec!["Creature".to_string(), "Soldier".to_string()],
                colors: vec![ManaColor::White],
                keywords: vec![],
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                owner: TargetFilter::Controller,
                attach_to: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                supertypes: vec![],
                static_abilities: vec![],
                enter_with_counters: vec![],
                additional_members: Vec::new(),
            },
            vec![],
            source,
            PlayerId(0),
        );
        ability.player_scope = Some(PlayerFilter::Opponent);

        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // Two soldier tokens should exist — one owned by each opponent.
        let tokens: Vec<_> = state
            .battlefield
            .iter()
            .filter_map(|id| state.objects.get(id))
            .filter(|object| object.is_token && object.name == "Soldier")
            .map(|object| (object.owner, object.controller))
            .collect();
        assert_eq!(
            tokens.len(),
            2,
            "expected 2 soldier tokens, got {:?}",
            tokens
        );
        let mut owners: Vec<PlayerId> = tokens.iter().map(|(o, _)| *o).collect();
        owners.sort();
        assert_eq!(
            owners,
            vec![PlayerId(1), PlayerId(2)],
            "tokens should be owned by each opponent (PlayerId(1), PlayerId(2)), got {:?}",
            tokens
        );
        // Controller matches owner: token controller = scoped controller per CR 111.2.
        for (owner, controller) in &tokens {
            assert_eq!(owner, controller, "token controller should match its owner");
        }
        // Akroan Horse's controller (PlayerId(0)) should not own any of the tokens.
        assert!(
            !tokens.iter().any(|(owner, _)| *owner == PlayerId(0)),
            "Akroan controller should not own any of the tokens"
        );
    }

    /// Helper: add a card to a player's library with a specific generic mana
    /// value contribution (CR 202.3 — generic only, no shards, so mana value
    /// equals `generic_cost`).
    fn add_library_card_with_mv(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        generic_cost: u32,
    ) -> ObjectId {
        let card_id = CardId(state.next_object_id);
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Library);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.mana_cost = ManaCost::generic(generic_cost);
        id
    }

    /// CR 202.3 + CR 107.3e: Tasha's Hideous Laughter mainline — exile from
    /// the top of an opponent's library until the cumulative mana value of
    /// the exiled cards reaches 20. Library has cards summing to exactly 20
    /// across the first three cards; the fourth card must remain in library.
    #[test]
    fn cumulative_threshold_stops_when_running_sum_reaches_threshold() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Tasha's Hideous Laughter".to_string(),
            Zone::Battlefield,
        );

        // Mana values 8 + 7 + 5 = 20 (≥ 20 reached on third); fourth (4) untouched.
        let c1 = add_library_card_with_mv(&mut state, PlayerId(0), "Eight", 8);
        let c2 = add_library_card_with_mv(&mut state, PlayerId(0), "Seven", 7);
        let c3 = add_library_card_with_mv(&mut state, PlayerId(0), "Five", 5);
        let c4 = add_library_card_with_mv(&mut state, PlayerId(0), "Four", 4);
        state.players[0].library = crate::im::vector![c1, c2, c3, c4];

        let ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::CumulativeThreshold {
                    property: ObjectProperty::ManaValue,
                    comparator: Comparator::GE,
                    threshold: QuantityExpr::Fixed { value: 20 },
                },
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        for &id in &[c1, c2, c3] {
            assert_eq!(
                state.objects.get(&id).unwrap().zone,
                Zone::Exile,
                "card with cumulative-MV contribution should be exiled"
            );
        }
        assert_eq!(
            state.objects.get(&c4).unwrap().zone,
            Zone::Library,
            "card after the threshold was reached should remain in the library"
        );
    }

    /// CR 107.3a: an X threshold reads the X announced for the resolving
    /// ability. No printed card parses an X threshold, so this drives the
    /// resolver directly.
    #[test]
    fn cumulative_threshold_reads_the_announced_x() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "X Threshold".to_string(),
            Zone::Battlefield,
        );
        let c1 = add_library_card_with_mv(&mut state, PlayerId(0), "Three", 3);
        let c2 = add_library_card_with_mv(&mut state, PlayerId(0), "Four", 4);
        let c3 = add_library_card_with_mv(&mut state, PlayerId(0), "Five", 5);
        state.players[0].library = crate::im::vector![c1, c2, c3];

        let mut ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::CumulativeThreshold {
                    property: ObjectProperty::ManaValue,
                    comparator: Comparator::GE,
                    threshold: QuantityExpr::Ref {
                        qty: crate::types::ability::QuantityRef::Variable {
                            name: "X".to_string(),
                        },
                    },
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        ability.chosen_x = Some(7);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // 3 + 4 = 7 reaches X = 7; with X read as zero only the first card moves.
        assert_eq!(state.objects[&c1].zone, Zone::Exile);
        assert_eq!(state.objects[&c2].zone, Zone::Exile);
        assert_eq!(state.objects[&c3].zone, Zone::Library);
    }

    /// CR 202.3 + CR 107.3e: When the library cannot reach the threshold even
    /// after exiling every card, the loop terminates naturally with the entire
    /// library exiled. Tasha's Hideous Laughter against a small deck.
    #[test]
    fn cumulative_threshold_exhausts_library_when_threshold_unreachable() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Tasha's Hideous Laughter".to_string(),
            Zone::Battlefield,
        );

        // Total MV = 1 + 2 = 3; threshold 20 unreachable.
        let c1 = add_library_card_with_mv(&mut state, PlayerId(0), "One", 1);
        let c2 = add_library_card_with_mv(&mut state, PlayerId(0), "Two", 2);
        state.players[0].library = crate::im::vector![c1, c2];

        let ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::CumulativeThreshold {
                    property: ObjectProperty::ManaValue,
                    comparator: Comparator::GE,
                    threshold: QuantityExpr::Fixed { value: 20 },
                },
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.players[0].library.is_empty(),
            "library should be fully exiled when threshold is unreachable"
        );
        for &id in &[c1, c2] {
            assert_eq!(state.objects.get(&id).unwrap().zone, Zone::Exile);
        }
    }

    /// CR 608.2 + CR 202.3: Tasha multiplayer — `player_scope: Opponent`
    /// drives per-opponent iteration; each opponent independently exiles from
    /// their own library until that player's running cumulative mana value
    /// satisfies the threshold. One opponent's accumulated value must not
    /// affect another's.
    #[test]
    fn cumulative_threshold_each_opponent_resolves_independently() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Tasha's Hideous Laughter".to_string(),
            Zone::Battlefield,
        );

        // Opponent 1 hits threshold on the second card (10 + 10 = 20).
        let p1_a = add_library_card_with_mv(&mut state, PlayerId(1), "P1 Ten A", 10);
        let p1_b = add_library_card_with_mv(&mut state, PlayerId(1), "P1 Ten B", 10);
        let p1_unreached = add_library_card_with_mv(&mut state, PlayerId(1), "P1 Six", 6);
        state.players[1].library = crate::im::vector![p1_a, p1_b, p1_unreached];

        // Opponent 2 hits threshold on the third card (8 + 8 + 8 = 24 ≥ 20).
        let p2_a = add_library_card_with_mv(&mut state, PlayerId(2), "P2 Eight A", 8);
        let p2_b = add_library_card_with_mv(&mut state, PlayerId(2), "P2 Eight B", 8);
        let p2_c = add_library_card_with_mv(&mut state, PlayerId(2), "P2 Eight C", 8);
        let p2_unreached = add_library_card_with_mv(&mut state, PlayerId(2), "P2 Two", 2);
        state.players[2].library = crate::im::vector![p2_a, p2_b, p2_c, p2_unreached];

        // Controller (PlayerId(0)) library must be untouched.
        let p0_card = add_library_card_with_mv(&mut state, PlayerId(0), "P0 One", 1);
        state.players[0].library = crate::im::vector![p0_card];

        let mut wrapped = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::CumulativeThreshold {
                    property: ObjectProperty::ManaValue,
                    comparator: Comparator::GE,
                    threshold: QuantityExpr::Fixed { value: 20 },
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        wrapped.player_scope = Some(PlayerFilter::Opponent);

        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &wrapped, &mut events, 0).unwrap();

        // Controller library untouched.
        assert_eq!(
            state.objects.get(&p0_card).unwrap().zone,
            Zone::Library,
            "controller library must not be exiled"
        );

        // Opponent 1: first two exiled, third remains.
        assert_eq!(state.objects.get(&p1_a).unwrap().zone, Zone::Exile);
        assert_eq!(state.objects.get(&p1_b).unwrap().zone, Zone::Exile);
        assert_eq!(
            state.objects.get(&p1_unreached).unwrap().zone,
            Zone::Library,
            "opponent 1's third card should remain — independent threshold"
        );

        // Opponent 2: first three exiled, fourth remains.
        assert_eq!(state.objects.get(&p2_a).unwrap().zone, Zone::Exile);
        assert_eq!(state.objects.get(&p2_b).unwrap().zone, Zone::Exile);
        assert_eq!(state.objects.get(&p2_c).unwrap().zone, Zone::Exile);
        assert_eq!(
            state.objects.get(&p2_unreached).unwrap().zone,
            Zone::Library,
            "opponent 2's fourth card should remain — independent threshold"
        );
    }

    /// Cumulative-threshold sub-ability dispatch: in the `CumulativeThreshold`
    /// arm there is no single hit card, but the resolver must still run the
    /// sub_ability chain (with the original target list intact) so that
    /// follow-up sentences like Improvisation Capstone's "You may cast any
    /// number of spells from among them" reach their resolver. The
    /// `EffectKind::EffectResolved` event for the sub-ability is the
    /// observable signal that the chain ran.
    #[test]
    fn cumulative_threshold_runs_sub_ability_chain() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Improvisation Capstone".to_string(),
            Zone::Battlefield,
        );

        let c1 = add_library_card_with_mv(&mut state, PlayerId(0), "Two", 2);
        let c2 = add_library_card_with_mv(&mut state, PlayerId(0), "Two B", 2);
        state.players[0].library = crate::im::vector![c1, c2];

        // Sub-ability is a trivial Scry 1 — easy to detect by EffectResolved
        // kind because it doesn't depend on target legality.
        let sub = ResolvedAbility::new(
            Effect::Scry {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut ability = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::CumulativeThreshold {
                    property: ObjectProperty::ManaValue,
                    comparator: Comparator::GE,
                    threshold: QuantityExpr::Fixed { value: 4 },
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(sub));

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Both cards exiled (2 + 2 = 4 ≥ 4).
        assert_eq!(state.objects.get(&c1).unwrap().zone, Zone::Exile);
        assert_eq!(state.objects.get(&c2).unwrap().zone, Zone::Exile);

        // Sub-ability ran — there should be a Scry resolution event.
        let sub_kinds: Vec<EffectKind> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::EffectResolved { kind, .. } => Some(*kind),
                _ => None,
            })
            .collect();
        assert!(
            sub_kinds.contains(&EffectKind::Scry),
            "sub_ability (Scry) must run for CumulativeThreshold even though no hit card was injected; got events kinds {sub_kinds:?}"
        );
    }

    // --- Jodah, the Unifier (#5277 + #5292) ---------------------------------

    /// A legendary-supertype nonland filter — the simplified `NextMatches`
    /// predicate the hand-built Jodah fixtures use (the real card additionally
    /// requires `mana value < CostPaidObject`, threaded only through the full
    /// trigger; the shape assertion in `jodah_parse_lowers_the_rest_cleanup`
    /// pins the verbatim parse so these fixtures cannot drift).
    fn legendary_nonland_filter() -> TargetFilter {
        TargetFilter::And {
            filters: vec![
                nonland_filter(),
                TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::HasSupertype {
                        value: Supertype::Legendary,
                    },
                ])),
            ],
        }
    }

    /// The normalized "put the rest on the bottom" cleanup target: every card
    /// this ability exiled EXCEPT the ParentTarget hit (declined hit stays in
    /// exile). Mirrors `normalize_exile_until_hit_bottom_cleanup`.
    fn jodah_rest_cleanup_target() -> TargetFilter {
        TargetFilter::And {
            filters: vec![
                TargetFilter::ExiledBySource,
                TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::DistinctFrom {
                        reference: Box::new(TargetFilter::ParentTarget),
                    },
                ])),
            ],
        }
    }

    /// Build a Jodah trigger chain in the NORMALIZED parser shape:
    /// `ExileFromTopUntil { NextMatches(legendary nonland) }`
    ///   → optional `CastFromZone { ParentTarget, DuringResolution }`
    ///       sub = cleanup, else = cleanup (both "put the rest on the bottom").
    fn jodah_chain(source: ObjectId) -> ResolvedAbility {
        let cleanup = ResolvedAbility::new(
            Effect::PutAtLibraryPosition {
                target: jodah_rest_cleanup_target(),
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Bottom,
                arranger: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut cast = ResolvedAbility::new(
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
            vec![],
            source,
            PlayerId(0),
        );
        cast.optional = true;
        cast.sub_link = SubAbilityLink::SequentialSibling;
        cast.sub_ability = Some(Box::new(cleanup.clone()));
        cast.else_ability = Some(Box::new(cleanup));

        let mut head = ResolvedAbility::new(
            Effect::ExileFromTopUntil {
                player: TargetFilter::Controller,
                until: UntilCondition::NextMatches {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: legendary_nonland_filter(),
                },
            },
            vec![],
            source,
            PlayerId(0),
        );
        head.sub_ability = Some(Box::new(cast));
        head
    }

    fn add_legendary_library_card(state: &mut GameState, owner: PlayerId, name: &str) -> ObjectId {
        let id = add_library_card(state, owner, name, false);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .supertypes
            .push(Supertype::Legendary);
        id
    }

    /// (a) #5277 — no hit: the library holds only nonmatching cards. The loop
    /// exhausts the library, no legendary is exiled, and the "cast that card"
    /// link is skipped — but the "put the rest on the bottom" cleanup MUST still
    /// run so every exiled card returns to the library. Pre-fix the whole pile
    /// was stranded in exile and the player decked out.
    ///
    /// Discriminating assertion: `library.len() == N` after resolution. Revert
    /// the runtime no-hit branch and all N cards stay in `Zone::Exile`.
    #[test]
    fn jodah_no_hit_returns_all_exiled_cards_to_library() {
        let orders: std::collections::BTreeSet<_> = [4, 19, 42, 93, 101, 109, 211, 495]
            .into_iter()
            .map(jodah_no_hit_library_order)
            .collect();
        assert!(
            orders.len() > 1,
            "Jodah must randomize the exhausted library"
        );
    }

    fn jodah_no_hit_library_order(seed: u64) -> Vec<ObjectId> {
        let mut state = GameState::new_two_player(seed);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Jodah, the Unifier".to_string(),
            Zone::Battlefield,
        );

        // Four nonlegendary creatures — none satisfy the legendary predicate.
        let c1 = add_library_card(&mut state, PlayerId(0), "Bear One", false);
        let c2 = add_library_card(&mut state, PlayerId(0), "Bear Two", false);
        let c3 = add_library_card(&mut state, PlayerId(0), "Bear Three", false);
        let c4 = add_library_card(&mut state, PlayerId(0), "Bear Four", false);
        let all = [c1, c2, c3, c4];
        state.players[0].library = crate::im::vector![c1, c2, c3, c4];

        let ability = jodah_chain(source);
        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // Reach-guard: the exile-until loop genuinely ran (no early
        // short-circuit) — every card left the library at least momentarily and
        // no legendary hit was recorded.
        assert!(
            state.stack.is_empty(),
            "no hit means nothing should be cast onto the stack"
        );

        // Discriminating: every exiled card is back in the library, none stranded.
        for &id in &all {
            assert_eq!(
                state.objects.get(&id).unwrap().zone,
                Zone::Library,
                "no-hit cleanup must return {id:?} to the library, not strand it in exile"
            );
        }
        assert_eq!(
            state.players[0].library.len(),
            all.len(),
            "the entire library must be reconstituted (bottom-in-random-order into empty library)"
        );
        for &id in &all {
            assert!(
                state.players[0].library.contains(&id),
                "library membership must include {id:?}"
            );
        }
        assert!(
            !state.exile.contains(&c1) && !state.exile.contains(&c4),
            "no exiled card may remain stranded in the exile zone"
        );
        state.players[0].library.iter().copied().collect()
    }

    /// (b) Hit + accept: library = [miss, miss, legendary hit, unreached]. The
    /// loop stops at the legendary hit. Accepting casts it during resolution;
    /// the misses go to the bottom and the unreached card is untouched.
    #[test]
    fn jodah_hit_accept_casts_hit_and_returns_misses() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Jodah, the Unifier".to_string(),
            Zone::Battlefield,
        );

        let miss_a = add_library_card(&mut state, PlayerId(0), "Bear A", false);
        let miss_b = add_library_card(&mut state, PlayerId(0), "Bear B", false);
        let hit = add_legendary_library_card(&mut state, PlayerId(0), "Legendary Hit");
        let unreached = add_library_card(&mut state, PlayerId(0), "Unreached", false);
        state.players[0].library = crate::im::vector![miss_a, miss_b, hit, unreached];

        let ability = jodah_chain(source);
        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        assert!(
            matches!(
                state.waiting_for,
                crate::types::game_state::WaitingFor::OptionalEffectChoice { .. }
            ),
            "the hit must offer an optional cast prompt; got {:?}",
            state.waiting_for
        );

        apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: true },
        )
        .unwrap();

        // The accepted hit is cast during resolution — it is on the stack.
        assert_eq!(
            state.objects[&hit].zone,
            Zone::Stack,
            "accepting the free cast must put the legendary hit on the stack; zone={:?}",
            state.objects[&hit].zone
        );
        // Misses returned to the library bottom.
        assert_eq!(state.objects[&miss_a].zone, Zone::Library);
        assert_eq!(state.objects[&miss_b].zone, Zone::Library);
        assert!(state.players[0].library.contains(&miss_a));
        assert!(state.players[0].library.contains(&miss_b));
        // Unreached card never left the library.
        assert_eq!(state.objects[&unreached].zone, Zone::Library);
        assert!(state.players[0].library.contains(&unreached));
    }

    /// (c) Hit + decline (the discriminating Jodah-vs-Chaos-Wand case): the
    /// declined legendary hit REMAINS IN EXILE (Scryfall ruling), while the
    /// misses are put on the bottom. The `DistinctFrom { ParentTarget }` leg of
    /// the cleanup excludes the declined hit from the sweep.
    ///
    /// Discriminating assertion: `hit.zone == Zone::Exile` after decline. Revert
    /// the `filter_refs_parent_target` extension (so the decline branch stops
    /// inheriting the hit target) and the hit is swept back to the library.
    #[test]
    fn jodah_hit_decline_leaves_hit_in_exile_returns_misses() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Jodah, the Unifier".to_string(),
            Zone::Battlefield,
        );

        let miss = add_library_card(&mut state, PlayerId(0), "Bear Miss", false);
        let hit = add_legendary_library_card(&mut state, PlayerId(0), "Legendary Hit");
        let unreached = add_library_card(&mut state, PlayerId(0), "Unreached", false);
        state.players[0].library = crate::im::vector![miss, hit, unreached];

        let ability = jodah_chain(source);
        let mut events = Vec::new();
        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: false },
        )
        .unwrap();

        // Discriminating: the declined hit stays in exile.
        assert_eq!(
            state.objects[&hit].zone,
            Zone::Exile,
            "a declined Jodah hit must REMAIN in exile (ruling), not return to the library"
        );
        assert!(
            !state.players[0].library.contains(&hit),
            "the declined hit must not be swept to the library bottom"
        );
        // The miss is returned to the library bottom.
        assert_eq!(state.objects[&miss].zone, Zone::Library);
        assert!(state.players[0].library.contains(&miss));
        // Unreached card untouched.
        assert_eq!(state.objects[&unreached].zone, Zone::Library);
        assert!(state.players[0].library.contains(&unreached));
        let remains_linked = |state: &GameState| {
            state.exile_links.iter().any(|link| {
                link.exiled_id == hit
                    && link.source_id == source
                    && link.kind == crate::types::game_state::ExileLinkKind::TrackedBySource
            })
        };
        assert!(remains_linked(&state));
        state.players[0].library.clear();
        super::super::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();
        assert_eq!(state.objects[&hit].zone, Zone::Exile);
        assert!(remains_linked(&state));
    }

    /// (d) Parser shape: Jodah's verbatim Oracle text lowers to the normalized
    /// chain — the cast's cleanup (both `sub_ability` and `else_ability`)
    /// targets `And { ExiledBySource, DistinctFrom { ParentTarget } }` with
    /// position Bottom. Positive reach-guard: zero `Unimplemented` effects in the
    /// parsed trigger chain. Pins the hand-built fixtures above against drift.
    #[test]
    fn jodah_parse_lowers_the_rest_cleanup() {
        let parsed = crate::parser::parse_oracle_text(
            "Legendary creatures you control get +X/+X, where X is the number of legendary creatures you control.\n\
             Whenever you cast a legendary spell from your hand, exile cards from the top of your library until you exile a legendary nonland card with lesser mana value. You may cast that card without paying its mana cost. Put the rest on the bottom of your library in a random order.",
            "Jodah, the Unifier",
            &[],
            &["Legendary".to_string(), "Creature".to_string()],
            &[],
        );

        let exec = parsed
            .triggers
            .iter()
            .find_map(|t| t.execute.as_ref())
            .filter(|e| matches!(&*e.effect, Effect::ExileFromTopUntil { .. }))
            .expect("Jodah exile-from-top-until trigger must parse");

        // head → cast → cleanup.
        assert!(
            matches!(
                &*exec.effect,
                Effect::ExileFromTopUntil {
                    until: UntilCondition::NextMatches { .. },
                    ..
                }
            ),
            "head must be ExileFromTopUntil {{ NextMatches }}"
        );
        let cast = exec.sub_ability.as_deref().expect("cast sub-ability");
        assert!(cast.optional, "the cast must be optional (you MAY cast)");
        assert!(
            matches!(
                &*cast.effect,
                Effect::CastFromZone {
                    target: TargetFilter::ParentTarget,
                    ..
                }
            ),
            "cast must target the ParentTarget hit, got {:?}",
            cast.effect
        );

        // Both the mainline cleanup and the decline else must be the normalized
        // "put the rest on the bottom" form.
        let expect_rest_cleanup = |ab: &AbilityDefinition, label: &str| {
            let Effect::PutAtLibraryPosition {
                target, position, ..
            } = &*ab.effect
            else {
                panic!("{label} must be PutAtLibraryPosition, got {:?}", ab.effect);
            };
            assert!(
                matches!(position, LibraryPosition::Bottom),
                "{label} must place on the bottom"
            );
            assert_eq!(
                target,
                &jodah_rest_cleanup_target(),
                "{label} target must be And {{ ExiledBySource, DistinctFrom {{ ParentTarget }} }}"
            );
        };
        expect_rest_cleanup(
            cast.sub_ability.as_deref().expect("cleanup sub-ability"),
            "cleanup sub_ability",
        );
        expect_rest_cleanup(
            cast.else_ability
                .as_deref()
                .expect("cleanup wired as else_ability for the decline path"),
            "cleanup else_ability",
        );

        // Positive reach-guard: no Unimplemented anywhere in the trigger chain.
        fn has_unimplemented(ab: &AbilityDefinition) -> bool {
            matches!(&*ab.effect, Effect::Unimplemented { .. })
                || ab.sub_ability.as_deref().is_some_and(has_unimplemented)
                || ab.else_ability.as_deref().is_some_and(has_unimplemented)
        }
        assert!(
            !has_unimplemented(exec),
            "the Jodah trigger chain must contain no Unimplemented effects"
        );
    }

    fn counted_until(count: i32) -> Effect {
        Effect::ExileFromTopUntil {
            player: TargetFilter::Controller,
            until: UntilCondition::NextMatches {
                filter: nonland_filter(),
                count: QuantityExpr::Fixed { value: count },
            },
        }
    }

    /// The hand-off a counted loop's sub-ability sees: "put them into your hand".
    fn hits_to_hand() -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Exile),
                destination: Zone::Hand,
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
            ObjectId(100),
            PlayerId(0),
        )
    }

    fn counted_source(state: &mut GameState) -> ObjectId {
        create_object(
            state,
            CardId(100),
            PlayerId(0),
            "Counted Source".to_string(),
            Zone::Battlefield,
        )
    }

    /// CR 608.2c: "until you exile two nonland cards" passes the first match,
    /// stops on the second, and hands BOTH matches to the next instruction.
    #[test]
    fn counted_loop_stops_on_the_nth_match_and_hands_on_every_match() {
        let mut state = GameState::new_two_player(42);
        let source = counted_source(&mut state);
        let land = add_library_card(&mut state, PlayerId(0), "Forest", true);
        let first = add_library_card(&mut state, PlayerId(0), "First Bear", false);
        let second = add_library_card(&mut state, PlayerId(0), "Second Bear", false);
        let unreached = add_library_card(&mut state, PlayerId(0), "Unreached Bear", false);
        state.players[0].library = crate::im::vector![land, first, second, unreached];

        let mut ability = ResolvedAbility::new(counted_until(2), vec![], source, PlayerId(0));
        ability.sub_ability = Some(Box::new(hits_to_hand()));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&land].zone, Zone::Exile);
        assert_eq!(state.objects[&first].zone, Zone::Hand);
        assert_eq!(state.objects[&second].zone, Zone::Hand);
        assert_eq!(state.objects[&unreached].zone, Zone::Library);
    }

    /// CR 608.2c: with fewer matches than the count, the loop runs out of
    /// library and hands on the matches it found.
    #[test]
    fn counted_loop_hands_on_the_matches_found_when_the_library_runs_out() {
        let mut state = GameState::new_two_player(42);
        let source = counted_source(&mut state);
        let land = add_library_card(&mut state, PlayerId(0), "Forest", true);
        let only = add_library_card(&mut state, PlayerId(0), "Only Bear", false);
        let last_land = add_library_card(&mut state, PlayerId(0), "Mountain", true);
        state.players[0].library = crate::im::vector![land, only, last_land];

        let mut ability = ResolvedAbility::new(counted_until(2), vec![], source, PlayerId(0));
        ability.sub_ability = Some(Box::new(hits_to_hand()));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&only].zone, Zone::Hand);
        assert_eq!(state.objects[&land].zone, Zone::Exile);
        assert_eq!(state.objects[&last_land].zone, Zone::Exile);
        assert!(state.players[0].library.is_empty());
    }

    /// CR 608.2c: a count of zero is met before the first card moves.
    #[test]
    fn counted_loop_with_a_zero_count_exiles_nothing() {
        let mut state = GameState::new_two_player(42);
        let source = counted_source(&mut state);
        let land = add_library_card(&mut state, PlayerId(0), "Forest", true);
        let bear = add_library_card(&mut state, PlayerId(0), "Bear", false);
        state.players[0].library = crate::im::vector![land, bear];

        let ability = ResolvedAbility::new(counted_until(0), vec![], source, PlayerId(0));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&land].zone, Zone::Library);
        assert_eq!(state.objects[&bear].zone, Zone::Library);
        // Yes-partner: the same board with a count of one exiles down to the bear.
        let ability = ResolvedAbility::new(counted_until(1), vec![], source, PlayerId(0));
        resolve(&mut state, &ability, &mut events).unwrap();
        assert_eq!(state.objects[&bear].zone, Zone::Exile);
    }

    /// CR 616.1 + CR 608.2c: a loop paused for a replacement choice keeps the
    /// matches it already found, so the resumed loop stops on the count.
    #[test]
    fn a_resumed_counted_loop_keeps_the_matches_found_before_the_pause() {
        let mut state = GameState::new_two_player(42);
        let source = counted_source(&mut state);
        let first = add_library_card(&mut state, PlayerId(0), "First Bear", false);
        let paused = add_library_card(&mut state, PlayerId(0), "Paused Bear", false);
        let unreached = add_library_card(&mut state, PlayerId(0), "Unreached Bear", false);
        state.players[0].library = crate::im::vector![unreached];
        // The first match was exiled before the pause; the paused card's
        // replacement-resolved move already put it into exile.
        for id in [first, paused] {
            let mut events = Vec::new();
            crate::game::zones::move_to_zone(&mut state, id, Zone::Exile, &mut events);
        }
        state.pending_exile_from_top_until = Some(Box::new(
            crate::types::game_state::PendingExileFromTopUntil {
                pending_card: paused,
                remaining: vec![unreached],
                linked_batch: Vec::new(),
                cumulative: 0,
                hits: vec![first],
            },
        ));

        let mut ability = ResolvedAbility::new(counted_until(2), vec![], source, PlayerId(0));
        ability.sub_ability = Some(Box::new(hits_to_hand()));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&first].zone, Zone::Hand);
        assert_eq!(state.objects[&paused].zone, Zone::Hand);
        assert_eq!(state.objects[&unreached].zone, Zone::Library);
    }
}
