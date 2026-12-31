use crate::game::ability_utils::damage_replacement_target_role_legality;
use crate::game::effects::choose_damage_source;
use crate::game::effects::prevent_damage::resolve_source_filter;
use crate::game::game_object::{AttachTarget, ObjectIncarnationRefExt};
use crate::game::targeting;
use crate::types::ability::{
    damage_replacement_target_roles, DamageRedirectTarget, DamageReplacementTargetRole, Effect,
    EffectError, EffectKind, PreventionAmount, RedirectionLifetime, ReplacementDefinition,
    ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::card_type::CoreType;
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, PendingContinuation, WaitingFor};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::replacements::ReplacementEvent;
use crate::types::zones::Zone;

/// CR 614.9 + CR 614.1a + CR 615: Resolve `Effect::CreateDamageReplacement` —
/// build a one-shot "the next time [source] would deal [combat] damage [to X]
/// this turn, [modify/redirect] instead" damage-replacement shield.
///
/// Mirrors `prevent_damage::resolve`: it constructs a `ReplacementDefinition`
/// for `ReplacementEvent::DamageDone` carrying the effect's match filters
/// (source / target / combat scope) and tags it with a one-shot `ShieldKind`
/// (`DamageReplacementOneShot` for the amount form, `Redirection` for the
/// redirect form). The shield is consumed after its single use by the
/// `damage_done_applier` (CR 614.5) and dropped at end-of-turn cleanup.
///
/// Distinct from a continuous static `damage_modification` replacement (Furnace
/// of Rath): that is a permanent characteristic on the card with
/// `ShieldKind::None`, re-applied to every damage event; this one-shot is
/// created by an activated/triggered ability at resolution and expires.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    #[allow(clippy::type_complexity)]
    let (
        source_filter,
        combat_scope,
        target_filter,
        modification,
        redirect_to,
        redirect_amount,
        recipient_object_filter,
        redirect_lifetime,
    ) = match &ability.effect {
        Effect::CreateDamageReplacement {
            source_filter,
            combat_scope,
            target_filter,
            modification,
            redirect_to,
            redirect_amount,
            // `redirect_object_filter` is consumed by the targeting layer
            // (`ability_utils::collect_target_slots`), not the resolver — the
            // resolved object arrives via `ability.targets`.
            redirect_object_filter: _,
            recipient_object_filter,
            redirect_lifetime,
        } => (
            source_filter.clone(),
            combat_scope.clone(),
            target_filter.clone(),
            modification.clone(),
            *redirect_to,
            *redirect_amount,
            recipient_object_filter.clone(),
            *redirect_lifetime,
        ),
        _ => {
            return Err(EffectError::InvalidParam(
                "expected CreateDamageReplacement effect".to_string(),
            ))
        }
    };

    // CR 608.2b + CR 614.9: a spell with some remaining legal targets resolves
    // normally, but a damage replacement needs every one of its declared roles
    // to define a single replacement event. Do not install a partial shield or
    // reinterpret a later role at an earlier slot; other chained instructions
    // still resolve through the ordinary effect pipeline.
    if damage_replacement_target_role_legality(state, ability)
        .is_some_and(|legality| !legality.all_required_roles_are_legal())
    {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CreateDamageReplacement,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 609.7a + CR 614.9: "a source of your choice" / "that source" — the
    // damage source is a player choice. Resolve it to a concrete object NOW so
    // the shield can match damage later this turn via a durable `SpecificObject`
    // filter (the transient `last_chosen_damage_source` is cleared once the
    // continuation drains, so a `ChosenDamageSource` shield would never match a
    // later damage event). When no source has been chosen yet, prompt the choice
    // and re-enter this resolver as a continuation; on the second pass the choice
    // is recorded and we proceed.
    let resolved_source_filter = match &source_filter {
        Some(TargetFilter::ChosenDamageSource { filter: qualifier }) => {
            match state.last_chosen_damage_source.as_ref() {
                Some(_choice) => {
                    // CR 609.7b: Resolve the chosen damage source filter to check if
                    // the source matches the filter (including any color/type
                    // qualifier carried on the variant, rechecked live per 609.7b).
                    let resolved = resolve_source_filter(
                        &TargetFilter::ChosenDamageSource {
                            filter: qualifier.clone(),
                        },
                        state,
                        ability,
                    );
                    if matches!(resolved, TargetFilter::None) {
                        None
                    } else {
                        Some(resolved)
                    }
                }
                None => {
                    // CR 609.7 + CR 609.7a: prompt the source choice; stash self so
                    // the shield is built on the second pass with the choice known.
                    // The bare "a source of your choice" form admits ANY damage
                    // source; the qualified form ("a blue source of your choice")
                    // restricts the LEGAL candidates to the qualifier. A single
                    // `prompt_filter` binding drives BOTH candidate enumeration and
                    // the `WaitingFor` prompt so they cannot diverge.
                    let prompt_filter = qualifier.as_deref().cloned().unwrap_or(TargetFilter::Any);
                    let options =
                        choose_damage_source::damage_source_options(state, ability, &prompt_filter);
                    // If no legal source exists, the replacement does nothing
                    // (CR 609.7a) — fall through with no source filter rather
                    // than wedging on an empty prompt.
                    if !options.is_empty() {
                        state.park_ability_continuation(PendingContinuation::new(
                            Box::new(ability.clone()),
                            state,
                        ));
                        state.set_waiting_for(WaitingFor::DamageSourceChoice {
                            player: ability.controller,
                            source_filter: prompt_filter,
                            options,
                        });
                        events.push(GameEvent::EffectResolved {
                            kind: EffectKind::CreateDamageReplacement,
                            source_id: ability.source_id,
                            subject: None,
                        });
                        return Ok(());
                    }
                    None
                }
            }
        }
        // CR 609.7a/b: capture every declared source target before the shield
        // is installed. This turns `ParentTargetSlot` into `SpecificObject`
        // while retaining the sibling live qualifier that damage-time matching
        // rechecks. The existing chosen-source continuation above remains the
        // authority for prompting and then reaches the same materialization.
        other => other
            .as_ref()
            .map(|filter| resolve_source_filter(filter, state, ability)),
    };

    // CR 614.5 vs CR 611.2a: label the shield by its actual lifetime.
    // `replacement_choice_label` falls back to `description` for any shield whose
    // `execute` shape it doesn't recognize, so a CR 616.1 ordering prompt renders
    // this string verbatim — a `Continuous` shield (Heroic Sacrifice, Gideon's
    // Sacrifice) must not announce itself as one-shot.
    let description = match redirect_lifetime {
        RedirectionLifetime::OneOpportunity => "One-shot damage replacement",
        RedirectionLifetime::Continuous => "Continuous damage replacement",
    };
    let mut shield = ReplacementDefinition::new(ReplacementEvent::DamageDone)
        .description(description.to_string());

    // CR 614.1a: Match filters — which damage source / recipient / kind this
    // one-shot replaces. SelfRef ("it"/"~"/"this creature") matches the host;
    // ChosenDamageSource was resolved above to a concrete SpecificObject.
    if let Some(filter) = resolved_source_filter {
        shield = shield.damage_source_filter(filter);
    }
    if let Some(filter) = target_filter {
        shield = shield.damage_target_filter(filter);
    }
    if let Some(scope) = combat_scope {
        shield = shield.combat_scope(scope);
    }

    // CR 614.9 + CR 608.2k: Decide where to host the shield and whether the
    // original recipient consumed a declared object target slot. Hosting on an
    // object with `valid_card: SelfRef` (set below) makes the shield fire only on
    // damage to that object (mirrors `prevent_damage::resolve`'s host-on-target
    // pattern). Mirror the RECIPIENT-position slot/spec skip predicate in
    // `ability_utils` EXACTLY. A context-ref recipient (the en-Kor cycle's
    // `SelfRef`, and any future event anaphor) surfaces NO target slot, so the
    // redirect reads the FIRST object target; a declared recipient (Jade
    // Monolith) consumes the first slot and the redirect reads the SECOND. Both
    // the index arithmetic AND the shield host must come from this one
    // predicate — deriving only the index here would host the shield on the
    // redirect destination for any non-`SelfRef` context ref.
    //
    // SCOPE OF THAT GUARANTEE (mirrors the note in `exchange_control.rs`):
    // routing through `resolved_targets` avoids that outcome only for the
    // filters it owns a TIER for — `SelfRef`, `SourceOrPaired`,
    // `CostPaidObject`, `AmassedArmy`, `ParentTarget{,Slot}`, and the
    // `is_pure_event_context_filter` group. `is_context_ref()` admits more
    // than that, and a member without a tier falls through to
    // `resolved_targets`' terminal `ability.targets.clone()`, whose first
    // object IS `targets[0]` — the redirect destination. Same wrong host, by
    // a different route, and `recipient_host.is_none()` does not catch it
    // because the host is `Some`.
    //
    // This is the seam where that is likeliest to become reachable: CR 615.5
    // gives the damage-replacement domain its own anaphors, and two of them —
    // `ControllerAndControlledPermanents` ("you and permanents you control", a
    // natural recipient) and `PostReplacementDamageSource` — have NO tier
    // today. Note `PostReplacementDamageSource` is the one `PostReplacement*`
    // filter absent from `is_pure_event_context_filter` while its three
    // siblings are present. A new context-ref recipient must be given a tier
    // in `resolved_targets` before it appears in a parse.
    //
    // The REDIRECT
    // position is declared by construction (`DamageRedirectTarget::
    // ChosenTarget`), so its positional `ability.targets.get(redirect_slot)`
    // read needs no matching predicate.
    let recipient_context_ref = recipient_object_filter
        .as_ref()
        .filter(|f| f.is_context_ref());
    // One shared declaration-order authority serves targeting and resolution.
    // The source's slot is distinct from the replacement host, so a stack spell
    // can leave the stack after resolution while its `SpecificObject` damage
    // filter remains installed in the shield.
    let roles = damage_replacement_target_roles(&ability.effect).unwrap_or_default();
    let source_slot_count = usize::from(matches!(
        roles.first(),
        Some(DamageReplacementTargetRole::DeclaredSource(_))
    ));
    let redirect_slot = roles
        .iter()
        .position(|role| matches!(role, DamageReplacementTargetRole::RedirectRecipient(_)));
    let original_recipient_slot = roles
        .iter()
        .position(|role| matches!(role, DamageReplacementTargetRole::OriginalRecipient(_)));
    // CR 614.9 + CR 115.4: the original recipient of a redirection may be a
    // battle, creature, planeswalker, OR PLAYER, and an `OriginalRecipient(Any)`
    // role offers the CR 115.4 domain, players included. The declared recipient
    // is therefore kept as a positional `TargetRef` (the same read the redirect
    // slot uses below), never through an object-only filter that would skip a
    // player and pick the NEXT object target — the redirect destination.
    let recipient_target: Option<TargetRef> =
        match (recipient_context_ref, recipient_object_filter.is_some()) {
            (Some(filter), _) => targeting::resolved_targets(ability, filter, state)
                .into_iter()
                .find_map(|t| match t {
                    TargetRef::Object(id) => Some(TargetRef::Object(id)),
                    TargetRef::Player(_) => None,
                }),
            (None, true) => match original_recipient_slot {
                // CR 601.2c + CR 608.2b: the target announced for this role, read at
                // the role's own declaration-order position.
                Some(slot) => ability.targets.get(slot).cloned(),
                // A non-context-ref recipient filter always declares the role
                // (`damage_replacement_target_roles`); kept as the prior object read
                // so this match stays total without a panic.
                None => chosen_target_object(ability, source_slot_count).map(TargetRef::Object),
            },
            (None, false) => None,
        };

    // CR 614.9 + CR 400.7: a DECLARED context-ref recipient whose referent is
    // gone ("...dealt to ~" after the source left the battlefield, so
    // `resolved_targets`' CR 400.7 currency check binds nothing) must install
    // NO shield. Without this guard the `recipient_target.is_none()` fallback
    // below would push an unconstrained shield into
    // `state.pending_damage_replacements`: the en-Kor class carries no
    // `target_filter`, and `valid_card: SelfRef` is only stamped on the hosted
    // branch, so that shield would redirect the next damage dealt to ANY
    // object this turn instead of doing nothing.
    //
    // Gated on `recipient_context_ref` — NOT on `recipient_object_filter` —
    // so this restores exactly the pre-`is_context_ref()` behavior and leaves
    // the declared-recipient path (`chosen_target_object` returning `None`)
    // on its existing fallback. That path has the same latent hazard, but it
    // predates this change and is deliberately left alone here.
    if recipient_context_ref.is_some() && recipient_target.is_none() {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::CreateDamageReplacement,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 614.5 + CR 614.9: Tag the shield as the appropriate one-shot kind.
    // Exactly one of `modification` / `redirect_to` is `Some` (parser invariant).
    match (modification, redirect_to) {
        (Some(modification), None) => {
            // CR 614.1a: amount-modifying one-shot (Desperate Gambit "deals
            // double that damage instead"). The amount formula reuses the
            // existing `DamageModification` axis; the shield kind classifies it
            // as one-shot so `damage_done_applier` consumes it after one use.
            shield = shield
                .damage_modification(modification)
                .damage_replacement_oneshot_shield();
        }
        (None, Some(recipient)) => {
            // CR 614.9: redirection shield (Soltari Guerrillas, Beacon of
            // Destiny, Jade Monolith, Goblin Psychopath, and the CR 611.2a
            // duration-bound class — Heroic Sacrifice, Gideon's Sacrifice).
            // Materialize relative and declared destinations independently:
            // Neither "you" nor a self-reference borrows the protected target's slot.
            let (runtime_recipient, redirect_target) = match recipient {
                // CR 109.5 + CR 113.8: "you" belongs to the creating ability's
                // controller, not its source's or storage host's later controller.
                // Reuse the concrete-destination carrier without declaring a target.
                DamageRedirectTarget::Controller => (
                    DamageRedirectTarget::ChosenTarget,
                    Some(TargetFilter::SpecificPlayer {
                        id: ability.controller,
                    }),
                ),
                // CR 201.5 + CR 113.7: a self-reference names the creating
                // ability's source. Only a shield hosted on that same object
                // can use the host-relative SourceObject at damage time.
                DamageRedirectTarget::SourceObject if redirect_lifetime.is_one_opportunity() => {
                    let source = ability.effect_source_ref(state);
                    let hosted_on_source = recipient_target
                        .as_ref()
                        .is_none_or(|host| *host == TargetRef::Object(ability.source_id));
                    if hosted_on_source && source.is_some_and(|pin| pin.is_current(state)) {
                        (recipient, None)
                    } else {
                        // CR 400.7 + CR 614.9: retain even a stale incarnation.
                        // Looking up the id again could redirect to a returned permanent.
                        shield.redirect_destination = source;
                        (
                            DamageRedirectTarget::ChosenTarget,
                            source.map(|pin| TargetFilter::SpecificObject { id: pin.object_id }),
                        )
                    }
                }
                DamageRedirectTarget::ChosenTarget => {
                    // The redirect target is the LAST declared object slot — the
                    // original-recipient slot (Jade Monolith) is declared first when
                    // both are present, though no single card has both today. The
                    // CR 611.2a class declares NO slot of its own: its recipient is
                    // the target its parent instruction already chose ("Choose target
                    // creature you control. …to the chosen creature instead"), which
                    // reaches this resolver through the propagated parent targets.
                    // A declared redirect recipient has its own role slot. The
                    // continuous "the chosen creature" grammar instead reuses an
                    // already propagated parent target and deliberately declares no
                    // new role; retain that target as the redirect recipient. The
                    // source-role offset keeps a future source-targeted version of
                    // that grammar from borrowing the source as its destination.
                    let chosen_redirect: Option<TargetRef> = match redirect_slot {
                        // Declared RedirectRecipient role: positional read, so a player
                        // target isn't skipped.
                        Some(slot) => ability.targets.get(slot).cloned(),
                        // CR 611.2a parent-propagated class (Heroic/Gideon's Sacrifice):
                        // unchanged object read.
                        None => {
                            chosen_target_object(ability, source_slot_count).map(TargetRef::Object)
                        }
                    };
                    let latched = chosen_redirect.map(|chosen| {
                        // CR 614.9: a redirection may name a player recipient; latch the
                        // target declared at cast or activation (CR 601.2c / CR 602.2b)
                        // and legal on resolution (CR 608.2b).
                        match chosen {
                            TargetRef::Object(id) => TargetFilter::SpecificObject { id },
                            TargetRef::Player(id) => TargetFilter::SpecificPlayer { id },
                        }
                    });
                    (recipient, latched)
                }
                // These destinations retain their existing damage-time identities.
                DamageRedirectTarget::DamageSourceController
                | DamageRedirectTarget::SourceObject
                | DamageRedirectTarget::AttachedToSource => (recipient, None),
            };
            if redirect_lifetime.is_one_opportunity() {
                // CR 609.7a + CR 609.7b + CR 400.7: bind the actual source
                // choice alongside its qualifier when the shield requires one.
                if matches!(source_filter, Some(TargetFilter::ChosenDamageSource { .. })) {
                    let Some(source) = choose_damage_source::chosen_damage_source_reference(state)
                    else {
                        events.push(GameEvent::EffectResolved {
                            kind: EffectKind::CreateDamageReplacement,
                            source_id: ability.source_id,
                            subject: None,
                        });
                        return Ok(());
                    };
                    shield.chosen_damage_source = Some(source);
                }
                // CR 608.2b + CR 400.7: only a chosen destination takes its pin
                // from the live target. A self-reference already has its source pin.
                if let (
                    DamageRedirectTarget::ChosenTarget,
                    Some(TargetFilter::SpecificObject { id }),
                ) = (recipient, &redirect_target)
                {
                    shield.redirect_destination =
                        state.objects.get(id).map(ObjectIncarnationRef::from_object);
                }
            }
            // CR 614.5 vs CR 611.2a: preserve the amount and lifetime while
            // storing the concrete destination for the damage-time applier.
            shield = shield.redirection_shield(
                runtime_recipient,
                redirect_amount.unwrap_or(PreventionAmount::All),
                redirect_lifetime,
            );
            if let Some(target) = redirect_target {
                shield = shield.redirect_target(target);
            }
        }
        (Some(_), Some(_)) | (None, None) => {
            return Err(EffectError::InvalidParam(
                "CreateDamageReplacement requires exactly one of modification / redirect_to"
                    .to_string(),
            ))
        }
    }

    // CR 614.1a + CR 514.2: The shield is a replacement effect with a "this
    // turn" lifetime (ends at cleanup, CR 514.2). Placement below is engine
    // plumbing — store it where `find_applicable_replacements` can reach it
    // (Battlefield/Command-zone objects + the pending registry):
    //   * Jade Monolith ("to target creature") → host on the chosen creature
    //     with `valid_card: SelfRef` so it fires only on damage to it.
    //   * A declared PLAYER original recipient → floating shield scoped to that
    //     player, the storage `prevent_damage::resolve` uses for a targeted player.
    //   * A permanent source (Beacon / Soltari / Goblin Psychopath) → host on
    //     the source object on the battlefield.
    //   * An instant/sorcery source mid-resolution (Desperate Gambit) → host in
    //     the game-level pending registry so the shield outlives stack resolution.
    match recipient_target {
        Some(TargetRef::Object(host_id)) => {
            if shield.valid_card.is_none() {
                shield.valid_card = Some(TargetFilter::SelfRef);
            }
            // CR 611.2c + CR 613.1: the recipient-hosted shield is stored on its host so
            // the pipeline can find it, but it is not one of that host's
            // characteristics, so the CR 613.1 reseed must carry it. CR 702.26b: the
            // per-arm phasing decision is "keep the gate, vacuous" here — the host IS
            // the damage recipient, and a phased-out permanent cannot be dealt damage.
            if let Some(obj) = state.objects.get_mut(&host_id) {
                obj.install_resolution_replacement(shield);
            }
        }
        Some(TargetRef::Player(player)) => {
            // CR 614.9 + CR 614.1a: a player cannot host a replacement, so the shield
            // floats and its recipient scope is the chosen player — the
            // `DamageTargetFilter::Player { Specific }` matcher fires only on damage
            // dealt to that player. CR 113.7a: the shield exists independently of
            // the resolving source. Same authority and anchors as a player-targeted
            // prevention shield, so the two installs cannot drift.
            let player_shield = shield.damage_target_filter(
                crate::game::effects::prevent_damage::player_damage_filter(player),
            );
            crate::game::effects::prevent_damage::push_player_scoped_shield(
                state,
                ability.controller,
                ability.source_id,
                player_shield,
            );
        }
        None => {
            let is_permanent_on_battlefield = state
                .objects
                .get(&ability.source_id)
                .is_some_and(|obj| obj.zone == Zone::Battlefield);
            if is_permanent_on_battlefield {
                // CR 611.2c + CR 613.1: this arm stays OBJECT-hosted deliberately (see
                // the registry note in the `else` below), but it is still routed through
                // the resolution-install authority so a Beacon-of-Destiny-class redirect
                // shield survives a layer pass. It still dies with its host's zone
                // change, and CR 702.26b still gates it off while the host is phased
                // out: for a `SourceObject` recipient that is vacuous
                // (`redirect_recipient_is_legal` requires a battlefield permanent), and
                // for an implicit player or `AttachedToSource` recipient it is a
                // PRE-EXISTING CR 113.7a divergence. Latching the player destination
                // does not repair this object-hosted lifetime limitation.
                if let Some(obj) = state.objects.get_mut(&ability.source_id) {
                    obj.install_resolution_replacement(shield);
                }
            } else {
                // CR 109.4 + CR 113.8 + CR 614.1a: Anchor the installing controller so a
                // controller-relative `damage_source_filter` (e.g. Desperate Gambit's
                // chosen "source you control" recheck) matches under the sentinel host.
                // Delegated to the one floating-install authority so this file and
                // `prevent_damage.rs` cannot drift.
                //
                // `anchor_zones` is EMPTY, and that is structural, not incidental: this
                // arm is only being refactored onto the authority, it moves NO shield.
                // Every shield reaching it was already registry-hosted before the
                // authority existed (including one from a Command-zone source, which the
                // `Zone::Battlefield`-only fork above also routes here), so anchoring any
                // of them would be an unmeasured behavior change on a pre-existing
                // population -- over-matching, the inverse of the under-matching the
                // anchor exists to fix.
                //
                // CR 113.7a: the battlefield arm above deliberately stays object-hosted
                // and is NOT moved here. `replacement.rs::redirect_damage_event` passes
                // `rid.source` to `resolve_redirect_recipient`, which has no
                // `ObjectId(0)` sentinel arm: `SourceObject` would build
                // `TargetRef::Object(ObjectId(0))` and be
                // rejected by `redirect_recipient_is_legal`, and `AttachedToSource`
                // resolves `attached_to` live and is not concretizable at install time at
                // all. That is an `rid.source` (storage-discriminator) failure, which the
                // `source_object` host anchor does not address -- the anchor supplies the
                // HOST identity, not the registry-vs-object storage route. The battlefield
                // arm's layer-fragility is fixed instead by installing through
                // `GameObject::install_resolution_replacement` (CR 611.2c).
                crate::game::effects::install_floating_damage_replacement(
                    state,
                    shield,
                    ability.controller,
                    ability.source_id,
                    &[],
                );
            }
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::CreateDamageReplacement,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// Return the `skip`-th object target declared for this ability, if any.
fn chosen_target_object(ability: &ResolvedAbility, skip: usize) -> Option<ObjectId> {
    ability
        .targets
        .iter()
        .filter_map(|t| match t {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .nth(skip)
}

/// CR 614.9: Resolve a redirection recipient to a concrete `TargetRef` against
/// the live game state at damage time. `Controller`, `SourceObject` and
/// `AttachedToSource` are relative to the replacement host. `ChosenTarget`
/// reads the shield's captured destination, including the creating ability's
/// controller or a source distinct from the host.
///
/// Used by `replacement::damage_done_applier` to rewrite the damage event's
/// recipient. Returns `None` when no concrete recipient can be resolved.
pub(crate) fn resolve_redirect_recipient(
    state: &GameState,
    recipient: DamageRedirectTarget,
    replacement_host_id: ObjectId,
    prospective_damage_source_id: ObjectId,
    source_incarnation: Option<u64>,
    chosen: Option<TargetRef>,
) -> Option<TargetRef> {
    match recipient {
        DamageRedirectTarget::Controller => state
            .objects
            .get(&replacement_host_id)
            .map(|obj| TargetRef::Player(obj.controller)),
        // CR 113.7a + CR 400.7 + CR 608.2h: read the prospective damage
        // source (including a spell on the stack) while it remains current.
        // After a zone change, only that incarnation's exit information applies.
        DamageRedirectTarget::DamageSourceController => state
            .objects
            .get(&prospective_damage_source_id)
            .filter(|obj| source_incarnation.is_none_or(|pin| obj.incarnation == pin))
            .map(|obj| obj.controller)
            .or_else(|| {
                crate::game::filter::exit_lki_for_incarnation(
                    state,
                    prospective_damage_source_id,
                    source_incarnation?,
                )
                .map(|lki| lki.controller)
            })
            .map(TargetRef::Player),
        DamageRedirectTarget::SourceObject => Some(TargetRef::Object(replacement_host_id)),
        // CR 614.9: the latched object or player; `redirect_recipient_is_legal`
        // rechecks it live on every damage event.
        DamageRedirectTarget::ChosenTarget => chosen,
        // CR 303.4b + CR 301.5a: the Aura's/Equipment's own host, read LIVE from
        // `attached_to` on every damage event rather than latched at install, so
        // moving the attachment moves the redirect (Pariah, Pariah's Shield, With
        // Great Power . . .). `redirect_damage_event` passes `rid.source` — the
        // shield host — as `source_id`, so this is that permanent's own host.
        //
        // `AttachTarget::as_object` yields `None` for a PLAYER host (the Curse
        // cycle) and for an unattached source, so both produce no recipient here
        // — which the caller treats as "the redirection does nothing".
        //
        // The player case is a CORPUS boundary, not a rules one: CR 614.9
        // explicitly permits a player recipient ("…with the same damage dealt to
        // another battle, creature, planeswalker, or PLAYER"). No corpus Curse
        // names its enchanted *player* as a redirect recipient, so nothing binds
        // that shape today; if such a card appears, this arm must grow a
        // `TargetRef::Player` branch rather than keep returning `None`.
        // (`redirect_recipient_is_legal` already accepts player recipients, and
        // the CR 614.9 "left the game" clause is checked there.)
        DamageRedirectTarget::AttachedToSource => state
            .objects
            .get(&replacement_host_id)
            .and_then(|obj| obj.attached_to.as_ref())
            .and_then(AttachTarget::as_object)
            .map(TargetRef::Object),
    }
}

/// CR 614.9 + CR 702.26b + CR 702.26d: a redirect needs a battle, creature,
/// or planeswalker that exists on the battlefield, or a player who can receive
/// damage. A phased-out permanent is treated as absent without changing zones.
/// An illegal recipient leaves the damage on the original recipient.
pub(crate) fn redirect_recipient_is_legal(state: &GameState, recipient: &TargetRef) -> bool {
    match recipient {
        TargetRef::Object(id) => state.objects.get(id).is_some_and(|obj| {
            obj.is_phased_in_permanent()
                && (obj.card_types.core_types.contains(&CoreType::Creature)
                    || obj.card_types.core_types.contains(&CoreType::Planeswalker)
                    || obj.card_types.core_types.contains(&CoreType::Battle))
        }),
        TargetRef::Player(pid) => state
            .players
            .iter()
            .find(|player| player.id == *pid)
            .is_some_and(|player| !player.is_eliminated && !player.is_phased_out()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::effects::deal_damage;
    use crate::game::object_reads::Reader;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        DamageModification, DamageTargetFilter, DamageTargetPlayerScope, RedirectionLifetime,
        ShieldKind, SourceExclusion, TargetFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;
    use crate::types::player::PlayerId;

    fn create_creature(state: &mut GameState, owner: PlayerId, name: &str) -> ObjectId {
        let id = create_object(state, CardId(1), owner, name.to_string(), Zone::Battlefield);
        state.objects.get_mut(&id).unwrap().card_types.core_types = vec![CoreType::Creature];
        id
    }

    #[test]
    fn damage_source_controller_uses_prospective_source_not_replacement_host() {
        // Typed internal seam control: the durable parser currently has no
        // printed Controller producer. This does not model a fabricated card.
        let mut state = GameState::new_two_player(42);
        let replacement_host = create_creature(&mut state, PlayerId(0), "Replacement Host");
        let damage_source = create_creature(&mut state, PlayerId(1), "Damage Source");
        let incarnation = Some(state.objects[&damage_source].incarnation);

        assert_eq!(
            resolve_redirect_recipient(
                &state,
                DamageRedirectTarget::DamageSourceController,
                replacement_host,
                damage_source,
                incarnation,
                None,
            ),
            Some(TargetRef::Player(PlayerId(1))),
            "CR 614.9: redirect to the live controller of the prospective damage source"
        );
        assert_eq!(
            resolve_redirect_recipient(
                &state,
                DamageRedirectTarget::Controller,
                replacement_host,
                damage_source,
                incarnation,
                None,
            ),
            Some(TargetRef::Player(PlayerId(0))),
            "legacy Controller remains the replacement host's controller"
        );
        state.objects.get_mut(&replacement_host).unwrap().controller = PlayerId(1);
        state.objects.get_mut(&damage_source).unwrap().controller = PlayerId(0);
        for (recipient, expected) in [
            (DamageRedirectTarget::Controller, PlayerId(1)),
            (DamageRedirectTarget::DamageSourceController, PlayerId(0)),
        ] {
            assert_eq!(
                resolve_redirect_recipient(
                    &state,
                    recipient,
                    replacement_host,
                    damage_source,
                    incarnation,
                    None,
                ),
                Some(TargetRef::Player(expected)),
                "live identity follows its own authority after controllers change"
            );
        }
    }

    fn amount_oneshot_ability(source: ObjectId, controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                // SelfRef source filter: the shield fires on damage dealt *by*
                // the shield host (Desperate Gambit's chosen source ≡ host here).
                source_filter: Some(TargetFilter::SelfRef),
                combat_scope: None,
                target_filter: None,
                modification: Some(DamageModification::Double),
                redirect_to: None,
                redirect_amount: None,
                redirect_object_filter: None,
                recipient_object_filter: None,
            },
            vec![],
            source,
            controller,
        )
    }

    /// CR 614.5 + CR 614.1a: A one-shot amount replacement doubles exactly one
    /// damage event, then is consumed — the *second* event from the same source
    /// is unmodified. This is the discriminating contract distinguishing a
    /// one-shot (Desperate Gambit) from a continuous static (Furnace of Rath).
    #[test]
    fn amount_oneshot_doubles_once_then_is_consumed() {
        let mut state = GameState::new_two_player(42);
        let source = create_creature(&mut state, PlayerId(0), "Chosen Source");

        let ability = amount_oneshot_ability(source, PlayerId(0));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Shield is hosted on the battlefield source object, tagged one-shot.
        let host = state.objects.get(&source).unwrap();
        assert_eq!(host.replacement_definitions.len(), 1);
        assert!(matches!(
            host.replacement_definitions[0].shield_kind,
            ShieldKind::DamageReplacementOneShot
        ));
        // CR 614.5 + CR 514.2: the one-shot window is carried by `expiry`, which is
        // the only thing `turns::execute_cleanup` reads. Revert guard for
        // `ReplacementDefinition::damage_replacement_oneshot_shield`'s stamp.
        assert_eq!(
            host.replacement_definitions[0].expiry,
            Some(crate::types::ability::RestrictionExpiry::EndOfTurn)
        );

        // First damage: 3 → doubled to 6 (opponent 20 → 14).
        let ctx = deal_damage::DamageContext::from_source(&state, source).unwrap();
        let mut events = Vec::new();
        let r1 = deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Player(PlayerId(1)),
            3,
            false,
            &mut events,
        )
        .unwrap();
        assert!(
            matches!(r1, deal_damage::DamageResult::Applied(6)),
            "first event must double 3 → 6"
        );
        assert_eq!(state.players[1].life, 14);

        // Shield consumed after one use (CR 614.5).
        assert!(
            state.objects.get(&source).unwrap().replacement_definitions[0].is_consumed,
            "one-shot must be consumed after its single use"
        );

        // Second damage: 3 → UNMODIFIED 3 (one-shot spent). 14 → 11.
        let mut events = Vec::new();
        let r2 = deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Player(PlayerId(1)),
            3,
            false,
            &mut events,
        )
        .unwrap();
        assert!(
            matches!(r2, deal_damage::DamageResult::Applied(3)),
            "second event must NOT be doubled (one-shot consumed)"
        );
        assert_eq!(state.players[1].life, 11);
    }

    /// CR 611.2c + CR 613.1 + CR 614.9 (issue #8485, matrix row 19): a
    /// BATTLEFIELD-SOURCED redirection shield still redirects after a layer pass.
    ///
    /// This arm is deliberately left OBJECT-hosted — `resolve_redirect_recipient`
    /// reads `rid.source`, and it has no `ObjectId(0)` sentinel arm, so moving it to
    /// the floating registry would silently no-op `DamageRedirectTarget::
    /// {SourceObject, AttachedToSource}`. But object-hosting made it
    /// layer-fragile, which is what routing through
    /// `GameObject::install_resolution_replacement` fixes (CR 611.2c: the shield is
    /// not one of the source's characteristics, so the CR 613.1 reseed carries it).
    ///
    /// The named redirect suites do not cover this arm: `veteran_bodyguard_tap_
    /// redirect.rs` is a printed static (base-seeded) and `heroic_sacrifice_
    /// redirect.rs` is instant-sourced (already registry-hosted).
    ///
    /// Revert-failing against C2: without the authority the shield is gone after the
    /// pass and the damage lands on the original recipient.
    #[test]
    fn battlefield_sourced_redirect_survives_a_layer_pass() {
        let mut state = GameState::new_two_player(42);
        let source = create_creature(&mut state, PlayerId(0), "Redirector");
        let victim = create_creature(&mut state, PlayerId(1), "Victim");

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: Some(TargetFilter::SelfRef),
                combat_scope: None,
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::Controller),
                redirect_amount: None,
                redirect_object_filter: None,
                recipient_object_filter: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();
        assert!(
            state.objects[&source].replacement_definitions[0].is_resolution_installed(),
            "CR 611.2c: the battlefield arm is object-hosted but resolution-stamped"
        );

        // CR 613.1: a layer pass between install and use.
        state.layers_dirty.mark_full();
        crate::game::layers::evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&source].replacement_definitions.len(),
            1,
            "the redirect shield must survive the CR 613.1 reset"
        );

        let ctx = deal_damage::DamageContext::from_source(&state, source).unwrap();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(victim),
            4,
            false,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(
            state.objects[&victim].damage_marked(Reader::Outside),
            0,
            "CR 614.9: the damage is still redirected after the pass"
        );
        assert_eq!(state.players[0].life, 16);

        // Known CR 113.7a limitation: once the SOURCE is gone the object-hosted
        // shield stops applying. This records storage behavior, not a rules oracle.
        let mut state2 = GameState::new_two_player(42);
        let source2 = create_creature(&mut state2, PlayerId(0), "Redirector");
        let victim2 = create_creature(&mut state2, PlayerId(1), "Victim");
        let ability2 = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: None,
                combat_scope: None,
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::Controller),
                redirect_amount: None,
                redirect_object_filter: None,
                recipient_object_filter: None,
            },
            vec![],
            source2,
            PlayerId(0),
        );
        resolve(&mut state2, &ability2, &mut Vec::new()).unwrap();
        crate::game::zones::move_to_zone(&mut state2, source2, Zone::Graveyard, &mut Vec::new());
        let ctx2 = deal_damage::DamageContext::from_source(&state2, victim2).unwrap();
        deal_damage::apply_damage_to_target(
            &mut state2,
            &ctx2,
            TargetRef::Object(victim2),
            4,
            false,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(
            state2.players[0].life, 20,
            "a host-bound redirect does nothing once its host left the battlefield"
        );
    }

    /// CR 611.2a + CR 611.2c (issue #8485, matrix row 20): a ONE-SHOT redirection
    /// shield stays CONSUMED across a layer pass. This is the property dual-write
    /// cannot deliver — two copies plus mutable state means the pristine base twin
    /// is re-seeded over the spent live one on every pass.
    ///
    /// The fixture passes `redirect_amount: None`, which `resolve` turns into
    /// `PreventionAmount::All` with `RedirectionLifetime::OneOpportunity`, so there
    /// is no `Next(n)` depletion arithmetic here at all — the observable is
    /// `is_consumed`, set once and never cleared. (This test previously claimed
    /// `Next(n)` depletion and cited CR 615.7 for it; CR 615.7 is the *prevention*
    /// shield-arithmetic rule and describes neither the shape nor the effect class.
    /// CR 615.3 and CR 615.8, cited in the assertion below, are likewise scoped to
    /// PREVENTION effects, while this is a REDIRECTION effect — CR 614.9. The rule
    /// that actually governs the one-opportunity window is CR 611.2a: a continuous
    /// effect from the resolution of a spell or ability "lasts as long as stated by
    /// the spell or ability creating it", and "the next time" states exactly one
    /// opportunity. One rule, used in both places.)
    #[test]
    fn redirect_one_shot_stays_consumed_across_a_layer_pass() {
        let mut state = GameState::new_two_player(42);
        let source = create_creature(&mut state, PlayerId(0), "Redirector");
        let victim = create_creature(&mut state, PlayerId(1), "Victim");

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: Some(TargetFilter::SelfRef),
                combat_scope: None,
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::Controller),
                redirect_amount: None,
                redirect_object_filter: None,
                recipient_object_filter: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        // Reach-guard: the first event IS redirected.
        let ctx = deal_damage::DamageContext::from_source(&state, source).unwrap();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(victim),
            2,
            false,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(state.players[0].life, 18);
        assert!(state.objects[&source].replacement_definitions[0].is_consumed);

        // CR 613.1: the pass must not refill the spent one-shot.
        state.layers_dirty.mark_full();
        crate::game::layers::evaluate_layers(&mut state);
        assert!(
            state.objects[&source].replacement_definitions[0].is_consumed,
            "CR 611.2a: the stated one-opportunity window is used up, and a layer \
             pass has no authority to un-spend it"
        );

        let ctx = deal_damage::DamageContext::from_source(&state, source).unwrap();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(victim),
            2,
            false,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(
            state.players[0].life, 18,
            "the second event is NOT redirected"
        );
        assert_eq!(state.objects[&victim].damage_marked(Reader::Outside), 2);
    }

    /// CR 614.9: A redirection one-shot redirects the recipient (here to the
    /// controller) and is consumed after one use.
    #[test]
    fn redirect_oneshot_redirects_recipient_then_is_consumed() {
        let mut state = GameState::new_two_player(42);
        // Damage source is controlled by player 0; redirect "to you" → player 0.
        let source = create_creature(&mut state, PlayerId(0), "Redirector");
        let victim = create_creature(&mut state, PlayerId(1), "Victim");

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: Some(TargetFilter::SelfRef),
                combat_scope: None,
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::Controller),
                redirect_amount: None,
                redirect_object_filter: None,
                recipient_object_filter: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(matches!(
            state.objects.get(&source).unwrap().replacement_definitions[0].shield_kind,
            ShieldKind::Redirection {
                recipient: DamageRedirectTarget::ChosenTarget,
                amount: PreventionAmount::All,
                lifetime: RedirectionLifetime::OneOpportunity
            }
        ));

        assert_eq!(
            state.objects[&source].replacement_definitions[0].redirect_target,
            Some(TargetFilter::SpecificPlayer { id: PlayerId(0) })
        );

        // Damage 4 aimed at the opponent's creature is redirected to player 0
        // (the source's controller): the creature takes 0, player 0 loses 4.
        let ctx = deal_damage::DamageContext::from_source(&state, source).unwrap();
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(victim),
            4,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state
                .objects
                .get(&victim)
                .unwrap()
                .damage_marked(Reader::Outside),
            0,
            "redirected damage must not land on the original creature"
        );
        assert_eq!(
            state.players[0].life, 16,
            "controller takes the 4 redirected damage"
        );
        assert!(
            state.objects.get(&source).unwrap().replacement_definitions[0].is_consumed,
            "redirection one-shot must be consumed after one use"
        );
    }

    /// CR 614.9: The en-Kor cycle — "the next N damage that would be dealt to ~
    /// this turn is dealt to target creature you control instead." The original
    /// recipient is the source itself (`recipient_object_filter: SelfRef`), so the
    /// shield is hosted on the source and fires on damage TO it; incoming damage
    /// is redirected to the chosen creature.
    #[test]
    fn redirect_oneshot_self_recipient_redirects_incoming_damage_to_chosen() {
        let mut state = GameState::new_two_player(42);
        let en_kor = create_creature(&mut state, PlayerId(0), "Nomads en-Kor");
        let chosen = create_creature(&mut state, PlayerId(0), "Chosen Creature");
        let attacker = create_creature(&mut state, PlayerId(1), "Attacker");

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: None,
                combat_scope: None,
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::ChosenTarget),
                redirect_amount: Some(PreventionAmount::Next(1)),
                redirect_object_filter: Some(TargetFilter::Typed(
                    crate::types::ability::TypedFilter::creature(),
                )),
                recipient_object_filter: Some(TargetFilter::SelfRef),
            },
            vec![TargetRef::Object(chosen)],
            en_kor,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 614.9: the shield is hosted on the en-Kor source (recipient `~`),
        // scoped to damage to it (valid_card SelfRef), redirecting to `chosen`.
        let host = state.objects.get(&en_kor).unwrap();
        assert_eq!(
            host.replacement_definitions.len(),
            1,
            "shield is hosted on the source, not the redirect target"
        );
        let shield = &host.replacement_definitions[0];
        assert!(matches!(
            shield.shield_kind,
            ShieldKind::Redirection {
                recipient: DamageRedirectTarget::ChosenTarget,
                amount: PreventionAmount::Next(1),
                lifetime: RedirectionLifetime::OneOpportunity
            }
        ));
        assert_eq!(shield.valid_card, Some(TargetFilter::SelfRef));
        // CR 614.9 + CR 611.2a + CR 514.2: the redirection shield's turn window
        // lives in `expiry` — `lifetime` above decides CONSUMPTION only, and
        // `turns::execute_cleanup` reads `expiry` alone. Revert guard for
        // `ReplacementDefinition::redirection_shield`'s stamp.
        assert_eq!(
            shield.expiry,
            Some(crate::types::ability::RestrictionExpiry::EndOfTurn)
        );
        assert_eq!(
            shield.redirect_target,
            Some(TargetFilter::SpecificObject { id: chosen }),
            "the chosen creature is captured as the redirect recipient"
        );
        assert!(
            state
                .objects
                .get(&chosen)
                .unwrap()
                .replacement_definitions
                .is_empty(),
            "no shield is hosted on the redirect target"
        );

        // CR 614.9: only "the next 1 damage" is redirected. From a 3-damage
        // event, en-Kor still takes 2 and the chosen creature takes 1.
        let ctx = deal_damage::DamageContext::from_source(&state, attacker).unwrap();
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(en_kor),
            3,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state
                .objects
                .get(&en_kor)
                .unwrap()
                .damage_marked(Reader::Outside),
            2,
            "only one damage is redirected away from the en-Kor creature"
        );
        assert_eq!(
            state
                .objects
                .get(&chosen)
                .unwrap()
                .damage_marked(Reader::Outside),
            1,
            "the chosen creature receives exactly the redirected damage"
        );
        assert!(
            state.objects.get(&en_kor).unwrap().replacement_definitions[0].is_consumed,
            "the one-shot is consumed after its single use"
        );
    }

    /// CR 611.2a + CR 614.9 + CR 614.1a: HEROIC SACRIFICE, end to end at the
    /// resolver/runtime seam. "Choose target creature you control. Until end of
    /// turn, all damage that would be dealt to you and creatures you control is
    /// dealt to the chosen creature instead."
    ///
    /// The spell is an Instant, so its shield lands in the pending registry under
    /// the sentinel host; the recipient is the target its parent instruction
    /// already bound (propagated into `ability.targets`).
    ///
    /// REVERT GUARDS — each assertion below names the axis it pins:
    /// * `RedirectionLifetime::Continuous` → without it the shield is consumed by
    ///   the FIRST damage event and the second one lands unredirected;
    /// * the `PlayerOrPermanentsControlledBy` victim conjunct → without it only
    ///   the controller is protected and damage to the bystander is untouched;
    /// * `DamageRedirectTarget::ChosenTarget` reading the propagated parent
    ///   target → without it there is no recipient and the redirect does nothing.
    #[test]
    fn heroic_sacrifice_continuous_redirect_moves_every_event_to_the_chosen_creature() {
        let mut state = GameState::new_two_player(42);
        // The resolving Instant itself — deliberately NOT on the battlefield, so
        // the shield must survive in `pending_damage_replacements`.
        let spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Heroic Sacrifice".to_string(),
            Zone::Stack,
        );
        let chosen = create_creature(&mut state, PlayerId(0), "Chosen Creature");
        let bystander = create_creature(&mut state, PlayerId(0), "Bystander");
        let enemy = create_creature(&mut state, PlayerId(1), "Enemy Creature");
        let attacker = create_creature(&mut state, PlayerId(1), "Damage Source");

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::Continuous,
                source_filter: None,
                combat_scope: None,
                target_filter: Some(DamageTargetFilter::PlayerOrPermanentsControlledBy {
                    player: DamageTargetPlayerScope::Controller,
                    permanent_type: Some(CoreType::Creature),
                    source_scope: SourceExclusion::Include,
                }),
                modification: None,
                redirect_to: Some(DamageRedirectTarget::ChosenTarget),
                redirect_amount: None,
                redirect_object_filter: None,
                recipient_object_filter: None,
            },
            // The parent "Choose target creature you control" instruction's bound
            // target, propagated into this sub-ability.
            vec![TargetRef::Object(chosen)],
            spell,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.pending_damage_replacements.len(),
            1,
            "an instant-sourced shield lives in the pending registry"
        );
        let shield = &state.pending_damage_replacements[0];
        assert!(matches!(
            shield.shield_kind,
            ShieldKind::Redirection {
                recipient: DamageRedirectTarget::ChosenTarget,
                amount: PreventionAmount::All,
                lifetime: RedirectionLifetime::Continuous
            }
        ));
        assert_eq!(
            shield.redirect_target,
            Some(TargetFilter::SpecificObject { id: chosen }),
            "the parent's chosen creature must be captured as the recipient"
        );
        assert_eq!(shield.source_controller, Some(PlayerId(0)));

        let ctx = deal_damage::DamageContext::from_source(&state, attacker).unwrap();
        let life_before = state.players[0].life;

        // Event 1: damage aimed at the controller ("to you").
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Player(PlayerId(0)),
            3,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state.players[0].life, life_before,
            "damage to the controller must move, not land"
        );
        assert_eq!(
            state
                .objects
                .get(&chosen)
                .unwrap()
                .damage_marked(Reader::Outside),
            3
        );

        // Event 2: damage aimed at ANOTHER creature you control. This is the
        // conjunct's permanent leg AND the second use of a shield that a
        // one-opportunity lifetime would already have consumed.
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(bystander),
            4,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state
                .objects
                .get(&bystander)
                .unwrap()
                .damage_marked(Reader::Outside),
            0,
            "the \"creatures you control\" victim leg must be protected too"
        );
        assert_eq!(
            state
                .objects
                .get(&chosen)
                .unwrap()
                .damage_marked(Reader::Outside),
            7,
            "a CR 611.2a continuous redirection re-fires for every event in its window"
        );
        assert!(
            !state.pending_damage_replacements[0].is_consumed,
            "a continuous shield is never consumed by use"
        );

        // Negative: a permanent you do NOT control is outside the victim scope.
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(enemy),
            5,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state
                .objects
                .get(&enemy)
                .unwrap()
                .damage_marked(Reader::Outside),
            5
        );
        assert_eq!(
            state
                .objects
                .get(&chosen)
                .unwrap()
                .damage_marked(Reader::Outside),
            7,
            "an opponent's creature must not be redirected onto the chosen creature"
        );

        // CR 614.5: damage aimed at the CHOSEN creature is inside the victim
        // scope, but the shield gets one opportunity per event — it must not
        // re-enter itself and double the damage, nor delete it.
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(chosen),
            2,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state
                .objects
                .get(&chosen)
                .unwrap()
                .damage_marked(Reader::Outside),
            9,
            "self-directed damage is marked exactly once — not 11 (re-entry), not 7 (deleted)"
        );
    }

    /// CR 614.9: A `Continuous` redirection whose recipient never bound (no
    /// parent target reached the resolver) must make the redirection DO NOTHING —
    /// the damage stays on its original recipient. It must never degrade into a
    /// CR 615 prevention that deletes the damage.
    #[test]
    fn continuous_redirect_without_a_bound_recipient_does_nothing() {
        let mut state = GameState::new_two_player(42);
        let spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Heroic Sacrifice".to_string(),
            Zone::Stack,
        );
        let attacker = create_creature(&mut state, PlayerId(1), "Damage Source");

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::Continuous,
                source_filter: None,
                combat_scope: None,
                target_filter: Some(DamageTargetFilter::PlayerOrPermanentsControlledBy {
                    player: DamageTargetPlayerScope::Controller,
                    permanent_type: Some(CoreType::Creature),
                    source_scope: SourceExclusion::Include,
                }),
                modification: None,
                redirect_to: Some(DamageRedirectTarget::ChosenTarget),
                redirect_amount: None,
                redirect_object_filter: None,
                recipient_object_filter: None,
            },
            // No target bound — the degenerate case.
            vec![],
            spell,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert_eq!(state.pending_damage_replacements[0].redirect_target, None);

        let ctx = deal_damage::DamageContext::from_source(&state, attacker).unwrap();
        let life_before = state.players[0].life;
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Player(PlayerId(0)),
            3,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state.players[0].life,
            life_before - 3,
            "with no recipient the redirection does nothing — the damage is NOT prevented"
        );
    }

    /// CR 614.7a: A source dealing 0 damage has no event to replace — the
    /// redirection does nothing and the shield is NOT consumed.
    #[test]
    fn redirect_oneshot_zero_damage_does_not_consume() {
        let mut state = GameState::new_two_player(42);
        let source = create_creature(&mut state, PlayerId(0), "Redirector");
        let victim = create_creature(&mut state, PlayerId(1), "Victim");

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: Some(TargetFilter::SelfRef),
                combat_scope: None,
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::Controller),
                redirect_amount: None,
                redirect_object_filter: None,
                recipient_object_filter: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let ctx = deal_damage::DamageContext::from_source(&state, source).unwrap();
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(victim),
            0,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(state.players[0].life, 20, "no damage means no redirection");
        assert!(
            !state.objects.get(&source).unwrap().replacement_definitions[0].is_consumed,
            "CR 614.7a: a 0-damage event must not spend the one-shot opportunity"
        );
    }

    /// CR 614.9 + CR 609.7b: an absent recipient leaves the original
    /// damage in place and the one-shot shield unused.
    #[test]
    fn redirect_oneshot_illegal_object_recipient_falls_through() {
        let mut state = GameState::new_two_player(42);
        let source = create_creature(&mut state, PlayerId(0), "Redirector");
        let victim = create_creature(&mut state, PlayerId(1), "Victim");
        let chosen = create_creature(&mut state, PlayerId(0), "Chosen Redirect Target");

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: Some(TargetFilter::SelfRef),
                combat_scope: None,
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::ChosenTarget),
                redirect_amount: None,
                redirect_object_filter: Some(TargetFilter::Typed(
                    crate::types::ability::TypedFilter::default()
                        .with_type(crate::types::ability::TypeFilter::Creature),
                )),
                recipient_object_filter: None,
            },
            vec![TargetRef::Object(chosen)],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        // The chosen object id is captured in redirect_target.
        assert_eq!(
            state.objects.get(&source).unwrap().replacement_definitions[0].redirect_target,
            Some(TargetFilter::SpecificObject { id: chosen })
        );

        // Move the chosen recipient off the battlefield → illegal.
        state.objects.get_mut(&chosen).unwrap().zone = Zone::Graveyard;

        let ctx = deal_damage::DamageContext::from_source(&state, source).unwrap();
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(victim),
            5,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state
                .objects
                .get(&victim)
                .unwrap()
                .damage_marked(Reader::Outside),
            5,
            "illegal recipient → damage stays on the original victim"
        );
        assert!(
            !state.objects.get(&source).unwrap().replacement_definitions[0].is_consumed,
            "a shield that replaced no damage is not used up"
        );
    }

    /// CR 201.5 + CR 400.7 + CR 614.9: two activations with a blink between
    /// resolutions both name the original source, even on another creature's shield.
    #[test]
    fn recipient_hosted_redirect_keeps_source_incarnation_across_resolution() {
        let mut state = GameState::new_two_player(42);
        let source = create_creature(&mut state, PlayerId(0), "Daughter of Autumn");
        let protected = create_creature(&mut state, PlayerId(0), "Protected");
        state.objects.get_mut(&protected).unwrap().color =
            vec![crate::types::mana::ManaColor::White];
        let attacker = create_creature(&mut state, PlayerId(1), "Attacker");
        let original = ObjectIncarnationRef::from_object(&state.objects[&source]);
        let parsed = crate::parser::parse_oracle_text(
            "{W}: The next 1 damage that would be dealt to target white creature this turn is dealt to Daughter of Autumn instead.",
            "Daughter of Autumn",
            &[],
            &["Creature".to_string()],
            &[],
        );
        let mut ability = crate::game::ability_utils::build_resolved_from_def_with_targets(
            &parsed.abilities[0],
            source,
            PlayerId(0),
            vec![TargetRef::Object(protected)],
        );
        ability.set_source_incarnation_recursive(Some(original.incarnation));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        state.objects.get_mut(&source).unwrap().bump_incarnation();
        resolve(&mut state, &ability, &mut events).unwrap();

        let shields = &state.objects[&protected].replacement_definitions;
        assert_eq!(shields.len(), 2);
        for shield in shields.as_slice() {
            assert!(matches!(
                shield.shield_kind,
                ShieldKind::Redirection {
                    recipient: DamageRedirectTarget::ChosenTarget,
                    ..
                }
            ));
            assert_eq!(
                shield.redirect_target,
                Some(TargetFilter::SpecificObject { id: source })
            );
            assert_eq!(shield.redirect_destination, Some(original));
        }
        let ctx = deal_damage::DamageContext::from_source(&state, attacker).unwrap();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(protected),
            2,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(state.objects[&protected].damage_marked(Reader::Outside), 2);
        assert_eq!(state.objects[&source].damage_marked(Reader::Outside), 0);
    }

    /// CR 614.9 + CR 609.7b: an illegal destination leaves both the
    /// original damage and the finite shield's capacity intact.
    #[test]
    fn amount_capped_redirection_illegal_recipient_keeps_original_damage() {
        let mut state = GameState::new_two_player(42);
        let en_kor = create_creature(&mut state, PlayerId(0), "Nomads en-Kor");
        let chosen = create_creature(&mut state, PlayerId(0), "Chosen Creature");
        let attacker = create_creature(&mut state, PlayerId(1), "Attacker");

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: None,
                combat_scope: None,
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::ChosenTarget),
                redirect_amount: Some(PreventionAmount::Next(1)),
                redirect_object_filter: Some(TargetFilter::Typed(
                    crate::types::ability::TypedFilter::creature(),
                )),
                recipient_object_filter: Some(TargetFilter::SelfRef),
            },
            vec![TargetRef::Object(chosen)],
            en_kor,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(crate::game::replacement::damage_may_split(&state));
        assert!(!crate::game::replacement::damage_may_require_allocation(
            &state
        ));
        state.objects.get_mut(&chosen).unwrap().zone = Zone::Graveyard;

        let ctx = deal_damage::DamageContext::from_source(&state, attacker).unwrap();
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(en_kor),
            3,
            false,
            &mut events,
        )
        .unwrap();

        assert_eq!(
            state
                .objects
                .get(&en_kor)
                .unwrap()
                .damage_marked(Reader::Outside),
            3,
            "illegal redirect target means no damage is redirected or lost"
        );
        let shield = &state.objects[&en_kor].replacement_definitions[0];
        assert!(!shield.is_consumed);
        assert!(matches!(
            shield.shield_kind,
            ShieldKind::Redirection {
                amount: PreventionAmount::Next(1),
                ..
            }
        ));
    }

    /// Discriminating contrast: a continuous static `damage_modification`
    /// (Furnace of Rath shape, `ShieldKind::None`) doubles *every* event and is
    /// never consumed — proving the one-shot tagging is what gates consumption.
    #[test]
    fn continuous_static_doubles_every_event_and_is_never_consumed() {
        use crate::types::replacements::ReplacementEvent;
        let mut state = GameState::new_two_player(42);
        let source = create_creature(&mut state, PlayerId(0), "Furnace of Rath");
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::DamageDone)
                    .damage_modification(DamageModification::Double)
                    .damage_source_filter(TargetFilter::SelfRef),
            );

        let ctx = deal_damage::DamageContext::from_source(&state, source).unwrap();
        for _ in 0..2 {
            let mut events = Vec::new();
            let r = deal_damage::apply_damage_to_target(
                &mut state,
                &ctx,
                TargetRef::Player(PlayerId(1)),
                2,
                false,
                &mut events,
            )
            .unwrap();
            assert!(
                matches!(r, deal_damage::DamageResult::Applied(4)),
                "continuous static must double every event"
            );
        }
        assert!(
            !state.objects.get(&source).unwrap().replacement_definitions[0].is_consumed,
            "continuous static (ShieldKind::None) must never be consumed"
        );
    }

    fn chosen_source_redirect_ability(host: ObjectId, controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                // "a source of your choice" → ChosenDamageSource.
                source_filter: Some(TargetFilter::ChosenDamageSource { filter: None }),
                combat_scope: None,
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::Controller),
                redirect_amount: None,
                redirect_object_filter: None,
                recipient_object_filter: None,
            },
            vec![],
            host,
            controller,
        )
    }

    /// CR 609.7a + CR 614.9 (Defect 2): An inline "a source of your choice"
    /// one-shot prompts the source choice when none is recorded, then on the
    /// continuation pass captures the chosen source into a DURABLE
    /// `SpecificObject` filter. The shield must then fire on the chosen source's
    /// damage and must NOT fire on a different source's damage — even though
    /// `last_chosen_damage_source` is cleared by the time damage is dealt.
    #[test]
    fn chosen_source_prompts_then_captures_durably_and_scopes_to_chosen_source() {
        use crate::types::game_state::{ChosenDamageSource, WaitingFor};
        let mut state = GameState::new_two_player(42);
        let host = create_creature(&mut state, PlayerId(0), "Beacon");
        let chosen_source = create_creature(&mut state, PlayerId(1), "Chosen Attacker");
        let other_source = create_creature(&mut state, PlayerId(1), "Other Attacker");

        // First pass: no source chosen yet → resolver prompts DamageSourceChoice
        // and stashes itself as a continuation.
        let ability = chosen_source_redirect_ability(host, PlayerId(0));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::DamageSourceChoice { options, .. } => {
                assert!(
                    options.contains(&chosen_source) && options.contains(&other_source),
                    "both candidate sources must be offered"
                );
            }
            other => panic!("expected DamageSourceChoice prompt, got {other:?}"),
        }
        assert!(
            state
                .objects
                .get(&host)
                .unwrap()
                .replacement_definitions
                .is_empty(),
            "no shield must be built until the source is chosen"
        );

        // Simulate the player's choice + the continuation drain: the handler sets
        // last_chosen_damage_source, then drains the stashed continuation (= this
        // resolver) while the choice is live, then clears it.
        state.last_chosen_damage_source = Some(ChosenDamageSource {
            source_id: chosen_source,
            source_incarnation: None,
            source_filter: TargetFilter::ChosenDamageSource { filter: None },
        });
        let frame = state
            .take_active_ability_continuation()
            .expect("fixture cannot consume a buried continuation")
            .expect("self-continuation stashed");
        let mut events = Vec::new();
        resolve(&mut state, &frame.pending.chain, &mut events).unwrap();
        state.last_chosen_damage_source = None; // mirror the handler clearing it.

        // The shield captured a DURABLE SpecificObject filter for the chosen source.
        let shield = &state.objects.get(&host).unwrap().replacement_definitions[0];
        assert_eq!(
            shield.damage_source_filter,
            Some(TargetFilter::SpecificObject { id: chosen_source }),
            "chosen source must be captured durably, not left as ChosenDamageSource"
        );

        // Damage from the CHOSEN source is redirected to the controller (PlayerId 0).
        let victim = create_creature(&mut state, PlayerId(0), "Victim");
        let ctx = deal_damage::DamageContext::from_source(&state, chosen_source).unwrap();
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(victim),
            3,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state
                .objects
                .get(&victim)
                .unwrap()
                .damage_marked(Reader::Outside),
            0,
            "chosen-source damage must be redirected away from the victim"
        );
        assert_eq!(
            state.players[0].life, 17,
            "controller takes the 3 redirected damage"
        );
    }

    /// CR 609.7b: A prior `ChooseDamageSource { You }` threads its candidate
    /// filter into the captured one-shot shield alongside the chosen object id.
    #[test]
    fn chosen_source_with_you_control_filter_threads_recheck() {
        use crate::types::ability::ControllerRef;
        use crate::types::game_state::ChosenDamageSource;

        let mut state = GameState::new_two_player(42);
        let source = create_creature(&mut state, PlayerId(0), "Chosen Source");
        let you_control = TargetFilter::Typed(
            crate::types::ability::TypedFilter::default().controller(ControllerRef::You),
        );
        state.last_chosen_damage_source = Some(ChosenDamageSource {
            source_id: source,
            source_incarnation: None,
            source_filter: you_control.clone(),
        });

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: Some(TargetFilter::ChosenDamageSource { filter: None }),
                combat_scope: None,
                target_filter: None,
                modification: Some(DamageModification::Double),
                redirect_to: None,
                redirect_amount: None,
                redirect_object_filter: None,
                recipient_object_filter: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        state.last_chosen_damage_source = None;

        assert_eq!(
            state.objects.get(&source).unwrap().replacement_definitions[0].damage_source_filter,
            Some(TargetFilter::And {
                filters: vec![TargetFilter::SpecificObject { id: source }, you_control],
            })
        );
    }

    /// CR 609.7a (Defect 2 negative): the chosen-source shield must NOT fire on a
    /// DIFFERENT source's damage.
    #[test]
    fn chosen_source_shield_ignores_other_sources() {
        use crate::types::game_state::ChosenDamageSource;
        let mut state = GameState::new_two_player(42);
        let host = create_creature(&mut state, PlayerId(0), "Beacon");
        let chosen_source = create_creature(&mut state, PlayerId(1), "Chosen Attacker");
        let other_source = create_creature(&mut state, PlayerId(1), "Other Attacker");
        let victim = create_creature(&mut state, PlayerId(0), "Victim");

        // Drive directly to the captured state (choice already made).
        state.last_chosen_damage_source = Some(ChosenDamageSource {
            source_id: chosen_source,
            source_incarnation: None,
            source_filter: TargetFilter::ChosenDamageSource { filter: None },
        });
        let ability = chosen_source_redirect_ability(host, PlayerId(0));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        state.last_chosen_damage_source = None;

        // Damage from the OTHER source is unaffected — victim takes it, controller safe.
        let ctx = deal_damage::DamageContext::from_source(&state, other_source).unwrap();
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(victim),
            3,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state
                .objects
                .get(&victim)
                .unwrap()
                .damage_marked(Reader::Outside),
            3,
            "non-chosen-source damage must NOT be redirected"
        );
        assert_eq!(state.players[0].life, 20, "controller must be untouched");
    }

    /// CR 115.1 + CR 614.9 (Defect 1): the "to target creature instead" redirect
    /// recipient is captured from `ability.targets` into the shield, and the
    /// redirect lands on that chosen creature. (Soltari Guerrillas.)
    #[test]
    fn redirect_to_target_creature_lands_on_chosen_creature() {
        let mut state = GameState::new_two_player(42);
        let host = create_creature(&mut state, PlayerId(0), "Soltari");
        let opponent_victim_player = PlayerId(1);
        let redirect_dest = create_creature(&mut state, PlayerId(0), "Chosen Redirect Creature");

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: Some(TargetFilter::SelfRef),
                combat_scope: Some(crate::types::ability::CombatDamageScope::CombatOnly),
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::ChosenTarget),
                redirect_amount: None,
                redirect_object_filter: Some(TargetFilter::Typed(
                    crate::types::ability::TypedFilter::default()
                        .with_type(crate::types::ability::TypeFilter::Creature),
                )),
                recipient_object_filter: None,
            },
            // The targeting layer selected the redirect creature.
            vec![TargetRef::Object(redirect_dest)],
            host,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        let shield = &state.objects.get(&host).unwrap().replacement_definitions[0];
        assert_eq!(
            shield.redirect_target,
            Some(TargetFilter::SpecificObject { id: redirect_dest }),
            "redirect recipient must be captured from ability.targets"
        );

        // Combat damage from the host to the opponent is redirected to the chosen creature.
        let ctx = deal_damage::DamageContext::from_source(&state, host).unwrap();
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Player(opponent_victim_player),
            3,
            true,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state.players[1].life, 20,
            "opponent must not take the redirected combat damage"
        );
        assert_eq!(
            state
                .objects
                .get(&redirect_dest)
                .unwrap()
                .damage_marked(Reader::Outside),
            3,
            "redirected combat damage must land on the chosen creature"
        );
    }

    /// CR 614.9 (U1): a `ChosenTarget` recipient declared as a PLAYER ("…is dealt
    /// to any target instead") is latched positionally as `SpecificPlayer`, and
    /// the next-N budget splits a larger event: 2 of 3 move to the chosen player,
    /// the leftover 1 stays on the original recipient. Reverting to the
    /// object-only read latches nothing and P0 takes all 3.
    #[test]
    fn redirect_to_chosen_player_latches_specific_player_and_splits_budget() {
        let mut state = GameState::new_two_player(42);
        let host = create_creature(&mut state, PlayerId(0), "Redirect Host");
        let damage_source = create_creature(&mut state, PlayerId(1), "Damage Source");

        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: None,
                combat_scope: None,
                target_filter: Some(DamageTargetFilter::Player {
                    player: DamageTargetPlayerScope::Controller,
                }),
                modification: None,
                redirect_to: Some(DamageRedirectTarget::ChosenTarget),
                redirect_amount: Some(PreventionAmount::Next(2)),
                redirect_object_filter: Some(TargetFilter::Any),
                recipient_object_filter: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            host,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        let shield = &state.objects.get(&host).unwrap().replacement_definitions[0];
        assert_eq!(
            shield.redirect_target,
            Some(TargetFilter::SpecificPlayer { id: PlayerId(1) }),
            "a player redirect recipient must be latched as SpecificPlayer"
        );

        let ctx = deal_damage::DamageContext::from_source(&state, damage_source).unwrap();
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Player(PlayerId(0)),
            3,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state.players[0].life, 19,
            "only the damage beyond the 2-point budget reaches the original recipient"
        );
        assert_eq!(
            state.players[1].life, 18,
            "2 damage is redirected to the chosen player"
        );
    }

    /// CR 609.7a (Defect 2, END-TO-END through `apply`): the inline source-choice
    /// round-trip works through the REAL engine — the resolver prompts, the
    /// player's `GameAction::ChooseDamageSource` drains the stashed continuation,
    /// and the shield is built durably. Not a hand-simulated handler.
    #[test]
    fn chosen_source_round_trip_through_apply() {
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;
        let mut state = GameState::new_two_player(42);
        let host = create_creature(&mut state, PlayerId(0), "Beacon");
        let chosen_source = create_creature(&mut state, PlayerId(1), "Chosen Attacker");
        // Put the controller at priority so `apply` accepts the choice response.
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        // Resolver prompts (this is what the activated ability's resolution does).
        let ability = chosen_source_redirect_ability(host, PlayerId(0));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::DamageSourceChoice { .. }
        ));

        // Drive the REAL engine: player chooses the source. `apply` runs the
        // DamageSourceChoice handler → sets last_chosen_damage_source → drains
        // the stashed continuation (= our resolver) → builds the durable shield.
        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::ChooseDamageSource {
                source: chosen_source,
            },
        )
        .unwrap();

        // last_chosen_damage_source must be cleared by the handler, yet the shield
        // captured the concrete source durably.
        assert!(
            state.last_chosen_damage_source.is_none(),
            "handler must clear the transient choice"
        );
        let shield = &state.objects.get(&host).unwrap().replacement_definitions[0];
        assert_eq!(
            shield.damage_source_filter,
            Some(TargetFilter::SpecificObject { id: chosen_source }),
            "shield must capture the chosen source durably after the real round-trip"
        );

        // And it actually redirects the chosen source's damage to the controller.
        let victim = create_creature(&mut state, PlayerId(0), "Victim");
        let ctx = deal_damage::DamageContext::from_source(&state, chosen_source).unwrap();
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(victim),
            3,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state
                .objects
                .get(&victim)
                .unwrap()
                .damage_marked(Reader::Outside),
            0
        );
        assert_eq!(state.players[0].life, 17);
    }

    /// CR 614.9 (Nit 1, END-TO-END): Jade Monolith's "would deal damage to
    /// target creature ... that source deals that damage to you instead" must
    /// host on the chosen creature and fire ONLY on damage to it — damage to a
    /// DIFFERENT creature is untouched. This is the rules-correctness contract
    /// the dropped recipient scope violated.
    #[test]
    fn jade_monolith_recipient_scope_fires_only_on_chosen_creature() {
        use crate::types::game_state::ChosenDamageSource;
        let mut state = GameState::new_two_player(42);
        let host = create_creature(&mut state, PlayerId(0), "Jade Monolith");
        let chosen_source = create_creature(&mut state, PlayerId(1), "Attacker");
        let protected = create_creature(&mut state, PlayerId(0), "Protected");
        let bystander = create_creature(&mut state, PlayerId(0), "Bystander");

        // Source already chosen (covered separately by the source-choice tests).
        state.last_chosen_damage_source = Some(ChosenDamageSource {
            source_id: chosen_source,
            source_incarnation: None,
            source_filter: TargetFilter::ChosenDamageSource { filter: None },
        });
        let ability = ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: Some(TargetFilter::ChosenDamageSource { filter: None }),
                combat_scope: None,
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::Controller),
                redirect_amount: None,
                redirect_object_filter: None,
                recipient_object_filter: Some(TargetFilter::Typed(
                    crate::types::ability::TypedFilter::default()
                        .with_type(crate::types::ability::TypeFilter::Creature),
                )),
            },
            // The targeting layer selected the protected creature.
            vec![TargetRef::Object(protected)],
            host,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        state.last_chosen_damage_source = None;

        // Shield must be hosted ON the protected creature, scoped via SelfRef —
        // NOT on Jade Monolith.
        assert!(
            state
                .objects
                .get(&host)
                .unwrap()
                .replacement_definitions
                .is_empty(),
            "shield must not host on Jade Monolith itself"
        );
        let shield = &state
            .objects
            .get(&protected)
            .unwrap()
            .replacement_definitions[0];
        assert_eq!(shield.valid_card, Some(TargetFilter::SelfRef));
        assert!(matches!(
            shield.shield_kind,
            ShieldKind::Redirection {
                recipient: DamageRedirectTarget::ChosenTarget,
                amount: PreventionAmount::All,
                lifetime: RedirectionLifetime::OneOpportunity
            }
        ));

        assert_eq!(
            shield.redirect_target,
            Some(TargetFilter::SpecificPlayer { id: PlayerId(0) })
        );

        let ctx = deal_damage::DamageContext::from_source(&state, chosen_source).unwrap();

        // Damage from the chosen source to the BYSTANDER is NOT redirected.
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(bystander),
            2,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state
                .objects
                .get(&bystander)
                .unwrap()
                .damage_marked(Reader::Outside),
            2,
            "damage to a non-targeted creature must NOT be redirected"
        );
        assert_eq!(
            state.players[0].life, 20,
            "controller untouched by bystander damage"
        );

        // Damage from the chosen source to the PROTECTED creature IS redirected
        // to the controller; the creature takes none.
        let mut events = Vec::new();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(protected),
            5,
            false,
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state
                .objects
                .get(&protected)
                .unwrap()
                .damage_marked(Reader::Outside),
            0,
            "damage to the targeted creature must be redirected away"
        );
        assert_eq!(
            state.players[0].life, 15,
            "controller takes the 5 redirected damage"
        );
    }

    /// A resolving instant carrying a declared `OriginalRecipient(Any)` role and a
    /// creature `RedirectRecipient` role: "the next 2 damage that would be dealt
    /// to [any target] this turn is dealt to target creature instead".
    fn any_recipient_redirect_ability(
        state: &mut GameState,
        targets: Vec<TargetRef>,
    ) -> ResolvedAbility {
        let spell = create_object(
            state,
            CardId(1),
            PlayerId(0),
            "Redirect Spell".to_string(),
            Zone::Stack,
        );
        ResolvedAbility::new(
            Effect::CreateDamageReplacement {
                redirect_lifetime: RedirectionLifetime::OneOpportunity,
                source_filter: None,
                combat_scope: None,
                target_filter: None,
                modification: None,
                redirect_to: Some(DamageRedirectTarget::ChosenTarget),
                redirect_amount: Some(PreventionAmount::Next(2)),
                redirect_object_filter: Some(TargetFilter::Typed(
                    crate::types::ability::TypedFilter::creature(),
                )),
                recipient_object_filter: Some(TargetFilter::Any),
            },
            targets,
            spell,
            PlayerId(0),
        )
    }

    /// CR 614.9 + CR 115.4 (`TargetRef::Player` original recipient): with targets
    /// `[Player(P1), Object(redirect creature)]` the shield floats, scoped to P1,
    /// and redirects ONLY damage dealt to P1. Damage to the other player and to
    /// the redirect creature itself is untouched.
    ///
    /// Revert guard: the object-only recipient read skipped the player, hosted the
    /// shield on the redirect creature with `valid_card: SelfRef`, and P1's damage
    /// was never redirected.
    #[test]
    fn player_original_recipient_redirects_only_that_players_damage() {
        let mut state = GameState::new_two_player(42);
        let redirect_dest = create_creature(&mut state, PlayerId(0), "Redirect Creature");
        let attacker = create_creature(&mut state, PlayerId(1), "Damage Source");
        let ability = any_recipient_redirect_ability(
            &mut state,
            vec![
                TargetRef::Player(PlayerId(1)),
                TargetRef::Object(redirect_dest),
            ],
        );
        assert_eq!(
            damage_replacement_target_role_legality(&state, &ability)
                .map(|legality| legality.all_required_roles_are_legal()),
            Some(true),
            "reach guard: both declared roles are legal at resolution"
        );
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        assert!(
            state.objects[&redirect_dest]
                .replacement_definitions
                .is_empty(),
            "the shield must not be hosted on the redirect recipient"
        );
        assert_eq!(state.pending_damage_replacements.len(), 1);
        let shield = &state.pending_damage_replacements[0];
        assert_eq!(
            shield.damage_target_filter,
            Some(DamageTargetFilter::Player {
                player: DamageTargetPlayerScope::Specific(PlayerId(1)),
            }),
            "CR 614.1a: the floating shield is scoped to the chosen player"
        );
        assert_eq!(shield.valid_card, None);
        assert_eq!(
            shield.redirect_target,
            Some(TargetFilter::SpecificObject { id: redirect_dest })
        );

        let ctx = deal_damage::DamageContext::from_source(&state, attacker).unwrap();

        // Negative: the OTHER player's damage is not redirected.
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Player(PlayerId(0)),
            3,
            false,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(state.players[0].life, 17);
        assert_eq!(
            state.objects[&redirect_dest].damage_marked(Reader::Outside),
            0
        );

        // Negative: damage to the redirect creature itself stays on it.
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(redirect_dest),
            1,
            false,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(
            state.objects[&redirect_dest].damage_marked(Reader::Outside),
            1
        );
        assert!(
            !state.pending_damage_replacements[0].is_consumed,
            "neither negative event may spend the one-shot"
        );

        // Positive: 2 of P1's 3 damage move to the creature; 1 stays on P1.
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Player(PlayerId(1)),
            3,
            false,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(
            state.players[1].life, 19,
            "CR 614.9: the chosen player's damage is redirected"
        );
        assert_eq!(
            state.objects[&redirect_dest].damage_marked(Reader::Outside),
            3
        );
    }

    /// CR 614.9 (`TargetRef::Object` original recipient): with targets
    /// `[Object(protected), Object(redirect creature)]` the shield stays hosted on
    /// the protected creature (`valid_card: SelfRef`), nothing floats, and only
    /// damage to the protected creature is redirected. Pins the object path the
    /// positional read must leave unchanged.
    #[test]
    fn object_original_recipient_stays_hosted_on_the_chosen_object() {
        let mut state = GameState::new_two_player(42);
        let protected = create_creature(&mut state, PlayerId(0), "Protected");
        let redirect_dest = create_creature(&mut state, PlayerId(0), "Redirect Creature");
        let bystander = create_creature(&mut state, PlayerId(0), "Bystander");
        let attacker = create_creature(&mut state, PlayerId(1), "Damage Source");
        let ability = any_recipient_redirect_ability(
            &mut state,
            vec![
                TargetRef::Object(protected),
                TargetRef::Object(redirect_dest),
            ],
        );
        resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        assert!(state.pending_damage_replacements.is_empty());
        assert!(state.objects[&redirect_dest]
            .replacement_definitions
            .is_empty());
        let shield = &state.objects[&protected].replacement_definitions[0];
        assert_eq!(shield.valid_card, Some(TargetFilter::SelfRef));
        assert_eq!(shield.damage_target_filter, None);
        assert_eq!(
            shield.redirect_target,
            Some(TargetFilter::SpecificObject { id: redirect_dest })
        );

        let ctx = deal_damage::DamageContext::from_source(&state, attacker).unwrap();
        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(bystander),
            2,
            false,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(state.objects[&bystander].damage_marked(Reader::Outside), 2);
        assert_eq!(
            state.objects[&redirect_dest].damage_marked(Reader::Outside),
            0
        );

        deal_damage::apply_damage_to_target(
            &mut state,
            &ctx,
            TargetRef::Object(protected),
            3,
            false,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(state.objects[&protected].damage_marked(Reader::Outside), 1);
        assert_eq!(
            state.objects[&redirect_dest].damage_marked(Reader::Outside),
            2
        );
    }
}
