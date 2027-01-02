use crate::types::ability::{
    CastingPermission, Effect, EffectError, EffectKind, PermissionGrantee,
    PlayPermissionInvalidation, ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::identifiers::{ObjectId, TrackedSetId};
use crate::types::player::PlayerId;

#[cfg(test)]
use crate::game::casting::{can_pay_cost_after_auto_tap, spell_objects_available_to_cast};
#[cfg(test)]
use crate::types::ability::{AbilityDefinition, AbilityKind, ManaSpendPermission, QuantityExpr};
#[cfg(test)]
use crate::types::card_type::CoreType;
#[cfg(test)]
use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
#[cfg(test)]
use std::sync::Arc;

/// CR 608.2h + CR 108.3: the player `grantee` binds to for `obj_id`, fixed once at resolution;
/// `ObjectOwner` binds each object's owner and `ObjectExiler` its recorded exiling player,
/// the others one player for the whole resolution.
/// `None` when a `TriggeringSourceController` grant has no triggering object to read: no
/// player is granted rather than a stand-in.
pub(crate) fn resolve_grantee(
    state: &GameState,
    ability: &ResolvedAbility,
    grantee: PermissionGrantee,
    obj_id: ObjectId,
) -> Option<PlayerId> {
    match grantee {
        PermissionGrantee::AbilityController => Some(ability.controller),
        PermissionGrantee::ParentTargetController => Some(
            ability
                .targets
                .iter()
                .find_map(|t| match t {
                    TargetRef::Player(pid) => Some(*pid),
                    TargetRef::Object(_) => None,
                })
                .unwrap_or(ability.controller),
        ),
        PermissionGrantee::ObjectOwner => Some(
            state
                .objects
                .get(&obj_id)
                .map_or(ability.controller, |o| o.owner),
        ),
        // CR 406.3a + CR 608.2c: the player who performed this object's exile.
        // An unattributed exile grants nobody rather than a stand-in.
        PermissionGrantee::ObjectExiler => state.objects.get(&obj_id)?.exiled_by,
        // CR 603.2 + CR 109.4: the controller of the object that caused the
        // trigger, through the event-context authority (CR 608.2h fallback).
        PermissionGrantee::TriggeringSourceController => {
            match crate::game::targeting::resolve_event_context_target(
                state,
                &TargetFilter::TriggeringSourceController,
                ability.source_id,
            )? {
                TargetRef::Player(player) => Some(player),
                TargetRef::Object(_) => None,
            }
        }
    }
}

/// Grant a CastingPermission to the target object (CR 604.6).
///
/// Implements permissions that modify where/how a card can be cast. Building block
/// for Airbending, Foretell, Suspend, and similar "cast from exile" mechanics.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (permission, target_filter, grantee) = match &ability.effect {
        Effect::GrantCastingPermission {
            permission,
            target,
            grantee,
        } => (permission.clone(), target, *grantee),
        _ => return Err(EffectError::MissingParam("permission".to_string())),
    };

    // CR 608.2c (issue #323 class): intrinsic permission targets (`SelfRef`
    // and tracked-set anaphora) resolve from their own filter regardless of
    // `ability.targets`. Short-circuit BEFORE the chosen-targets fallback so
    // chained grants don't inherit parent targets via
    // `effects::mod.rs::resolve_ability_chain`.
    let (target_ids, tracked_set_group): (Vec<_>, Option<TrackedSetId>) = match target_filter {
        // CR 400.7: Plot's cost exiles the card before the incarnation is
        // captured, so the exiled card is still the current source here.
        TargetFilter::SelfRef => (ability.self_ref_binding(state).into_iter().collect(), None),
        // CR 608.2c: The `TrackedSetId(0)` sentinel binds to the highest tracked
        // set id — the set the immediately preceding effect in this chain
        // published. Empty sets are *not* skipped: an empty current set means
        // the preceding effect affected nothing, not "fall back to a stale
        // set." This deliberately differs from `targeting::latest_tracked_set_id`
        // (which skips empties for inline "from among the milled cards"
        // continuations) — see the regression test
        // `tracked_set_sentinel_does_not_reuse_prior_non_empty_set_when_current_move_is_empty`.
        // CR 700.2 + CR 608.2c: "highest id" == "the set the currently-resolving
        // instruction published" — the ordering argument is written once, on
        // `effects::publish_tracked_set`. Deliberately not routed through
        // `targeting::resolve_tracked_set_id`: that authority SKIPS empty sets, and
        // under mode scoping not skipping is the correct semantics here.
        // CR 731.3c + CR 608.2c (D7, B1): the highest-id binding is the chain
        // rung only when it is `chain_tracked_set_id` (`targeting::chain_rung_root`);
        // then E1's static count over this grant's own chain decides the finding.
        // Any other binding finds raw members.
        #[expect(clippy::disallowed_methods, reason = "latest tracked set id")]
        TargetFilter::TrackedSet {
            id: TrackedSetId(0),
        } => state
            .tracked_object_sets
            .keys()
            .max_by_key(|id| id.0)
            .map(|id| {
                (
                    crate::game::merge::tracked_set_found_objects(state, *id, Some(ability), None),
                    Some(*id),
                )
            })
            .unwrap_or_default(),
        TargetFilter::TrackedSet { id } => (
            crate::game::merge::tracked_set_found_objects(state, *id, Some(ability), None),
            Some(*id),
        ),
        TargetFilter::ParentTarget => {
            let ids: Vec<_> = ability
                .targets
                .iter()
                .filter_map(|target| match target {
                    TargetRef::Object(obj_id) => Some(*obj_id),
                    TargetRef::Player(_) => None,
                })
                .collect();
            // CR 608.2c: an anaphoric "it"/"this card" with no explicit target
            // slot (e.g. The Foretold Soldier — "exile it ... it becomes
            // foretold") binds to the ability's own source, which the preceding
            // chained ChangeZone left in the new zone (the engine preserves the
            // ObjectId across zone moves). Guarded on the empty case so grants
            // that carry explicit object targets (plotted / PlayFromExile) are
            // unaffected.
            if ids.is_empty() {
                (ability.self_ref_binding(state).into_iter().collect(), None)
            } else {
                (ids, None)
            }
        }
        TargetFilter::Any | TargetFilter::None if !ability.targets.is_empty() => (
            ability
                .targets
                .iter()
                .filter_map(|target| match target {
                    TargetRef::Object(obj_id) => Some(*obj_id),
                    TargetRef::Player(_) => None,
                })
                .collect(),
            None,
        ),
        TargetFilter::Any | TargetFilter::None => {
            (ability.self_ref_binding(state).into_iter().collect(), None)
        }
        other => {
            let ctx = crate::game::filter::FilterContext::from_ability(ability);
            (
                state
                    .objects
                    .keys()
                    .copied()
                    .filter(|obj_id| {
                        crate::game::filter::matches_target_filter(state, *obj_id, other, &ctx)
                    })
                    .collect(),
                None,
            )
        }
    };

    // CR 400.7: name the grant only after the exact source incarnation the
    // ability is bound to; a new object reusing the id is a different source.
    let bound_incarnation = ability
        .source_incarnation
        .or(ability.announced_source_incarnation);
    let granting_name = state
        .objects
        .get(&ability.source_id)
        .filter(|source| bound_incarnation.is_none_or(|inc| source.incarnation == inc))
        .filter(|source| source.zone.is_public() && !source.face_down)
        .map(|source| source.name.clone());
    // CR 611.2b: set when a host-bound lifetime was attached below.
    let mut needs_lifetime_check = false;
    for obj_id in target_ids {
        let Some(granted_to_pid) = resolve_grantee(state, ability, grantee, obj_id) else {
            continue;
        };
        // CR 702.143d: compute any effective foretell cost (printed OR granted by
        // a static such as Singing Towers of Darillium, with its derived cost)
        // BEFORE the mutable object borrow below — `foretell_cost` takes `&state`
        // and would conflict with the live `&mut obj`. Used only by the Foretold
        // branch; harmless to precompute for other permissions.
        let derived_foretell = crate::game::casting::foretell_cost(state, obj_id);
        let mut granted = permission.clone();
        // CR 611.2a: refuse a stated lifetime no lifecycle seam can end, rather
        // than attaching it as an unbounded permission. Placed BEFORE any of
        // the stamping below, all of which has side effects on the object
        // (`prune_replaced_play_from_exile_permissions`, and the `Foretold` arm
        // setting `obj.foretold` / `obj.face_down`): refusing after those would
        // leave the object mutated with no grant to show for it. The duration
        // is carried by `permission` itself, so it is known this early.
        //
        // `exile_resident` decides one arm of that question (CR 611.2b
        // conditional windows are ended by `zones::apply_zone_exit_cleanup`,
        // which only fires on leaving exile), so it is read from the object
        // this grant is being attached to rather than assumed.
        let exile_resident = state
            .objects
            .get(&obj_id)
            .is_some_and(|o| o.zone == crate::types::zones::Zone::Exile);
        if let Some(d) = granted.lifetime().duration {
            debug_assert!(
                crate::game::layers::casting_permission_duration_is_enforceable(d, exile_resident),
                "casting permission granted with an unenforceable duration: {d:?}"
            );
            if !crate::game::layers::casting_permission_duration_is_enforceable(d, exile_resident) {
                continue;
            }
        }
        if let CastingPermission::PlayFromExile {
            granted_to,
            source_id,
            source_name,
            exiled_by_ability_controller,
            single_use,
            single_use_group,
            play_window,
            ..
        } = &mut granted
        {
            *granted_to = granted_to_pid;
            *source_id = Some(ability.source_id);
            // CR 400.7: a window naming "this creature" reads the exact object that
            // made the grant; a later object reusing the id is a different creature.
            if let Some(window) = play_window {
                window.source_incarnation = ability
                    .effect_source_ref(state)
                    .map(|source| source.incarnation);
            }
            source_name.clone_from(&granting_name);
            *exiled_by_ability_controller = Some(ability.controller);
            if *single_use {
                *single_use_group = tracked_set_group;
            }
        }
        // CR 611.2a + CR 400.7: stamp the granting permanent onto the CAST
        // half of the grant, mirroring the `PlayFromExile` arm above.
        // Deliberately its own `if let` rather than a field added to the
        // `granted_to` match below: that match fires only on a parser-emitted
        // `None` placeholder, so a grant whose grantee was already bound
        // (Jeleva class) would silently keep an unbindable host identity and
        // outlive its source. `prune_host_left_casting_permissions` reads this.
        if let CastingPermission::ExileWithAltCost {
            source_id: source_id @ None,
            ..
        }
        | CastingPermission::ExileWithAltAbilityCost {
            source_id: source_id @ None,
            ..
        } = &mut granted
        {
            *source_id = Some(ability.source_id);
        }
        prune_replaced_play_from_exile_permissions(state, obj_id, &granted);
        if let Some(obj) = state.objects.get_mut(&obj_id) {
            // CR 611.2a + CR 118.9: Bind `granted_to` for `ExileWithAltCost` and
            // `ExileWithAltAbilityCost` to the resolved grantee. Without this
            // step, an Airbender owned by the controller of the airbended card
            // would grant a permission whose `has_exile_cast_permission` check
            // falls back to `obj.owner == player` — which happens to coincide
            // for Airbending today but breaks the moment an
            // attack-trigger-style grant exiles cards from each opponent's
            // library (Jeleva, Nephalia's Scourge) and grants the cast
            // permission to its controller, not to each card's owner. Only
            // overwrite parser-emitted `None` placeholders so call sites that
            // computed a specific PlayerId (e.g., Discover/Cascade WaitingFor
            // continuations) keep their existing binding.
            match &mut granted {
                CastingPermission::ExileWithAltCost {
                    granted_to: granted_to @ None,
                    ..
                }
                | CastingPermission::ExileWithAltAbilityCost {
                    granted_to: granted_to @ None,
                    ..
                } => {
                    *granted_to = Some(granted_to_pid);
                }
                _ => {}
            }
            // CR 702.170a + CR 702.170d: `Plotted { turn_plotted }` is stamped
            // at grant-resolution time from `state.turn_number`, mirroring how
            // `PlayFromExile { granted_to }` is bound to a concrete `PlayerId`
            // above. Synthesized plot activations use placeholder `0`; the
            // real turn number is filled in here so the "later turn" gate in
            // `has_exile_cast_permission` reflects when the grant resolved.
            if let CastingPermission::Plotted { turn_plotted } = &mut granted {
                *turn_plotted = state.turn_number;
            }
            let plotted_for = if matches!(granted, CastingPermission::Plotted { .. }) {
                Some(granted_to_pid)
            } else {
                None
            };
            // CR 702.143d: an effect-driven "becomes foretold" designation —
            // distinct from the CR 702.143a foretell special action.
            let mut became_foretold = None;
            if let CastingPermission::Foretold {
                turn_foretold,
                cost,
            } = &mut granted
            {
                // CR 702.143d: the turn the card became foretold is stamped here
                // so the "after the turn it became foretold has ended" cast gate
                // reflects when the grant resolved (mirrors Plotted above).
                *turn_foretold = state.turn_number;
                obj.foretold = true;
                // CR 702.143a / CR 702.143e: foretold cards sit face down in exile.
                obj.face_down = true;
                // CR 702.143d: the card is castable "for any foretell cost it
                // has" — the printed Foretell keyword is the single authority
                // for that cost (shared with the foretell special action via
                // casting::foretell_cost). A parser-baked cost survives whenever
                // the object has no Foretell keyword of its own, covering the
                // CR 702.143d case where an effect grants a foretell cost to a
                // card that lacks one.
                if let Some(kw_cost) = derived_foretell.clone() {
                    *cost = kw_cost;
                }
                became_foretold = Some(obj_id);
            }
            // CR 611.2b: see `cast_from_zone::record_lingering_permissions` —
            // a host-bound lifetime has to be evaluated once right away, and
            // attaching a permission does not dirty the layers by itself.
            let host_bound = granted
                .lifetime()
                .duration
                .is_some_and(crate::types::ability::Duration::ends_when_host_leaves_play);
            crate::game::zones::grant_casting_permission(state, obj_id, granted);
            if host_bound {
                needs_lifetime_check = true;
            }
            if let Some(player_id) = plotted_for {
                events.push(GameEvent::BecomesPlotted {
                    object_id: obj_id,
                    player_id,
                });
            }
            if let Some(object_id) = became_foretold {
                events.push(GameEvent::BecameForetold { object_id });
            }
        }
    }

    if needs_lifetime_check {
        state.layers_dirty.mark_full();
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

fn prune_replaced_play_from_exile_permissions(
    state: &mut GameState,
    target_id: crate::types::identifiers::ObjectId,
    granted: &CastingPermission,
) {
    let CastingPermission::PlayFromExile {
        granted_to,
        source_id: Some(source_id),
        invalidation: Some(PlayPermissionInvalidation::UntilNextGrantFromSameSource),
        ..
    } = granted
    else {
        return;
    };

    for obj_id in state.exile.clone() {
        if obj_id == target_id {
            continue;
        }
        if let Some(obj) = state.objects.get_mut(&obj_id) {
            obj.casting_permissions.retain(|permission| {
                !matches!(
                    permission,
                    CastingPermission::PlayFromExile {
                        granted_to: prior_grantee,
                        source_id: Some(prior_source),
                        invalidation: Some(PlayPermissionInvalidation::UntilNextGrantFromSameSource),
                        ..
                    } if prior_grantee == granted_to && prior_source == source_id
                )
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{CastingPermission, Duration, PlayerScope, TargetFilter};
    use crate::types::game_state::GameState;
    use crate::types::identifiers::CardId;
    use crate::types::phase::Phase;
    use crate::types::zones::Zone;

    /// CR 611.2a default: grantee defaults to the ability controller.
    #[test]
    fn grantee_ability_controller_binds_to_caster() {
        let mut state = GameState::new_two_player(1);
        let target = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Exile,
        );
        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile {
                    graveyard_replacement: None,
                    provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                    mode: crate::types::ability::CardPlayMode::Play,
                    duration: Duration::UntilNextTurnOf {
                        player: PlayerScope::Controller,
                    },
                    granted_to: PlayerId(0),
                    frequency: crate::types::statics::CastFrequency::Unlimited,
                    source_id: None,
                    source_name: None,
                    exiled_by_ability_controller: None,
                    mana_spend_permission: None,
                    card_filter: None,
                    single_use_group: None,
                    single_use: false,
                    cast_cost_modifier: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    invalidation: None,
                    play_window: None,
                },
                target: TargetFilter::Any,
                grantee: PermissionGrantee::AbilityController,
            },
            vec![TargetRef::Object(target)],
            crate::types::identifiers::ObjectId(100),
            PlayerId(0), // caster
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = &state.objects[&target];
        assert_eq!(obj.casting_permissions.len(), 1);
        match obj.casting_permissions[0] {
            CastingPermission::PlayFromExile { granted_to, .. } => {
                assert_eq!(granted_to, PlayerId(0), "granted_to should be the caster");
            }
            _ => panic!("expected PlayFromExile"),
        }
    }

    /// CR 611.2a: Furious Rise-class permissions last until a source-specific
    /// invalidation event. Granting a new card from the same source replaces the
    /// prior same-source permission for that player without touching unrelated
    /// impulse grants.
    #[test]
    fn same_source_exile_invalidation_replaces_prior_permission() {
        let mut state = GameState::new_two_player(1);
        let source = crate::types::identifiers::ObjectId(100);
        let prior = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Prior Card".to_string(),
            Zone::Exile,
        );
        let current = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Current Card".to_string(),
            Zone::Exile,
        );
        let unrelated = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Unrelated Card".to_string(),
            Zone::Exile,
        );
        let permission = CastingPermission::PlayFromExile {
            graveyard_replacement: None,
            provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
            mode: crate::types::ability::CardPlayMode::Play,
            duration: Duration::Permanent,
            granted_to: PlayerId(0),
            frequency: crate::types::statics::CastFrequency::Unlimited,
            source_id: Some(source),
            source_name: None,
            exiled_by_ability_controller: Some(PlayerId(0)),
            mana_spend_permission: None,
            card_filter: None,
            single_use_group: None,
            single_use: false,
            cast_cost_modifier: None,
            alt_ability_cost: None,
            without_paying_mana_cost: false,
            land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            invalidation: Some(PlayPermissionInvalidation::UntilNextGrantFromSameSource),
            play_window: None,
        };
        state
            .objects
            .get_mut(&prior)
            .unwrap()
            .casting_permissions
            .push(permission.clone());
        let mut unrelated_permission = permission.clone();
        if let CastingPermission::PlayFromExile { source_id, .. } = &mut unrelated_permission {
            *source_id = Some(crate::types::identifiers::ObjectId(101));
        }
        state
            .objects
            .get_mut(&unrelated)
            .unwrap()
            .casting_permissions
            .push(unrelated_permission);

        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission,
                target: TargetFilter::Any,
                grantee: PermissionGrantee::AbilityController,
            },
            vec![TargetRef::Object(current)],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.objects[&prior].casting_permissions.is_empty(),
            "prior same-source permission should be removed"
        );
        assert_eq!(
            state.objects[&current].casting_permissions.len(),
            1,
            "current card should receive the replacement permission"
        );
        assert_eq!(
            state.objects[&unrelated].casting_permissions.len(),
            1,
            "different-source permissions must survive"
        );
    }

    /// CR 603.7 + CR 611.2a: A tracked-set `single_use` `PlayFromExile` grant
    /// carries the tracked-set identity as its consumption group. The source id
    /// remains the ability source for provenance/once-per-turn logic.
    #[test]
    fn single_use_play_from_exile_grant_stamps_tracked_set_group() {
        let mut state = GameState::new_two_player(1);
        let source = crate::types::identifiers::ObjectId(100);
        let target = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Exiled Card".to_string(),
            Zone::Exile,
        );
        let tracked_set = TrackedSetId(7);
        state.tracked_object_sets.insert(tracked_set, vec![target]);
        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile {
                    graveyard_replacement: None,
                    provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                    mode: crate::types::ability::CardPlayMode::Play,
                    duration: Duration::UntilEndOfNextTurnOf {
                        player: PlayerScope::Controller,
                    },
                    granted_to: PlayerId(0),
                    frequency: crate::types::statics::CastFrequency::Unlimited,
                    source_id: None,
                    source_name: None,
                    exiled_by_ability_controller: None,
                    mana_spend_permission: None,
                    card_filter: None,
                    single_use_group: None,
                    single_use: true,
                    cast_cost_modifier: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    invalidation: None,
                    play_window: None,
                },
                target: TargetFilter::TrackedSet { id: tracked_set },
                grantee: PermissionGrantee::AbilityController,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.objects[&target].casting_permissions[0] {
            CastingPermission::PlayFromExile {
                source_id,
                single_use_group,
                ..
            } => {
                assert_eq!(*source_id, Some(source));
                assert_eq!(*single_use_group, Some(tracked_set));
            }
            other => panic!("expected PlayFromExile, got {other:?}"),
        }
    }

    /// The parser's "the exiled card" reader: the chain sentinel narrowed to
    /// the members this ability's exile instruction exiled.
    fn exiled_caused_sentinel() -> TargetFilter {
        TargetFilter::TrackedSetFiltered {
            id: TrackedSetId(0),
            filter: Box::new(TargetFilter::Any),
            caused_by: Some(crate::types::ability::ThisWayCause::Exiled),
        }
    }

    /// A "You may play the exiled card this turn." grant over `target`.
    fn play_exiled_card_this_turn(target: TargetFilter) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile {
                    graveyard_replacement: None,
                    provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                    mode: crate::types::ability::CardPlayMode::Play,
                    duration: Duration::UntilEndOfTurn,
                    granted_to: PlayerId(0),
                    frequency: crate::types::statics::CastFrequency::Unlimited,
                    source_id: None,
                    source_name: None,
                    exiled_by_ability_controller: None,
                    mana_spend_permission: None,
                    card_filter: None,
                    single_use_group: None,
                    single_use: false,
                    cast_cost_modifier: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    invalidation: None,
                    play_window: None,
                },
                target,
                grantee: PermissionGrantee::AbilityController,
            },
            vec![],
            crate::types::identifiers::ObjectId(100),
            PlayerId(0),
        )
    }

    /// A state whose active chain set holds one graveyard member stamped
    /// `other_cause` and one exiled member stamped `Exiled` — the shape a
    /// two-publisher chain leaves behind. Returns `(state, other, exiled)`.
    fn two_cause_chain_state(
        other_cause: crate::types::ability::ThisWayCause,
    ) -> (
        GameState,
        crate::types::identifiers::ObjectId,
        crate::types::identifiers::ObjectId,
    ) {
        use crate::types::ability::ThisWayCause;
        let mut state = GameState::new_two_player(1);
        let other = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Graveyard Member".to_string(),
            Zone::Graveyard,
        );
        let exiled = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Exiled Member".to_string(),
            Zone::Exile,
        );
        let chain_set = TrackedSetId(5);
        state
            .tracked_object_sets
            .insert(chain_set, vec![other, exiled]);
        state.tracked_set_member_causes.insert(
            chain_set,
            [(other, other_cause), (exiled, ThisWayCause::Exiled)]
                .into_iter()
                .collect(),
        );
        state.chain_tracked_set_id = Some(chain_set);
        (state, other, exiled)
    }

    fn has_play_from_exile(state: &GameState, id: crate::types::identifiers::ObjectId) -> bool {
        state.objects[&id]
            .casting_permissions
            .iter()
            .any(|p| matches!(p, CastingPermission::PlayFromExile { .. }))
    }

    /// CR 608.2c + CR 701.17a: Advanced Reconstruction — "mill a card, then
    /// exile a card from your graveyard at random. You may play the exiled
    /// card this turn." The milled card and the exiled card share the chain's
    /// tracked set; only the Exiled-caused member is "the exiled card".
    #[test]
    fn exiled_caused_grant_skips_milled_chain_member() {
        let (mut state, milled, exiled) =
            two_cause_chain_state(crate::types::ability::ThisWayCause::Milled);
        resolve(
            &mut state,
            &play_exiled_card_this_turn(exiled_caused_sentinel()),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(
            has_play_from_exile(&state, exiled),
            "the exiled member must receive the permission"
        );
        assert!(
            !has_play_from_exile(&state, milled),
            "the milled member is not the exiled card and must receive no permission"
        );

        // Control: the bare chain sentinel on an identical state grants every
        // raw member — the discriminator the filtered binding removes.
        let (mut bare, milled, exiled) =
            two_cause_chain_state(crate::types::ability::ThisWayCause::Milled);
        resolve(
            &mut bare,
            &play_exiled_card_this_turn(TargetFilter::TrackedSet {
                id: TrackedSetId(0),
            }),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(has_play_from_exile(&bare, exiled));
        assert!(has_play_from_exile(&bare, milled));
    }

    /// CR 608.2c + CR 701.21a: Reno and Rude — "exile the top card of that
    /// player's library. Then you may sacrifice another creature or artifact.
    /// If you do, you may play the exiled card this turn, and mana of any type
    /// can be spent to cast it." The sacrificed card shares the chain set but
    /// was not exiled, so it receives no permission.
    #[test]
    fn exiled_caused_grant_skips_sacrificed_chain_member() {
        let (mut state, sacrificed, exiled) =
            two_cause_chain_state(crate::types::ability::ThisWayCause::Sacrificed);
        resolve(
            &mut state,
            &play_exiled_card_this_turn(exiled_caused_sentinel()),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(has_play_from_exile(&state, exiled));
        assert!(!has_play_from_exile(&state, sacrificed));
    }

    /// CR 608.2c: the filtered sentinel binds the CURRENT chain set even when
    /// it is empty (the exile found nothing — Expressive Iteration's "fewer
    /// than three cards" ruling); it never falls back to an older populated
    /// Exiled set from an earlier resolution.
    #[test]
    fn exiled_caused_grant_binds_empty_current_chain_set() {
        use crate::types::ability::ThisWayCause;
        let build = |chain: TrackedSetId| {
            let mut state = GameState::new_two_player(1);
            let stale = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Stale Exiled Card".to_string(),
                Zone::Exile,
            );
            let old_set = TrackedSetId(1);
            state.tracked_object_sets.insert(old_set, vec![stale]);
            state.tracked_set_member_causes.insert(
                old_set,
                [(stale, ThisWayCause::Exiled)].into_iter().collect(),
            );
            state
                .tracked_object_sets
                .insert(TrackedSetId(2), Vec::new());
            state.chain_tracked_set_id = Some(chain);
            (state, stale)
        };

        let (mut state, stale) = build(TrackedSetId(2));
        resolve(
            &mut state,
            &play_exiled_card_this_turn(exiled_caused_sentinel()),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(
            !has_play_from_exile(&state, stale),
            "an empty current chain set must not fall back to a stale Exiled set"
        );

        // Reach guard: the same card IS granted when its set is the chain set.
        let (mut state, stale) = build(TrackedSetId(1));
        resolve(
            &mut state,
            &play_exiled_card_this_turn(exiled_caused_sentinel()),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(has_play_from_exile(&state, stale));
    }

    #[test]
    fn plotted_permission_stamps_turn_and_emits_event() {
        let mut state = GameState::new_two_player(1);
        state.turn_number = 7;
        let target = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Plotted Card".to_string(),
            Zone::Exile,
        );
        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::Plotted { turn_plotted: 0 },
                target: TargetFilter::Any,
                grantee: PermissionGrantee::ObjectOwner,
            },
            vec![TargetRef::Object(target)],
            crate::types::identifiers::ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&target].casting_permissions,
            vec![CastingPermission::Plotted { turn_plotted: 7 }]
        );
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::BecomesPlotted {
                object_id,
                player_id: PlayerId(1)
            } if *object_id == target
        )));
    }

    #[test]
    fn plotted_permission_uses_parent_target_not_source_when_targets_are_present() {
        let mut state = GameState::new_two_player(1);
        state.turn_number = 1;
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Aven Interrupter".to_string(),
            Zone::Battlefield,
        );
        let target = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Target Spell".to_string(),
            Zone::Exile,
        );
        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::Plotted { turn_plotted: 0 },
                target: TargetFilter::ParentTarget,
                grantee: PermissionGrantee::ObjectOwner,
            },
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.objects[&source].casting_permissions.is_empty());
        assert_eq!(
            state.objects[&target].casting_permissions,
            vec![CastingPermission::Plotted { turn_plotted: 1 }]
        );
    }

    /// CR 702.143d + CR 608.2c: The Foretold Soldier's "exile it ... it becomes
    /// foretold" grant. The trigger has no explicit target slot, so the
    /// `ParentTarget` grant must fall back to the ability source (the just-exiled
    /// card). At resolution the object becomes a face-down foretold card whose
    /// cost is derived from its printed Foretell keyword, the turn is stamped,
    /// and a `BecameForetold` event fires (NOT the `Foretold` special-action
    /// event — CR 702.143c).
    #[test]
    fn becomes_foretold_grant_derives_cost_and_falls_back_to_source() {
        use crate::types::keywords::Keyword;

        let mut state = GameState::new_two_player(1);
        state.turn_number = 5;
        // The exiled card with its printed Foretell {1}{G}.
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "The Foretold Soldier".to_string(),
            Zone::Exile,
        );
        let foretell_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        };
        {
            // Mirror production `create_object_from_card_face`, which populates
            // BOTH the live and copiable-base keyword sets. `foretell_cost` reads
            // the copiable base (`effective_off_zone_keywords`) for a
            // non-battlefield card, so the printed foretell must be in
            // `base_keywords`.
            let obj = state.objects.get_mut(&card).unwrap();
            obj.keywords.push(Keyword::Foretell(foretell_cost.clone()));
            obj.base_keywords
                .push(Keyword::Foretell(foretell_cost.clone()));
        }

        // Empty target list + `source_id == card` mirrors the anaphoric "it"
        // trigger after the chained ChangeZone has moved the source to exile.
        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::Foretold {
                    cost: ManaCost::zero(),
                    turn_foretold: 0,
                },
                target: TargetFilter::ParentTarget,
                grantee: PermissionGrantee::ObjectOwner,
            },
            vec![],
            card,
            PlayerId(1),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = &state.objects[&card];
        assert!(obj.foretold, "card must become foretold");
        assert!(
            obj.face_down,
            "foretold card sits face down (CR 702.143a/e)"
        );
        assert!(
            matches!(
                obj.casting_permissions.as_slice(),
                [CastingPermission::Foretold { cost, turn_foretold }]
                    if *cost == foretell_cost && *turn_foretold == 5
            ),
            "permission must carry the printed foretell cost and the stamped turn, got {:?}",
            obj.casting_permissions
        );
        assert!(
            events.iter().any(
                |e| matches!(e, GameEvent::BecameForetold { object_id } if *object_id == card)
            ),
            "a BecameForetold event must fire"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::Foretold { .. })),
            "becoming foretold must NOT emit the foretell special-action event (CR 702.143c)"
        );
    }

    /// CR 108.3: `ObjectOwner` grants the permission to each iterated object's
    /// owner — powers Suspend Aggression's "its owner may play it".
    #[test]
    fn grantee_object_owner_binds_per_target_to_owner() {
        let mut state = GameState::new_two_player(1);
        let p0_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "MyCard".to_string(),
            Zone::Exile,
        );
        let p1_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "TheirCard".to_string(),
            Zone::Exile,
        );

        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile {
                    graveyard_replacement: None,
                    provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                    mode: crate::types::ability::CardPlayMode::Play,
                    duration: Duration::UntilNextTurnOf {
                        player: PlayerScope::Controller,
                    },
                    granted_to: PlayerId(0),
                    frequency: crate::types::statics::CastFrequency::Unlimited,
                    source_id: None,
                    source_name: None,
                    exiled_by_ability_controller: None,
                    mana_spend_permission: None,
                    card_filter: None,
                    single_use_group: None,
                    single_use: false,
                    cast_cost_modifier: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    invalidation: None,
                    play_window: None,
                },
                target: TargetFilter::Any,
                grantee: PermissionGrantee::ObjectOwner,
            },
            vec![TargetRef::Object(p0_card), TargetRef::Object(p1_card)],
            crate::types::identifiers::ObjectId(100),
            PlayerId(0), // caster — NOT the grantee
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        for (obj_id, expected_owner) in [(p0_card, PlayerId(0)), (p1_card, PlayerId(1))] {
            let obj = &state.objects[&obj_id];
            assert_eq!(obj.casting_permissions.len(), 1);
            match obj.casting_permissions[0] {
                CastingPermission::PlayFromExile { granted_to, .. } => {
                    assert_eq!(
                        granted_to, expected_owner,
                        "granted_to should equal object owner"
                    );
                }
                _ => panic!("expected PlayFromExile"),
            }
        }
    }

    /// CR 109.4: `ParentTargetController` binds the grant to the first
    /// `TargetRef::Player` in the ability's targets — powers Expedited
    /// Inheritance's "its controller may ... they may play those cards".
    #[test]
    fn grantee_parent_target_controller_binds_to_player_target() {
        let mut state = GameState::new_two_player(1);
        let exiled = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Card".to_string(),
            Zone::Exile,
        );

        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile {
                    graveyard_replacement: None,
                    provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                    mode: crate::types::ability::CardPlayMode::Play,
                    duration: Duration::UntilNextTurnOf {
                        player: PlayerScope::Controller,
                    },
                    granted_to: PlayerId(0),
                    frequency: crate::types::statics::CastFrequency::Unlimited,
                    source_id: None,
                    source_name: None,
                    exiled_by_ability_controller: None,
                    mana_spend_permission: None,
                    card_filter: None,
                    single_use_group: None,
                    single_use: false,
                    cast_cost_modifier: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    invalidation: None,
                    play_window: None,
                },
                target: TargetFilter::Any,
                grantee: PermissionGrantee::ParentTargetController,
            },
            vec![TargetRef::Player(PlayerId(1)), TargetRef::Object(exiled)],
            crate::types::identifiers::ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = &state.objects[&exiled];
        assert_eq!(obj.casting_permissions.len(), 1);
        match obj.casting_permissions[0] {
            CastingPermission::PlayFromExile { granted_to, .. } => {
                assert_eq!(
                    granted_to,
                    PlayerId(1),
                    "granted_to should equal the player target"
                );
            }
            _ => panic!("expected PlayFromExile"),
        }
    }

    // ----------------------------------------------------------------
    // Rocco, Street Chef (issue #412): Duration::UntilNextStepOf { step: End } and
    // its end-step prune lifecycle.
    // ----------------------------------------------------------------

    /// CR 513.1 + CR 611.2a: Granting `PlayFromExile { duration:
    /// UntilNextStepOf { step: End, player: Controller } }` writes the permission with the
    /// new variant onto each object owned by the iterated player. This
    /// covers the parser-output → resolver path for Rocco's first trigger.
    #[test]
    fn rocco_end_step_grant_writes_until_next_end_step_permission() {
        let mut state = GameState::new_two_player(1);
        let p0_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "MyCard".to_string(),
            Zone::Exile,
        );
        let p1_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "TheirCard".to_string(),
            Zone::Exile,
        );

        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile {
                    graveyard_replacement: None,
                    provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                    mode: crate::types::ability::CardPlayMode::Play,
                    duration: Duration::UntilNextStepOf {
                        step: Phase::End,
                        player: PlayerScope::Controller,
                    },
                    granted_to: PlayerId(0),
                    frequency: crate::types::statics::CastFrequency::Unlimited,
                    source_id: None,
                    source_name: None,
                    exiled_by_ability_controller: None,
                    mana_spend_permission: None,
                    card_filter: None,
                    single_use_group: None,
                    single_use: false,
                    cast_cost_modifier: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    invalidation: None,
                    play_window: None,
                },
                target: TargetFilter::Any,
                grantee: PermissionGrantee::ObjectOwner,
            },
            vec![TargetRef::Object(p0_card), TargetRef::Object(p1_card)],
            crate::types::identifiers::ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        for (obj_id, expected_owner) in [(p0_card, PlayerId(0)), (p1_card, PlayerId(1))] {
            let obj = &state.objects[&obj_id];
            assert_eq!(obj.casting_permissions.len(), 1);
            match &obj.casting_permissions[0] {
                CastingPermission::PlayFromExile {
                    duration,
                    granted_to,
                    exiled_by_ability_controller,
                    ..
                } => {
                    assert_eq!(
                        duration,
                        &Duration::UntilNextStepOf {
                            step: Phase::End,
                            player: PlayerScope::Controller,
                        },
                    );
                    assert_eq!(*granted_to, expected_owner);
                    assert_eq!(*exiled_by_ability_controller, Some(PlayerId(0)));
                }
                _ => panic!("expected PlayFromExile"),
            }
        }
    }

    /// CR 513.1: `prune_end_step_casting_permissions` removes only the
    /// `UntilNextStepOf { step: End }` permissions whose `granted_to == active_player`.
    /// Permissions for other players survive (asymmetric multiplayer
    /// prune), and non-end-step durations (Permanent, UntilEndOfTurn,
    /// UntilNextTurnOf) all survive.
    #[test]
    fn end_step_prune_only_removes_matching_grantee_and_variant() {
        use crate::game::layers::prune_end_step_casting_permissions;
        use crate::types::statics::CastFrequency;

        let mut state = GameState::new_two_player(1);
        let card_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Exile,
        );
        let card_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "B".to_string(),
            Zone::Exile,
        );
        let card_c = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "C".to_string(),
            Zone::Exile,
        );

        let mk_perm = |duration: Duration, granted_to: PlayerId| CastingPermission::PlayFromExile {
            graveyard_replacement: None,
            provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
            mode: crate::types::ability::CardPlayMode::Play,
            duration,
            granted_to,
            frequency: CastFrequency::Unlimited,
            source_id: None,
            source_name: None,
            exiled_by_ability_controller: None,
            mana_spend_permission: None,
            card_filter: None,
            single_use_group: None,
            single_use: false,
            cast_cost_modifier: None,
            alt_ability_cost: None,
            without_paying_mana_cost: false,
            land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            invalidation: None,
            play_window: None,
        };

        state.objects.get_mut(&card_a).unwrap().casting_permissions = vec![mk_perm(
            Duration::UntilNextStepOf {
                step: Phase::End,
                player: PlayerScope::Controller,
            },
            PlayerId(0),
        )];
        state.objects.get_mut(&card_b).unwrap().casting_permissions = vec![mk_perm(
            Duration::UntilNextStepOf {
                step: Phase::End,
                player: PlayerScope::Controller,
            },
            PlayerId(1),
        )];
        state.objects.get_mut(&card_c).unwrap().casting_permissions = vec![
            mk_perm(Duration::UntilEndOfTurn, PlayerId(0)),
            mk_perm(Duration::Permanent, PlayerId(0)),
            mk_perm(
                Duration::UntilNextTurnOf {
                    player: PlayerScope::Controller,
                },
                PlayerId(0),
            ),
        ];

        // Active player is 0 — only their UntilNextStepOf { step: End } permissions go.
        prune_end_step_casting_permissions(&mut state, PlayerId(0));

        assert!(
            state.objects[&card_a].casting_permissions.is_empty(),
            "P0's UntilNextStepOf {{ step: End }} grant should be pruned",
        );
        assert_eq!(
            state.objects[&card_b].casting_permissions.len(),
            1,
            "P1's UntilNextStepOf {{ step: End }} grant survives P0's end step",
        );
        assert_eq!(
            state.objects[&card_c].casting_permissions.len(),
            3,
            "non-end-step durations all survive the prune",
        );
    }

    /// CR 513.1 + CR 611.2a/b: Rocco's duration text says "your next end
    /// step", so the expiration anchor is the effect controller even when the
    /// play permission is granted to each exiled card's owner.
    #[test]
    fn rocco_end_step_prune_uses_effect_controller_not_object_owner() {
        use crate::game::layers::prune_end_step_casting_permissions;
        use crate::types::statics::CastFrequency;

        let mut state = GameState::new_two_player(1);
        let opponents_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "TheirCard".to_string(),
            Zone::Exile,
        );
        let permission = CastingPermission::PlayFromExile {
            graveyard_replacement: None,
            provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
            mode: crate::types::ability::CardPlayMode::Play,
            duration: Duration::UntilNextStepOf {
                step: Phase::End,
                player: PlayerScope::Controller,
            },
            granted_to: PlayerId(1),
            frequency: CastFrequency::Unlimited,
            source_id: None,
            source_name: None,
            exiled_by_ability_controller: Some(PlayerId(0)),
            mana_spend_permission: None,
            card_filter: None,
            single_use_group: None,
            single_use: false,
            cast_cost_modifier: None,
            alt_ability_cost: None,
            without_paying_mana_cost: false,
            land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            invalidation: None,
            play_window: None,
        };
        state
            .objects
            .get_mut(&opponents_card)
            .unwrap()
            .casting_permissions = vec![permission];

        prune_end_step_casting_permissions(&mut state, PlayerId(1));
        assert_eq!(
            state.objects[&opponents_card].casting_permissions.len(),
            1,
            "permission must survive the card owner's end step",
        );

        prune_end_step_casting_permissions(&mut state, PlayerId(0));
        assert!(
            state.objects[&opponents_card]
                .casting_permissions
                .is_empty(),
            "permission must expire at Rocco controller's next end step",
        );
    }

    /// CR 513.2 ordering regression: a new `UntilNextStepOf { step: End }` permission
    /// granted by an end-step trigger DURING this end step (after the
    /// prune has already run) MUST survive — CR 513.2 prevents the end
    /// step from "backing up" so the new trigger lands after the prune.
    /// `turns.rs::auto_advance::Phase::End` runs the prune BEFORE
    /// `process_phase_triggers`, so grants from those triggers are NOT
    /// wiped by the same end step.
    #[test]
    fn end_step_prune_runs_before_triggers_so_new_grants_survive() {
        use crate::game::layers::prune_end_step_casting_permissions;
        use crate::types::statics::CastFrequency;

        let mut state = GameState::new_two_player(1);
        let exiled_pre_prune = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Old".to_string(),
            Zone::Exile,
        );
        // Pre-existing grant from a PREVIOUS turn's end-step trigger.
        state
            .objects
            .get_mut(&exiled_pre_prune)
            .unwrap()
            .casting_permissions = vec![CastingPermission::PlayFromExile {
            graveyard_replacement: None,
            provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
            mode: crate::types::ability::CardPlayMode::Play,
            duration: Duration::UntilNextStepOf {
                step: Phase::End,
                player: PlayerScope::Controller,
            },
            granted_to: PlayerId(0),
            frequency: CastFrequency::Unlimited,
            source_id: None,
            source_name: None,
            exiled_by_ability_controller: None,
            mana_spend_permission: None,
            card_filter: None,
            single_use_group: None,
            single_use: false,
            cast_cost_modifier: None,
            alt_ability_cost: None,
            without_paying_mana_cost: false,
            land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            invalidation: None,
            play_window: None,
        }];

        // Simulate the ordering in `turns.rs`:
        // 1. Prune runs first.
        prune_end_step_casting_permissions(&mut state, PlayerId(0));
        // After prune the previous grant is gone.
        assert!(state.objects[&exiled_pre_prune]
            .casting_permissions
            .is_empty());

        // 2. End-step trigger fires AFTER the prune (CR 513.2 — no back-up).
        //    Simulate the trigger by resolving a fresh grant on a new exiled card.
        let exiled_this_step = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "New".to_string(),
            Zone::Exile,
        );
        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile {
                    graveyard_replacement: None,
                    provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                    mode: crate::types::ability::CardPlayMode::Play,
                    duration: Duration::UntilNextStepOf {
                        step: Phase::End,
                        player: PlayerScope::Controller,
                    },
                    granted_to: PlayerId(0),
                    frequency: CastFrequency::Unlimited,
                    source_id: None,
                    source_name: None,
                    exiled_by_ability_controller: None,
                    mana_spend_permission: None,
                    card_filter: None,
                    single_use_group: None,
                    single_use: false,
                    cast_cost_modifier: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    invalidation: None,
                    play_window: None,
                },
                target: TargetFilter::Any,
                grantee: PermissionGrantee::ObjectOwner,
            },
            vec![TargetRef::Object(exiled_this_step)],
            crate::types::identifiers::ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // The new grant survives the same end step's prune (CR 513.2).
        assert_eq!(
            state.objects[&exiled_this_step].casting_permissions.len(),
            1,
            "new same-step grant must survive (CR 513.2)",
        );
        match &state.objects[&exiled_this_step].casting_permissions[0] {
            CastingPermission::PlayFromExile {
                duration,
                granted_to,
                ..
            } => {
                assert_eq!(
                    duration,
                    &Duration::UntilNextStepOf {
                        step: Phase::End,
                        player: PlayerScope::Controller,
                    },
                );
                assert_eq!(*granted_to, PlayerId(0));
            }
            _ => panic!("expected PlayFromExile"),
        }
    }

    /// CR 514.2: `prune_end_of_turn_casting_permissions` at cleanup must
    /// NOT touch `UntilNextStepOf { step: End }` permissions — that variant is
    /// pruned at the next end step instead. Defensive arm in the
    /// cleanup prune match.
    #[test]
    fn cleanup_prune_retains_until_next_end_step_permissions() {
        use crate::game::layers::prune_end_of_turn_casting_permissions;
        use crate::types::statics::CastFrequency;

        let mut state = GameState::new_two_player(1);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "X".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&card).unwrap().casting_permissions =
            vec![CastingPermission::PlayFromExile {
                graveyard_replacement: None,
                provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                mode: crate::types::ability::CardPlayMode::Play,
                duration: Duration::UntilNextStepOf {
                    step: Phase::End,
                    player: PlayerScope::Controller,
                },
                granted_to: PlayerId(0),
                frequency: CastFrequency::Unlimited,
                source_id: None,
                source_name: None,
                exiled_by_ability_controller: None,
                mana_spend_permission: None,
                card_filter: None,
                single_use_group: None,
                single_use: false,
                cast_cost_modifier: None,
                alt_ability_cost: None,
                without_paying_mana_cost: false,
                land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                invalidation: None,
                play_window: None,
            }];

        prune_end_of_turn_casting_permissions(&mut state);

        assert_eq!(
            state.objects[&card].casting_permissions.len(),
            1,
            "UntilNextStepOf {{ step: End }} must survive the cleanup prune",
        );
    }

    /// CR 500.4: `prune_untap_step_casting_permissions` at the
    /// untap step must NOT touch `UntilNextStepOf { step: End }` permissions either.
    #[test]
    fn untap_prune_retains_until_next_end_step_permissions() {
        use crate::game::layers::prune_untap_step_casting_permissions;
        use crate::types::statics::CastFrequency;

        let mut state = GameState::new_two_player(1);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "X".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&card).unwrap().casting_permissions =
            vec![CastingPermission::PlayFromExile {
                graveyard_replacement: None,
                provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                mode: crate::types::ability::CardPlayMode::Play,
                duration: Duration::UntilNextStepOf {
                    step: Phase::End,
                    player: PlayerScope::Controller,
                },
                granted_to: PlayerId(0),
                frequency: CastFrequency::Unlimited,
                source_id: None,
                source_name: None,
                exiled_by_ability_controller: None,
                mana_spend_permission: None,
                card_filter: None,
                single_use_group: None,
                single_use: false,
                cast_cost_modifier: None,
                alt_ability_cost: None,
                without_paying_mana_cost: false,
                land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                invalidation: None,
                play_window: None,
            }];

        prune_untap_step_casting_permissions(&mut state, PlayerId(0));

        assert_eq!(
            state.objects[&card].casting_permissions.len(),
            1,
            "UntilNextStepOf {{ step: End }} must survive the untap-step prune",
        );
    }

    /// Issue #1200 — Gonti, Night Minister: the third-person tracked-set grant
    /// with `AnyTypeOrColor` must let the parent player target pay off-color mana
    /// to cast the exiled spell.
    #[test]
    fn parent_target_controller_any_mana_allows_off_color_cast_payment() {
        let mut state = GameState::new_two_player(1);
        let exiled = create_object(
            &mut state,
            CardId(1200),
            PlayerId(1),
            "Borrowed Blue Spell".to_string(),
            Zone::Exile,
        );
        state
            .tracked_object_sets
            .insert(TrackedSetId(1200), vec![exiled]);
        {
            let obj = state.objects.get_mut(&exiled).unwrap();
            obj.card_types.core_types.push(CoreType::Sorcery);
            Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            ));
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 0,
            };
        }

        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile {
                    graveyard_replacement: None,
                    provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                    mode: crate::types::ability::CardPlayMode::Play,
                    duration: Duration::Permanent,
                    granted_to: PlayerId(0),
                    frequency: crate::types::statics::CastFrequency::Unlimited,
                    source_id: None,
                    source_name: None,
                    exiled_by_ability_controller: None,
                    mana_spend_permission: Some(ManaSpendPermission::AnyTypeOrColor),
                    card_filter: None,
                    single_use_group: None,
                    single_use: false,
                    cast_cost_modifier: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    invalidation: None,
                    play_window: None,
                },
                target: TargetFilter::TrackedSet {
                    id: TrackedSetId(0),
                },
                grantee: PermissionGrantee::ParentTargetController,
            },
            vec![TargetRef::Player(PlayerId(1))],
            crate::types::identifiers::ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        state.players[1].mana_pool.add(ManaUnit::new(
            ManaType::Red,
            ObjectId(0),
            false,
            Vec::new(),
        ));

        assert!(
            spell_objects_available_to_cast(&state, PlayerId(1)).contains(&exiled),
            "parent target should see the exiled spell as castable"
        );
        assert!(
            can_pay_cost_after_auto_tap(
                &state,
                PlayerId(1),
                exiled,
                &state.objects[&exiled].mana_cost
            ),
            "AnyTypeOrColor should let red mana pay for a blue spell"
        );
    }

    fn play_from_exile_grant(single_use: bool) -> Effect {
        Effect::GrantCastingPermission {
            permission: CastingPermission::PlayFromExile {
                graveyard_replacement: None,
                provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                mode: crate::types::ability::CardPlayMode::Play,
                duration: Duration::UntilEndOfTurn,
                granted_to: PlayerId(0),
                frequency: crate::types::statics::CastFrequency::Unlimited,
                source_id: None,
                source_name: None,
                exiled_by_ability_controller: None,
                mana_spend_permission: Some(
                    crate::types::ability::ManaSpendPermission::AnyTypeOrColor,
                ),
                card_filter: None,
                single_use_group: None,
                single_use,
                cast_cost_modifier: None,
                alt_ability_cost: None,
                without_paying_mana_cost: false,
                land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                invalidation: None,
                play_window: None,
            },
            target: TargetFilter::TrackedSet {
                id: TrackedSetId(0),
            },
            grantee: PermissionGrantee::AbilityController,
        }
    }

    fn single_use_groups(
        state: &GameState,
        id: crate::types::identifiers::ObjectId,
    ) -> Vec<Option<TrackedSetId>> {
        state.objects[&id]
            .casting_permissions
            .iter()
            .filter_map(|p| match p {
                CastingPermission::PlayFromExile {
                    single_use: true,
                    single_use_group,
                    ..
                } => Some(*single_use_group),
                _ => None,
            })
            .collect()
    }

    /// R9. CR 731.3c + CR 611.2a: a single-use grant over a chain set stamps
    /// every object the set finds, the component of a sacrificed merged member
    /// included, and spending the grant strips every stamp wherever it sits; a
    /// membership-only set stamps its members only.
    ///
    /// Nearest printed card: Heartless Conscription ("Exile all creatures. For
    /// each card exiled this way, you may play that card for as long as it
    /// remains exiled, and mana of any type can be spent to cast that spell.
    /// Exile Heartless Conscription."). SYNTHETIC: every printed grant over a
    /// tracked set reads an exile set, whose components are already members, or
    /// has two or more publishers, so no printed grant finds a non-member
    /// component; the graveyard board is staged by hand.
    ///
    /// Before this change: the rider carries no stamp after the grant.
    /// Mutations: revert the grant routing -> rider unstamped; restore the
    /// sweep's "members + exile" legs -> the graveyard rider keeps its stamp.
    #[test]
    fn r9_single_use_grant_stamps_and_the_sweep_strips_a_found_component() {
        use crate::game::merge_tests::finding::{departed_merged, install_chain, sacrifice_effect};

        for membership_only in [false, true] {
            let mut d = departed_merged(false);
            if membership_only {
                d.state.tracked_set_member_origins.remove(&d.set);
            }
            let reader = install_chain(
                &mut d.state,
                vec![sacrifice_effect(), play_from_exile_grant(true)],
            );
            let mut events = Vec::new();
            resolve(&mut d.state, &reader, &mut events).expect("the grant resolves");
            assert_eq!(
                single_use_groups(&d.state, d.host),
                vec![Some(d.set)],
                "the member carries the group"
            );
            assert_eq!(
                single_use_groups(&d.state, d.rider),
                if membership_only {
                    vec![]
                } else {
                    vec![Some(d.set)]
                },
                "membership_only {membership_only}"
            );
            crate::game::casting::consume_single_use_play_from_exile(&mut d.state, d.set);
            assert_eq!(single_use_groups(&d.state, d.host), vec![]);
            assert_eq!(
                single_use_groups(&d.state, d.rider),
                vec![],
                "the sweep strips the group wherever it sits"
            );
        }
    }

    /// R-RR-B. R-RR's positive control. CR 731.3c + CR 608.2c: from a line with
    /// ONE publisher before the grant, the chain rung admits the finding, so the
    /// grant stamps the component of a sacrificed token-topped merged member.
    ///
    /// Nearest printed card: Reno and Rude. SYNTHETIC: every printed grant over
    /// a tracked set has an exile producer or two or more publishers, so no
    /// printed card shows a single non-exile publisher before a grant.
    ///
    /// Before this change: the rider carries no stamp (raw grant).
    /// Mutation: revert the grant routing -> the same.
    #[test]
    fn r_rr_b_one_publisher_grant_finds_the_component() {
        use crate::game::merge_tests::finding::{
            departed_merged_to, install_chain, sacrifice_effect,
        };

        let mut d = departed_merged_to(true, Zone::Exile);
        let reader = install_chain(
            &mut d.state,
            vec![sacrifice_effect(), play_from_exile_grant(false)],
        );
        let mut events = Vec::new();
        resolve(&mut d.state, &reader, &mut events).expect("the grant resolves");
        let has_permission = |id| {
            d.state.objects[&id]
                .casting_permissions
                .iter()
                .any(|p| matches!(p, CastingPermission::PlayFromExile { .. }))
        };
        assert!(has_permission(d.host), "the member is granted");
        assert!(
            has_permission(d.rider),
            "one publisher: the component the member split into is found (CR 731.3c)"
        );
    }
}
