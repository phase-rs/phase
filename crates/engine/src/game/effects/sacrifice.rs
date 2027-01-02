use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::quantity::resolve_quantity_with_targets;
use crate::types::ability::{
    ControllerRef, CostCategory, Effect, EffectError, EffectKind, EffectResolutionResult,
    FilterProp, QuantityExpr, ResolvedAbility, SacrificeCost, SacrificeRequirement, TargetFilter,
    TargetRef, ThisWayCause,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, PendingPlayerScopeSacrificeCompletion, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// Resolve the set of players whose permanents are eligible for a sacrifice
/// effect, derived from the target filter's `ControllerRef`.
///
/// CR 701.21a: A player can only sacrifice a permanent they control.
///
/// - `You` (or no controller clause): only the ability controller sacrifices
///   (the historical default).
/// - `Opponent`: each player other than the ability controller may be asked to
///   sacrifice. Per CR 701.21a, each affected player can only sacrifice their
///   own permanent; this resolver handles the single-opponent two-player case
///   by routing both filter scope and chooser to that opponent.
/// - `ScopedPlayer`: an event-context player such as the active player for
///   upkeep triggers.
/// - `TargetPlayer`: the first `TargetRef::Player` in `ability.targets` —
///   matches explicit "target player sacrifices" patterns.
fn resolve_sacrifice_scope(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
) -> Vec<PlayerId> {
    let scope = sacrifice_controller_scope(filter);
    match scope {
        None | Some(ControllerRef::You) => vec![ability.controller],
        Some(ControllerRef::ScopedPlayer) => {
            let scoped = trigger_event_scoped_player(state, ability);
            vec![scoped.unwrap_or(ability.controller)]
        }
        Some(ControllerRef::Opponent) => state
            .players
            .iter()
            .map(|p| p.id)
            .filter(|&id| id != ability.controller)
            .collect(),
        // CR 109.4: TargetOpponent reads identically to TargetPlayer.
        Some(ControllerRef::TargetPlayer | ControllerRef::TargetOpponent) => ability
            .targets
            .iter()
            .find_map(|t| match t {
                TargetRef::Player(pid) => Some(*pid),
                TargetRef::Object(_) => None,
            })
            .map(|pid| vec![pid])
            .unwrap_or_default(),
        // CR 608.2c + CR 608.2b: the declared player, no one once that target is illegal.
        Some(ControllerRef::DeclaredPlayer { group }) => {
            crate::game::targeting::resolve_live_declared_player(state, ability, group)
                .into_iter()
                .collect()
        }
        Some(ControllerRef::ParentTargetController) => {
            crate::game::targeting::resolve_effect_player_ref(
                state,
                ability,
                &TargetFilter::ParentTargetController,
            )
            .map(|pid| vec![pid])
            .unwrap_or_default()
        }
        // CR 120.1 + CR 109.4: Maarika, Brutal Gladiator — "that creature's
        // controller sacrifices a noncreature, nonland permanent". The
        // sacrificing player is the controller of the DAMAGED creature, which
        // the shared resolver reads off `DamageDealt.target` (with the CR 608.2h
        // LKI fallback, since excess damage has usually already killed it).
        Some(ControllerRef::EventTargetController) => {
            crate::game::targeting::resolve_effect_player_ref(
                state,
                ability,
                &TargetFilter::EventTargetController,
            )
            .map(|pid| vec![pid])
            .unwrap_or_default()
        }
        Some(ControllerRef::ParentTargetOwner) => {
            crate::game::targeting::resolve_effect_player_ref(
                state,
                ability,
                &TargetFilter::ParentTargetOwner,
            )
            .map(|pid| vec![pid])
            .unwrap_or_default()
        }
        // CR 508.5: the attacker's current defending player, including the one
        // it was attacking when it was removed from combat (Annihilator,
        // CR 702.86a); CR 508.7a: the player the triggering attack declared. No
        // referent means no sacrificing player.
        Some(ControllerRef::DefendingPlayer { reading }) => {
            crate::game::combat::ability_defending_player(state, ability, reading)
                .map(|pid| vec![pid])
                .unwrap_or_default()
        }
        // CR 613.1: Player persisted on the source via an "as ~ enters, choose
        // a player" replacement.
        Some(ControllerRef::SourceChosenPlayer) => {
            crate::game::game_object::source_chosen_player(state, ability.source_id)
                .map(|pid| vec![pid])
                .unwrap_or_default()
        }
        // CR 608.2c + CR 109.4: Player chosen by an earlier `Choose(Player)`
        // in this resolution.
        Some(ControllerRef::ChosenPlayer { index }) => ability
            .chosen_players
            .get(index as usize)
            .copied()
            .map(|pid| vec![pid])
            .unwrap_or_default(),
        // CR 603.2 + CR 109.4: The player identified by the triggering event.
        Some(ControllerRef::TriggeringPlayer) => state
            .current_trigger_event
            .as_ref()
            .and_then(|event| crate::game::targeting::extract_player_from_event(event, state))
            .map(|pid| vec![pid])
            .unwrap_or_default(),
        // CR 303.4b: The player an Aura is attached to.
        Some(ControllerRef::EnchantedPlayer) => crate::game::filter::controller_ref_player(
            state,
            ability.source_id,
            Some(ability.controller),
            Some(ability),
            // CR 303.4b: Resolve enchanted player as sacrifice scope.
            &ControllerRef::EnchantedPlayer,
        )
        .map(|pid| vec![pid])
        .unwrap_or_default(),
        // CR 102.1: the active player, read live.
        Some(ControllerRef::ActivePlayer) => vec![state.active_player],
        // CR 109.4 + CR 611.2: a snapshotted id names exactly one sacrificer.
        Some(ControllerRef::SpecificPlayer { id }) => vec![id],
    }
}

/// CR 115.1d + CR 608.2h: admit only the saved, announced-player producer of
/// an exact picker. Its fixed count is the one the prompt already advertised.
pub(in crate::game) fn direct_optional_sacrifice_is_admitted(
    state: &GameState,
    root: &ResolvedAbility,
) -> bool {
    let WaitingFor::EffectZoneChoice {
        player,
        count: advertised_count,
        source_id,
        effect_kind: EffectKind::Sacrifice,
        zone: Zone::Battlefield,
        up_to: false,
        is_cost_payment: false,
        performed_by: None,
        ..
    } = &state.waiting_for
    else {
        return false;
    };
    let Effect::Sacrifice { target, count, .. } = &root.effect else {
        return false;
    };
    let (TargetFilter::Typed(typed), Some(QuantityExpr::Fixed { value })) =
        (target, count.count_expr())
    else {
        return false;
    };
    let [TargetRef::Player(announced)] = root.targets.as_slice() else {
        return false;
    };
    if !root.optional
        || root.source_id != *source_id
        || *advertised_count == 0
        || usize::try_from(*value) != Ok(*advertised_count)
        || !matches!(
            typed.controller,
            Some(ControllerRef::TargetOpponent | ControllerRef::TargetPlayer)
        )
        || !typed
            .properties
            .iter()
            .all(|property| matches!(property, FilterProp::NonToken))
        || !sacrifice_filter_is_battlefield_population(target)
        || sacrifice_filter_names_bound_object(target)
        || !crate::game::ability_utils::node_has_stack_target_declaration(root)
        || *announced != *player
    {
        return false;
    }

    // The offer must read this announcement, not fall back to a controller or
    // an arbitrary opponent. The picker and the sacrifice resolver must agree.
    match root.optional_player.as_ref() {
        Some(TargetFilter::Player) => {}
        Some(TargetFilter::Opponent)
            if root
                .context
                .announcing_opponent
                .is_none_or(|seat| seat == *player)
                && crate::game::players::is_opponent(state, root.controller, *player) => {}
        _ => return false,
    }
    // CR 800.4f: a departed chooser still names the same payer; the
    // caller settles that cost as unpaid. A departed controller cannot resume.
    crate::game::players::is_alive(state, root.controller)
        && super::optional_prompt_player(state, root) == Some(*player)
        && resolve_sacrifice_scope(state, root, target).as_slice() == [*player]
}

fn sacrifice_controller_scope(filter: &TargetFilter) -> Option<ControllerRef> {
    crate::game::effects::target_filter_controller_scope(filter)
}

fn trigger_event_scoped_player(state: &GameState, ability: &ResolvedAbility) -> Option<PlayerId> {
    ability.scoped_player.or_else(|| {
        state
            .current_trigger_event
            .as_ref()
            .and_then(|event| crate::game::targeting::extract_player_from_event(event, state))
    })
}

/// CR 701.21a + CR 609.3: Whether a spell or ability controlled by
/// `cause_controller` can make `player` sacrifice `object_id`. The Master,
/// Multiplied class muzzles the controller's own triggered abilities for specific
/// permanents; the Sigarda, Host of Herons / Tajuru Preserver class stops an
/// opponent's spell or ability from making the protected player sacrifice ANY
/// permanent, regardless of which one. For an instruction that resumes without its
/// ability, so the resolving entry says whether the cause is a trigger; one that
/// has it asks [`can_sacrifice_for_ability`].
pub(crate) fn can_sacrifice_for_cause(
    state: &GameState,
    cause_controller: PlayerId,
    object_id: ObjectId,
    player: PlayerId,
) -> bool {
    !crate::game::static_abilities::triggered_cause_muzzles(
        state,
        cause_controller,
        None,
        object_id,
        player,
    ) && sacrifice_is_unbarred(state, cause_controller, object_id, player)
}

/// CR 701.21a + CR 609.3: the refusals that hold whatever kind of spell or
/// ability asks: the opponent-cause muzzle and the object's own bar.
fn sacrifice_is_unbarred(
    state: &GameState,
    cause_controller: PlayerId,
    object_id: ObjectId,
    player: PlayerId,
) -> bool {
    // CR 109.5 + CR 701.21a: actor-aware object bar — the same authority as
    // selection, cost guards and execution (`object_cant_be_sacrificed_by`).
    !opponent_cause_muzzles(state, cause_controller, player)
        && !crate::game::static_abilities::object_cant_be_sacrificed_by(state, player, object_id)
}

/// CR 701.21a + CR 609.3: whether `cause_controller`'s spells and abilities can't make
/// `player` sacrifice anything (Sigarda, Host of Herons).
fn opponent_cause_muzzles(state: &GameState, cause_controller: PlayerId, player: PlayerId) -> bool {
    crate::game::static_abilities::forced_action_muzzled(
        state,
        cause_controller,
        player,
        CostCategory::SacrificesPermanent,
    )
}

/// CR 701.21a + CR 608.2d: The permanents the sacrifice resolver may offer
/// `chooser` for `ability` under `filter`.
///
/// This is the single candidate pool: the resolver collects it to build its
/// `WaitingFor` options, and effect-eligibility probes (e.g. forage's Food
/// mode) use it to decide whether a sacrifice is possible at all, so a mode is
/// never offered when the resolver would reject every candidate.
pub(crate) fn sacrifice_candidates<'a>(
    state: &'a GameState,
    ability: &'a ResolvedAbility,
    filter: &'a TargetFilter,
    chooser: PlayerId,
) -> impl Iterator<Item = ObjectId> + 'a {
    // CR 107.3a + CR 601.2b: ability-context filter evaluation.
    let ctx = FilterContext::from_ability(ability);
    // CR 614.13a: restrict to objects present before the devourer co-entry
    // began ONLY for an as-enters Devour-shape sacrifice on `ability.source_id`.
    // General replacement sacrifices such as Land Equilibrium ("puts that land
    // onto the battlefield then sacrifices a land", CR 701.21a) must still see
    // the entering land itself even if another co-entrant captured a snapshot.
    let devour_snapshot =
        crate::game::engine_replacement::is_devour_sacrifice_for_ability(state, ability)
            .then(|| state.active_devour_eligible_snapshot())
            .flatten();
    state.battlefield.iter().copied().filter(move |id| {
        devour_snapshot.is_none_or(|snapshot| snapshot.contains(id))
            && state.objects.get(id).is_some_and(|obj| {
                obj.controller == chooser
                    && !obj.is_emblem
                    && matches_target_filter(state, *id, filter, &ctx)
                    // CR 608.2d: a resolving player can't choose an
                    // illegal option — a permanent its chooser is
                    // barred from sacrificing (Call for Aid's
                    // installer bar, an object-wide grant) or that
                    // this ability is barred from making them
                    // sacrifice is not a legal candidate. Offering it
                    // lets the chooser name it and evade a mandatory
                    // sacrifice while keeping a legal victim.
                    && can_sacrifice_for_ability(state, ability, *id, chooser)
            })
    })
}

/// CR 701.21a + CR 609.3: Whether `player` choosing `object_id` for `ability`'s
/// sacrifice would actually sacrifice it. Reads every refusal between the
/// resolver and `sacrifice_permanent`, so an offered option is one that can be
/// taken (Sigarda's ruling: "you can't take that option").
pub(crate) fn can_sacrifice_for_ability(
    state: &GameState,
    ability: &ResolvedAbility,
    object_id: ObjectId,
    player: PlayerId,
) -> bool {
    !trigger_cannot_take(state, ability, object_id, player)
        && sacrifice_is_unbarred(state, ability.cause_controller(), object_id, player)
}

/// CR 609.3: whether `ability` is a trigger that can't make `player` sacrifice
/// `object_id` (The Master, Multiplied).
fn trigger_cannot_take(
    state: &GameState,
    ability: &ResolvedAbility,
    object_id: ObjectId,
    player: PlayerId,
) -> bool {
    // CR 702.82a: devour is a static ability, so a creature a trigger puts onto the
    // battlefield still devours; that trigger isn't what causes the sacrifice.
    crate::game::static_abilities::triggered_cause_sacrifice_or_exile_muzzled(
        state, ability, object_id, player,
    ) && !crate::game::engine_replacement::is_devour_sacrifice_for_ability(state, ability)
}

/// CR 118.3 + CR 118.12 + CR 614.17b: what `payer` can sacrifice for a cost
/// `ability` asks for while it resolves.
pub(crate) fn resolution_cost_sacrifice_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
    payer: PlayerId,
    filter: &TargetFilter,
) -> Vec<ObjectId> {
    if opponent_cause_muzzles(state, ability.cause_controller(), payer) {
        return Vec::new();
    }
    // The pool already leaves out what `payer` can't sacrifice at all.
    let mut pool = crate::game::casting::find_eligible_sacrifice_targets(
        state,
        payer,
        ability.source_id,
        ability.context.granting_object,
        filter,
    );
    pool.retain(|id| !trigger_cannot_take(state, ability, *id, payer));
    pool
}

/// CR 614.17b: whether `payer` can't choose to pay `cost` because `ability` can't
/// make them sacrifice what the cost needs: nothing at all (Tamiyo, Collector of
/// Tales; Sigarda, Host of Herons), or too little of what they have (The Master,
/// Multiplied). Too few permanents with no such refusal is CR 118.3, not this.
pub(crate) fn resolution_cost_sacrifice_is_impossible(
    state: &GameState,
    ability: &ResolvedAbility,
    payer: PlayerId,
    cost: &SacrificeCost,
) -> bool {
    if opponent_cause_muzzles(state, ability.cause_controller(), payer) {
        return true;
    }
    // Not the casting candidates: a bar on paying to cast or activate (Angel of
    // Jubilation) says nothing about what this cost could take.
    let (refused, allowed): (Vec<_>, Vec<_>) = state
        .battlefield
        .iter()
        .copied()
        .filter(|&id| {
            crate::game::casting::is_sacrifice_cost_candidate(
                state,
                payer,
                ability.source_id,
                ability.context.granting_object,
                &cost.target,
                id,
            ) && !crate::game::static_abilities::object_cant_be_sacrificed_by(state, payer, id)
        })
        .partition(|id| trigger_cannot_take(state, ability, *id, payer));
    if refused.is_empty() {
        return false;
    }
    match &cost.requirement {
        SacrificeRequirement::ObjectCount { bounds } => allowed.len() < bounds.min_count(),
        SacrificeRequirement::Aggregate {
            stat,
            comparator,
            value,
        } => !crate::game::engine_payment_choices::sacrifice_pool_meets_aggregate_constraint(
            state,
            &allowed,
            *stat,
            *comparator,
            *value,
        ),
        // CR 107.1c: "any number" may be none.
        SacrificeRequirement::Variable => false,
        SacrificeRequirement::All => true,
    }
}

/// CR 608.2d + CR 701.21a: Whether a "you may sacrifice <filter>" option has no
/// legal permanent to sacrifice, so its up-front "you may" prompt must not open
/// and the instruction resolves as the no-op it would be anyway.
///
/// Mirrors [`resolve`]: the same tracked-set sentinel binding, the same
/// `ScopedPlayer` rebinding, and the same chooser derivation
/// ([`resolve_sacrifice_scope`], with `resolve`'s controller fallback), so the
/// pool judged here is exactly the resolver's candidate pool. Accepting an
/// illegal option would sacrifice nothing while the "When you do" rider still
/// fires (Cornered Crook with only a Treasure token Quark bars, CR 701.21a).
///
/// CR 608.2d: a mandatory exact count is also infeasible when the pool holds
/// FEWER permanents than the resolved count — "you may sacrifice three nonland
/// permanents" cannot be paid with a two-permanent partial sacrifice, so its
/// "If you do" reward must not follow (mirrors `discard.rs`'s
/// `optional_discard_is_infeasible`). The count is resolved exactly as
/// [`resolve`] resolves it (peel `UpTo`, clamp non-negative). An "up to N"
/// count or a count that resolves to zero keeps the pre-existing rule:
/// infeasible only when the pool is empty.
///
/// The candidate pool is consulted only for filters [`sacrifice_candidates`]
/// can enumerate correctly: classes of battlefield permanents (`Any`, `Typed`,
/// `SelfRef`) and a `SpecificObject` bound by a tracked-set / combat-damage
/// anaphor (CR 510.2), which the pool admits by identity.
///
/// CR 608.2d + CR 608.2k + CR 701.21a: every other filter is a REFERENT — one
/// object this resolution has already bound (the trigger event's source, an
/// inherited parent target, the cost-paid object, the granting object, an
/// attached host, …) rather than a class. `resolve` takes those through its
/// targeted path instead of the pool, so enumerating the battlefield under the
/// filter would match nothing; the gate therefore resolves them through
/// `crate::game::targeting::resolved_targets`, the shared referent authority,
/// and asks [`can_sacrifice_for_ability`] for the instructed sacrificer. When
/// that authority binds a live battlefield permanent under the sacrificer, the
/// option is impossible exactly when the sacrifice bar refuses it (Foot
/// Chopper under Quark, Humble Proprietor; Star Athlete's chosen permanent
/// under Quark). The gate never judges an object the resolver would not itself
/// bind: a bare `ParentTarget` (no chosen targets) resolves in `resolve`
/// through `affected_event_context_target`'s event-identity gate, which has no
/// source fallback, so when that gate binds nothing the resolver sacrifices
/// nothing and the option here fails open (Gorbag of Minas Morgul's
/// combat-damage `Sacrifice { ParentTarget }` under Assault Suit is still
/// offered; accepting it sacrifices nothing). Every other resolution — no
/// referent, a non-battlefield object, or a different controller than the
/// sacrificer — keeps the historical fail-open behavior: the resolver's own
/// guards own that shape (Ogre-Head Helm's attached-host referent resolves
/// live and stays sacrificeable).
pub(crate) fn optional_sacrifice_is_infeasible(
    state: &GameState,
    ability: &ResolvedAbility,
) -> bool {
    let Effect::Sacrifice { target, .. } = &ability.effect else {
        return false;
    };
    // CR 608.2c: bind the parser's "most recent set" sentinel exactly as
    // `resolve` does before deriving the eligible pool.
    let filter = crate::game::targeting::resolve_tracked_set_sentinel(state, target.clone());
    // Which object the filter names, apart from who sacrifices it.
    let object_ref = filter.parent_object_reference().unwrap_or(&filter);
    // CR 608.2b + CR 400.7: the two early completions in `resolve` that make the
    // effect a hard no-op — an authoritatively empty parent binding, and a
    // self-reference whose source has left and re-entered (a new object).
    if matches!(object_ref, TargetFilter::ParentTarget) && ability.has_authoritative_empty_binding()
    {
        return true;
    }
    if matches!(filter, TargetFilter::SelfRef) && !ability.self_ref_is_current(state) {
        return true;
    }
    // CR 400.7 + CR 603.7c: `resolve` returns before the pool when every pinned
    // object referent became a new object.
    if ability.pinned_object_targets_all_stale(state) {
        return true;
    }
    if !sacrifice_filter_is_battlefield_population(&filter) {
        // CR 608.2d + CR 608.2k: a bare `ParentTarget` (no chosen targets) is
        // not what `resolved_targets` would bind in `resolve`. `resolve` reads
        // it through `affected_event_context_target`'s event-identity gate,
        // which has no source fallback, so an ability with empty `targets` that
        // the event does not name sacrifices nothing (Gorbag of Minas Morgul's
        // combat-damage `Sacrifice { ParentTarget }`). Fail open rather than
        // judge an object — the trigger's own source — the resolver would never
        // itself bind. The selected-targets path below still judges a chosen
        // referent (Star Athlete).
        if matches!(object_ref, TargetFilter::ParentTarget) && ability.targets.is_empty() {
            return false;
        }
        // CR 608.2d + CR 608.2k + CR 701.21a: a referent names an object this
        // resolution has already bound. `resolve` sacrifices it directly
        // rather than consulting the pool, so the option is impossible exactly
        // when the bar stops the instructed sacrificer from sacrificing every
        // such object. CR 701.21a: `resolve` asks this chooser (its
        // `affected[0]`), falling back to the ability controller when no scope
        // resolves.
        let chooser = resolve_sacrifice_scope(state, ability, &filter)
            .first()
            .copied()
            .unwrap_or(ability.controller);
        // CR 608.2c: with chosen targets `resolve`'s targeted path sacrifices
        // THOSE objects, not a re-read of the event/parent referent; judge the
        // same list. `CostPaidObject` and the positional `ParentTargetSlot`
        // keep their own binding authorities (`resolved_targets` reads the
        // cost-paid ladder and the declared chain respectively).
        let referent_refs: Vec<TargetRef> = if !ability.targets.is_empty()
            && !matches!(
                object_ref,
                TargetFilter::CostPaidObject | TargetFilter::ParentTargetSlot { .. }
            ) {
            ability.live_object_targets(state)
        } else {
            crate::game::targeting::resolved_targets(ability, object_ref, state)
        };
        let referents: Vec<ObjectId> = referent_refs
            .into_iter()
            .filter_map(|target| match target {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            })
            .collect();
        if referents.is_empty() {
            return false;
        }
        let mut judged = Vec::with_capacity(referents.len());
        for id in referents {
            // CR 701.21a: only a permanent on the battlefield under the
            // sacrificer's control is that player's to sacrifice. A referent
            // outside that set keeps the pre-existing fail-open answer (the
            // resolver's authorization and staleness guards own it).
            let Some(obj) = state.objects.get(&id) else {
                return false;
            };
            if obj.zone != Zone::Battlefield || obj.controller != chooser {
                return false;
            }
            judged.push(id);
        }
        return judged
            .iter()
            .all(|&id| !can_sacrifice_for_ability(state, ability, id, chooser));
    }
    // CR 115.1: `resolve` takes its targeted path whenever the chain still
    // carries a live object target on the battlefield; that path sacrifices the
    // inherited object directly and never consults the pool. `SelfRef` is the
    // exception: `resolve` always reads the pool for it. No printed optional
    // "sacrifice this" follows a clause with such a target.
    for target in ability.live_object_targets(state) {
        let TargetRef::Object(id) = target else {
            continue;
        };
        if state
            .objects
            .get(&id)
            .is_some_and(|obj| obj.zone == Zone::Battlefield)
        {
            return false;
        }
    }
    // CR 608.2c: the resolver rebinds a `ScopedPlayer` sacrifice to the player
    // named by the triggering event before deriving the chooser.
    let scoped_ability;
    let ability = if matches!(
        sacrifice_controller_scope(&filter),
        Some(ControllerRef::ScopedPlayer)
    ) {
        if let Some(player) = trigger_event_scoped_player(state, ability) {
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
    // CR 701.21a: `resolve` asks exactly this chooser (its `affected[0]`),
    // falling back to the ability controller when no scope resolves.
    let chooser = resolve_sacrifice_scope(state, ability, &filter)
        .first()
        .copied()
        .unwrap_or(ability.controller);
    // CR 608.2d: resolve the required count exactly as [`resolve`]
    // does before judging the pool, so an exact "sacrifice N" is infeasible
    // when N legal candidates do not exist. `EntireReferent` (no count) keeps
    // the pre-existing empty-pool rule.
    let Effect::Sacrifice { count, .. } = &ability.effect else {
        return false;
    };
    let required = count.count_expr().map(|expression| {
        let (count_expr, up_to) = expression.peel_up_to();
        (
            resolve_quantity_with_targets(state, count_expr, ability).max(0) as usize,
            up_to,
        )
    });
    // CR 608.2d: an exact instruction can only be carried out in full, so a
    // short pool makes the option impossible. An "up to N" count or a count
    // that resolves to zero keeps the pre-existing rule: infeasible only when
    // the pool is empty.
    let (bound, exact) = match required {
        Some((count, false)) if count > 0 => (count, true),
        _ => (1, false),
    };
    let available = sacrifice_candidates(state, ability, &filter, chooser)
        .take(bound)
        .count();
    if exact {
        available < bound
    } else {
        available == 0
    }
}

/// CR 608.2d: True when a pool built by [`sacrifice_candidates`] is the right
/// answer for `filter`, so an empty pool means "no legal sacrifice" rather than
/// an enumeration mismatch. Every leg of a conjunction/disjunction must
/// qualify, and a `Not` inherits its operand's shape. This is the
/// pool-enumerability axis; [`sacrifice_filter_names_bound_object`] answers the
/// distinct referent-vs-class question.
///
/// * `Any` / `SelfRef` / `Typed` name a class of battlefield permanents.
/// * `SpecificObject` names one already-bound object. [`sacrifice_candidates`]
///   still walks the live battlefield and admits that object by identity, plus
///   the chooser's control and [`can_sacrifice_for_ability`], which is exactly
///   the pool `resolve` consults for the tracked-set / combat-damage anaphor
///   CR 510.2 feeds it (Descendants' Fury's "one of them" binds to a
///   `SpecificObject`, or an `Or` of them, from the damage event's source set).
///   A bound object its chooser is barred from sacrificing must therefore read
///   as infeasible instead of offering a dead option.
///
/// Other referents (`TriggeringSource`, `ParentTarget`, `CostPaidObject`, …)
/// stay `false`: `resolve` handles them through its targeted path, and a pool
/// built for them matches nothing, so treating the empty pool as infeasible
/// would suppress a sacrifice the resolver would perform (Ogre-Head Helm).
/// The optional-offer gate judges those referents separately through
/// [`crate::game::targeting::resolved_targets`] instead of widening this
/// pool-enumerability predicate, and fails open on the one referent that
/// authority binds differently from `resolve` (an untargeted `ParentTarget`).
pub(crate) fn sacrifice_filter_is_battlefield_population(filter: &TargetFilter) -> bool {
    sacrifice_filter_shape(filter).population
}

/// CR 608.2d + CR 701.21a: True when `filter` names an already-bound object — a
/// referent whose refusal means the "sacrifice it" instruction did not happen —
/// rather than a class of battlefield permanents.
///
/// This is the REFERENT axis and is deliberately NOT the same question as
/// [`sacrifice_filter_is_battlefield_population`]: a `SpecificObject` is both
/// pool-enumerable (the candidate pool admits it by identity) and a bound
/// referent, so the `WhenYouDo` refusal gate must still read it as one named
/// object. `Or`/`And` name a referent when ANY leg does (the inverse of the
/// population predicate's all-legs rule); `Not` inherits its operand's shape.
/// Every other referent filter names a bound object; `Any`/`SelfRef`/`Typed`
/// are classes.
pub(crate) fn sacrifice_filter_names_bound_object(filter: &TargetFilter) -> bool {
    sacrifice_filter_shape(filter).referent
}

/// The two answers the sacrifice-shape predicates ask about one filter,
/// computed in a single exhaustive match.
///
/// [`sacrifice_filter_is_battlefield_population`] asks the CR 608.2d
/// pool-enumerability question; [`sacrifice_filter_names_bound_object`] asks
/// the distinct referent-vs-class question. They are not complements:
/// `SpecificObject` is both pool-enumerable (the candidate pool admits it by
/// identity) and a named referent, while `Any`/`SelfRef`/`Typed` are classes
/// only and every other filter is a referent only. `Or`/`And` combine their
/// legs with each predicate's own rule (all-legs for population, any-legs for
/// referents) and `Not` inherits its operand's answer, so the classifier
/// recurses here rather than in either predicate. An empty `Or`/`And` keeps
/// the vacuous answers the previous predicates produced (`true` population,
/// `false` referent).
///
/// Exhaustive on purpose: a new `TargetFilter` variant must be classified here
/// before either predicate compiles. No wildcard fallback over the known enum.
#[derive(Clone, Copy)]
struct SacrificeFilterShape {
    /// Answer for [`sacrifice_filter_is_battlefield_population`].
    population: bool,
    /// Answer for [`sacrifice_filter_names_bound_object`].
    referent: bool,
}

impl SacrificeFilterShape {
    /// A class of battlefield permanents; not a bound referent.
    const POPULATION_ONLY: Self = Self {
        population: true,
        referent: false,
    };
    /// A bound referent; not a pool-enumerable battlefield class.
    const REFERENT_ONLY: Self = Self {
        population: false,
        referent: true,
    };
    /// Both axes: `SpecificObject` is admitted by identity AND names one object.
    const BOTH: Self = Self {
        population: true,
        referent: true,
    };
}

fn sacrifice_filter_shape(filter: &TargetFilter) -> SacrificeFilterShape {
    match filter {
        // A class of battlefield permanents.
        TargetFilter::Any | TargetFilter::SelfRef | TargetFilter::Typed(_) => {
            SacrificeFilterShape::POPULATION_ONLY
        }
        // CR 608.2d: one already-bound object, admitted by identity from the
        // candidate pool — the only filter that is BOTH on these axes.
        TargetFilter::SpecificObject { .. } => SacrificeFilterShape::BOTH,
        // All-legs for population, any-legs for referents. The two passes
        // mirror each predicate's original recombination rule exactly; an
        // empty `Or`/`And` stays vacuously `true` for population and `false`
        // for referents.
        TargetFilter::Or { filters } | TargetFilter::And { filters } => SacrificeFilterShape {
            population: filters
                .iter()
                .all(|leg| sacrifice_filter_shape(leg).population),
            referent: filters
                .iter()
                .any(|leg| sacrifice_filter_shape(leg).referent),
        },
        // `Not` inherits its operand's answer on both axes (CR 608.2d).
        TargetFilter::Not { filter } => sacrifice_filter_shape(filter),
        // Every other filter is a bound referent — an event/context anaphor, a
        // player reference, a tracked set, or a named object — never a class
        // of battlefield permanents. Same answer the previous wildcards gave.
        TargetFilter::None
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::Opponent
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::CastingSpell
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
        | TargetFilter::TrackedSetFiltered { .. }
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
        | TargetFilter::AllPlayers => SacrificeFilterShape::REFERENT_ONLY,
    }
}

/// CR 701.21a: To sacrifice a permanent, its controller moves it to its owner's graveyard.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<Option<EffectResolutionResult>, EffectError> {
    resolve_with_occurrence(state, ability, events, &mut None)
}

pub(super) fn resolve_with_occurrence(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
    occurrence: &mut Option<super::SacrificeOccurrence>,
) -> Result<Option<EffectResolutionResult>, EffectError> {
    let completed_result = |count| {
        Some(EffectResolutionResult {
            cause: ThisWayCause::Sacrificed,
            count,
        })
    };
    // CR 609.3: Resolve the dynamic sacrifice count through
    // `resolve_quantity_with_targets` before attempting the sacrifice so
    // mandatory effects can do as much as possible against the rebound
    // controller. Unlike the optional "you may sacrifice N" gate
    // ([`optional_sacrifice_is_infeasible`], CR 608.2d), a MANDATORY sacrifice
    // is not all-or-nothing: a short pool still sacrifices as many eligible
    // permanents as it can (CR 609.3). A missing Sacrifice effect falls back to
    // 1 so the compatibility branch below preserves existing behavior.
    // Peel `UpTo` from the count expression to derive the upper-bound
    // expression and the may-pick-fewer flag. Plain
    // `QuantityExpr` (Fixed/Ref/DivideRounded/...) means a mandatory count;
    // wrapped in `UpTo` means the player may select 0..=count.
    let default_count = QuantityExpr::Fixed { value: 1 };
    let (raw_filter, selection, min_count) = if let Effect::Sacrifice {
        target,
        count,
        min_count,
    } = &ability.effect
    {
        (target, count.count_expr(), *min_count)
    } else {
        (&TargetFilter::Any, Some(&default_count), 0)
    };
    // CR 608.2c + CR 510.2: Bind the parser's `TrackedSetId(0)` "most recent set"
    // sentinel to a concrete filter before deriving the eligible pool. This is
    // the same filter-level authority every other tracked-set consumer
    // (`change_zone`, `shuffle`, `token_copy`, …) routes through, and it is the
    // ONLY one that carries the combat-damage rung: for a "you may sacrifice one
    // of them" trigger seeded from a `CombatDamageDealtToPlayer` event (e.g.
    // Descendants' Fury), the eligible creatures live in the event's
    // `source_amounts`, reachable only via `current_combat_damage_source_filter`.
    // `matches_target_filter`'s id-level ladder (`resolve_tracked_set_id`) never
    // reaches that rung, so matching the raw sentinel directly would leave the
    // pool empty and silently sacrifice nothing. Non-sentinel filters (SelfRef,
    // Any, controller-scoped) pass through unchanged.
    let resolved_filter =
        crate::game::targeting::resolve_tracked_set_sentinel(state, raw_filter.clone());
    let filter = &resolved_filter;
    // CR 608.2c: `object_ref` answers which object, `filter` answers who (the
    // actor leg of a conjoined parent reference).
    let object_ref = filter.parent_object_reference().unwrap_or(filter);
    // CR 608.2b: an unavailable announcement names no permanent. Complete
    // here so neither event/host fallback nor untargeted selection can refill it.
    if matches!(object_ref, TargetFilter::ParentTarget) && ability.has_authoritative_empty_binding()
    {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(completed_result(0));
    }
    // CR 400.7: A self-referential sacrifice ("sacrifice this creature") does
    // nothing if the source has left and re-entered the battlefield (blink/
    // flicker) since this ability fired — the re-entered permanent is a new
    // object. Sacrifice is non-targeted and resolves `SelfRef` through a
    // resolution-time pool filter rather than the `resolved_targets` chokepoint,
    // so the self-reference epoch guard must be applied here explicitly.
    if matches!(filter, TargetFilter::SelfRef) && !ability.self_ref_is_current(state) {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(completed_result(0));
    }
    let scoped_ability;
    let ability = if matches!(
        sacrifice_controller_scope(filter),
        Some(ControllerRef::ScopedPlayer)
    ) {
        if let Some(player) = trigger_event_scoped_player(state, ability) {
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
    let counted = selection.map(|expression| {
        let (count_expr, up_to) = expression.peel_up_to();
        let count = resolve_quantity_with_targets(state, count_expr, ability).max(0) as usize;
        (count, up_to)
    });

    // CR 400.7 + CR 603.7c: a delayed sacrifice whose pinned referent became a
    // new object affects nothing. Return before the empty-pool fallback below,
    // which resolves a player scope and would make the controller sacrifice a
    // DIFFERENT permanent (`resolve_sacrifice_scope`, CR 701.21a: "To sacrifice
    // a permanent, its controller moves it from the battlefield directly to its
    // owner's graveyard"). The surrounding sacrifice annotations use the
    // verified CR 701.21a rule; CR 701.17 is mill.
    //
    // Emits EffectResolved first, matching the shipped CR 400.7 SelfRef guard
    // above, which this guard is the direct extension of.
    if ability.pinned_object_targets_all_stale(state) {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(completed_result(0));
    }

    // CR 608.2k: `CostPaidObject` ("the sacrificed/exiled creature") is an
    // untargeted back-reference naming ONE specific object -- the one this
    // ability's own cost or an earlier instruction in this same resolution
    // referred to. It is NOT a chosen target, so it must not be resolved by
    // the generic inheritance path below: `effect_object_targets`' catch-all
    // `_ =>` arm returns EVERY object in the inherited target list for any
    // filter other than `SpecificObject` / `ParentTargetSlot`, and
    // `can_inherit_parent_targets` (effects/mod.rs) does not exclude this
    // filter. A stack-timed `Sacrifice { target: CostPaidObject }`
    // sub-ability therefore inherited the parent's live object targets and
    // sacrificed an unrelated permanent.
    //
    // Resolve through `crate::game::targeting::resolved_targets`, the single
    // documented authority for this filter (the `cost_paid_object` ->
    // `effect_context_object` ladder), shared with the identity arm in
    // `game/filter.rs` and the `ObjectScope::CostPaidObject` arm in
    // `game/quantity.rs`. Calling that chokepoint instead of re-reading the
    // two fields keeps a single authority for the binding.
    //
    // CR 400.7: the incarnation check lives in that chokepoint, not here.
    // `resolved_targets` resolves each ladder rung through
    // `CostPaidObjectSnapshot::live_object_id`, which compares the epoch
    // captured at binding time against the live object, so a referent that
    // left and returned under the same storage id yields nothing. Do NOT add
    // a local staleness guard here: `ResolvedAbility::target_pin_is_current`
    // in particular fails OPEN when no ordinary target pin was recorded, and
    // a `CostPaidObject` referent never has one, so it passed for free and
    // validated nothing (#8265 review; fixed upstream by #8277/#8278).
    //
    // CR 701.21a: "A player can't sacrifice something that isn't a permanent."
    // If the referent is absent (never bound) or has departed the battlefield
    // (including a same-id return, which CR 400.7 makes a new object), this
    // effect is a HARD no-op. It must NOT fall through to the untargeted
    // battlefield pool below, which resolves a player scope and would make the
    // controller sacrifice a DIFFERENT permanent they control. Mirrors the
    // `stale_parent_target_slot` early return further down, including its
    // `EffectResolved` emission.
    let cost_paid_referent = if matches!(filter, TargetFilter::CostPaidObject) {
        let referent = crate::game::targeting::resolved_targets(ability, filter, state)
            .into_iter()
            .find_map(|target| match target {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            })
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.zone == Zone::Battlefield)
            });
        let Some(referent) = referent else {
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        };
        Some(referent)
    } else {
        None
    };

    let live_targets = ability.live_object_targets(state);
    let mut targeted_objects = if selection.is_none() {
        // CR 603.7c + CR 701.21a: LastCreated uses the installed snapshot.
        // A tracked set uses the membership named by the bound filter.
        let mut members = match filter {
            TargetFilter::LastCreated => super::effect_object_targets(filter, &live_targets),
            TargetFilter::TrackedSet { id } => state
                .tracked_object_sets
                .get(id)
                .cloned()
                .unwrap_or_default(),
            TargetFilter::TrackedSetFiltered { .. } => {
                crate::game::targeting::resolved_object_ids_for_filter(state, ability, filter)
            }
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
            | TargetFilter::AllPlayers => Vec::new(),
        };
        // CR 702.26b: Phased-out members are treated as though they don't exist.
        members.retain(|id| crate::game::targeting::is_phased_in_battlefield_permanent(state, *id));
        members
    } else if let Some(referent) = cost_paid_referent {
        // CR 608.2k: the resolved back-reference IS the whole subject set;
        // never widen it with inherited targets.
        vec![referent]
    } else if matches!(
        sacrifice_controller_scope(filter),
        Some(ControllerRef::ParentTargetController)
    ) && filter.parent_object_reference().is_none()
    {
        // A pool that player chooses from, not one bound object.
        Vec::new()
    } else if matches!(filter, TargetFilter::SelfRef) {
        // CR 700.7 + CR 608.2c: "sacrifice this" names the source. Any object target
        // here came from an earlier instruction. The pool below finds the source.
        Vec::new()
    } else if ability.targets.is_empty()
        && (crate::game::targeting::is_pure_event_context_filter(object_ref)
            || matches!(
                object_ref,
                TargetFilter::ParentTarget | TargetFilter::AttachedTo
            ))
    {
        // CR 603.2 + CR 608.2k: An untargeted object anaphor on a triggered ability
        // (e.g. Slow Motion's "that player sacrifices that creature") names an object
        // carried by event context or attached host, not a target the controller chose,
        // so `ability.targets` is empty. Resolve through the event-referent identity gate
        // (CR 400.7) without falling back to `source_id` for unresolved ParentTarget.
        crate::game::targeting::affected_event_context_target(state, ability, object_ref)
            .into_iter()
            .filter_map(|t| match t {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            })
            .collect()
    } else {
        // CR 400.7 + CR 603.7c: `effect_object_targets` indexes ParentTargetSlot
        // by DECLARED position, so a pin-filtered slice would renumber every
        // later slot. Pass the raw list for that filter shape.
        let pool: &[TargetRef] = if matches!(object_ref, TargetFilter::ParentTargetSlot { .. }) {
            &ability.targets
        } else {
            &live_targets
        };
        crate::game::effects::effect_object_targets(object_ref, pool)
    };

    // CR 400.7 + CR 603.7c: preserve declared slot numbering while rejecting
    // the individual stale referent after indexing. Falling through to the
    // untargeted sacrifice path would make a controller sacrifice a different
    // permanent, so this exact stale-slot shape resolves as a no-op instead.
    let stale_parent_target_slot = matches!(object_ref, TargetFilter::ParentTargetSlot { .. })
        && targeted_objects
            .iter()
            .any(|id| !ability.target_pin_is_current(*id, state));
    targeted_objects.retain(|id| ability.target_pin_is_current(*id, state));
    if stale_parent_target_slot {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(completed_result(0));
    }

    // CR 701.21a: "To sacrifice a permanent, its controller moves it from the
    // battlefield directly to its owner's graveyard." Sacrifice is
    // unconditionally battlefield-only — this module never inspects `InZone`,
    // because no zone other than the battlefield can host a sacrifice.
    //
    // CR 115.1: an effect's targets are only those its own filter declares.
    // A non-anaphoric sacrifice filter (Victimize's `Sacrifice a creature`,
    // whose filter carries no controller clause) inherits the PARENT
    // instruction's object targets — for Victimize, two creature cards in a
    // GRAVEYARD. Those cards are not targets of the sacrifice and are not on
    // the battlefield, yet their presence makes `targeted_objects` non-empty,
    // which suppresses the untargeted-pool branch below while the targeted
    // loop then skips every one of them on its `zone != Battlefield` guard.
    // The result is a silently vacuous sacrifice (#7898).
    //
    // Safety: because sacrifice is battlefield-only, this retain can only drop
    // objects the targeted loop below would have skipped anyway. Its sole
    // behavioral effect is letting a fully-emptied set fall through to the
    // untargeted pool, which is exactly what the `triggers.rs` Sacrifice
    // carve-out intends.
    //
    // Anaphoric shapes are excluded deliberately: `ParentTarget` /
    // `ParentTargetSlot` are explicit back-references (Animate Dead's "that
    // creature's controller sacrifices it") carrying bespoke downstream
    // handling — the stale-slot no-op directly above, and the controller
    // exemption further below that lets the OBJECT'S OWN controller do the
    // sacrificing. Routing an emptied anaphoric set into the untargeted pool
    // would instead make the ABILITY'S controller sacrifice an arbitrary
    // creature of their own, which CR 701.21a does not sanction.
    //
    // `CostPaidObject` is excluded for the same reason, and its exclusion is
    // structural rather than incidental. It is the CR 608.2k back-reference to
    // the one object this ability's cost or an earlier instruction named, and
    // it is now bound ABOVE by the `resolved_targets` chokepoint, which already
    // proved the referent is on the battlefield or took the hard-no-op early
    // return. Letting it reach this retain could therefore only ever empty a
    // set that the guard above guarantees is non-empty; if that invariant were
    // ever broken, the emptied set would fall into the untargeted pool below
    // and make the controller sacrifice an arbitrary permanent of their own,
    // which CR 701.21a does not sanction for a named referent. Excluding it
    // makes that fallthrough unreachable by construction instead of by
    // argument.
    if !matches!(
        object_ref,
        TargetFilter::ParentTarget
            | TargetFilter::ParentTargetSlot { .. }
            | TargetFilter::CostPaidObject
    ) {
        targeted_objects.retain(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| obj.zone == Zone::Battlefield)
        });
    }

    let mut finish = |outcome| match outcome {
        super::PlayerScopeSacrificePerformOutcome::Completed {
            sacrificed_count,
            occurrence: completed,
            ..
        } => {
            *occurrence = completed;
            completed_result(sacrificed_count)
        }
        super::PlayerScopeSacrificePerformOutcome::PausedForReplacement => None,
    };

    if let Some((count, up_to)) = counted.filter(|_| targeted_objects.is_empty()) {
        // CR 701.21a: Derive the player(s) whose permanents are in scope from
        // the target filter's ControllerRef. Defaults to `[ability.controller]`
        // when no controller clause is present (historical "you sacrifice"
        // default). For `Opponent` / `TargetPlayer`, each affected player is
        // both the filter scope and the chooser.
        let scoped_players = resolve_sacrifice_scope(state, ability, filter);
        // Fall back to the ability controller when no scope resolves (e.g.
        // TargetPlayer with no target selected). Preserves the prior behavior
        // for edge cases.
        let affected = if scoped_players.is_empty() {
            vec![ability.controller]
        } else {
            scoped_players
        };

        // Single-chooser case: one scoped player picks from their pool. Handles
        // 2-player "an opponent sacrifices" and all "target player sacrifices"
        // patterns. Multi-opponent multiplayer sacrifice is deferred to a
        // queued WaitingFor infrastructure.
        let chooser = affected[0];
        let eligible: Vec<ObjectId> =
            sacrifice_candidates(state, ability, filter, chooser).collect();

        if count == 0 {
            // CR 107.3a: A dynamic count that resolves to zero is a legal
            // no-op (e.g. "sacrifice half the permanents they control" when
            // the player controls none). Emit and exit without failing.
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        if eligible.is_empty() {
            if !up_to {
                state.cost_payment_failed_flag = true;
            }
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(completed_result(0));
        }

        // CR 701.21a + CR 609.3: When the resolved count is at least the
        // eligible pool and the sacrifice is mandatory, sacrifice every
        // eligible permanent — the effect does as much as possible. Fast-path
        // this rather than round-tripping through EffectZoneChoice.
        if !up_to && eligible.len() <= count {
            let completion = PendingPlayerScopeSacrificeCompletion {
                effect_kind: Some(EffectKind::from(&ability.effect)),
                // CR 608.2c: A replacement pause may stash a Demonstrative /
                // CostPaidObject rider before this auto-path completes; keep the
                // same continuation stamp the EffectZoneChoice path uses.
                publish_tracked_set: state.active_ability_continuation().is_some(),
                propagate_parent_context: state.active_ability_continuation().is_some(),
                ..Default::default()
            };
            let outcome = super::perform_player_scope_sacrifices(
                state,
                ability,
                vec![(chooser, eligible)],
                Some(completion),
                events,
            )?;
            return Ok(finish(outcome));
        }

        // CR 701.21a: "Sacrifice N permanents" — the affected player picks
        // which `count` permanents out of the eligible pool. Clamped to pool
        // size for safety; the branch above handles the mandatory-all case.
        let choice_count = count.min(eligible.len());
        state.set_waiting_for(WaitingFor::EffectZoneChoice {
            prior_choices: Default::default(),
            performed_by: None,
            player: chooser,
            cards: eligible,
            count: choice_count,
            min_count: min_count.min(choice_count),
            up_to,
            source_id: ability.source_id,
            effect_kind: EffectKind::Sacrifice,
            zone: Zone::Battlefield,
            destination: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enter_transformed: false,
            enters_under_player: None,
            enters_attacking: false,
            owner_library: false,
            track_exiled_by_source: false,
            face_down_in_exile: crate::types::ability::ExileConcealment::Public,
            // CR 708.2a: sacrifice selection is not a face-down entry.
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

        // EffectResolved is emitted by the EffectZoneChoice handler after the player chooses
        // (matching the DiscardChoice pattern — single authority for the event).
        return Ok(None);
    }

    let mut selections = Vec::new();
    // CR 701.21a + CR 608.2d: a referent this ability is barred from making its
    // controller sacrifice is an impossible option. Track that exact refusal so
    // an empty result can suppress the "If you do" rider (e.g. a "you may
    // sacrifice it" referent such as an animated Treasure wearing Foot Chopper,
    // which Quark bars) instead of letting it read as a performed sacrifice.
    // Any other skip reason keeps its own semantics.
    let mut refused_by_sacrifice_bar = false;
    for obj_id in targeted_objects {
        // CR 609.3 / CR 608.2b + CR 111.7: a member of this set that no longer
        // exists is a normal outcome, not an error. Which rule says so depends
        // on the caller, and this resolver serves both: for a snapshotted,
        // non-targeted set the effect "does only as much as possible"
        // (CR 609.3), while for a genuinely targeted sacrifice the vanished
        // object is simply an illegal target (CR 608.2b). Either way a token
        // that left the battlefield has ceased to exist (CR 111.7), so a
        // delayed "sacrifice them" whose set lost a member must still sacrifice
        // the survivors. Erroring here aborted the WHOLE effect on the first
        // missing id, which is how a Mobilize pair that traded one Warrior in
        // combat left the other on the battlefield forever (#8147). Skipping
        // matches the emblem / wrong-zone / wrong-controller guards below.
        let Some(obj) = state.objects.get(&obj_id) else {
            continue;
        };

        // CR 114.5: Emblems cannot be sacrificed
        if obj.is_emblem {
            continue;
        }

        // CR 701.21a: A player can't sacrifice something that isn't a permanent.
        if obj.zone != Zone::Battlefield {
            continue;
        }

        // CR 701.21a: Defense-in-depth — a player can only sacrifice permanents
        // they control.
        //
        // CR 701.21a + CR 109.5: "To sacrifice a permanent, its controller moves it..."
        // Determine the player authorized / instructed to perform the sacrifice:
        // 1. If the filter carries an explicit controller scope (e.g. ParentTargetController,
        //    Opponent, TargetPlayer, ScopedPlayer), resolve that authorized player scope.
        //    This includes a conjoined parent reference, whose actor leg names the
        //    printed sacrificer even when a trigger stamped another scoped player.
        // 2. For ParentTarget / ParentTargetSlot (e.g. Slow Motion or Animate Dead):
        //    - If the ability carries an explicit scoped player from an upkeep/phase trigger
        //      (e.g. Slow Motion's "At the beginning of the upkeep of enchanted creature's controller,
        //      that player sacrifices that creature"), that specific player was instructed to sacrifice.
        //      If that player no longer controls the permanent at resolution time, CR 701.21a prohibits
        //      them from sacrificing it, and no other player was instructed to do so.
        //    - If no scoped player is present (e.g. Animate Dead's leaves-battlefield delayed trigger:
        //      "that creature's controller sacrifices it"), the permanent's current controller is instructed.
        // 3. For implicit "you" instructions and all other filters (e.g. Breath of Fury's
        //    TriggeringSource, CostPaidObject), CR 109.5 binds the instruction to
        //    ability.controller regardless of any event-context scoped player (e.g. a damaged player
        //    from a combat damage trigger). If the object is not controlled by ability.controller,
        //    it cannot be sacrificed.
        let authorized_sacrificers = if sacrifice_controller_scope(filter).is_some() {
            resolve_sacrifice_scope(state, ability, filter)
        } else if matches!(
            filter,
            TargetFilter::ParentTarget | TargetFilter::ParentTargetSlot { .. }
        ) {
            if let Some(scoped_player) = ability.scoped_player {
                vec![scoped_player]
            } else {
                vec![obj.controller]
            }
        } else {
            vec![ability.controller]
        };

        if !authorized_sacrificers.contains(&obj.controller) {
            continue;
        }

        let player_id = obj.controller;

        if !can_sacrifice_for_ability(state, ability, obj_id, player_id) {
            refused_by_sacrifice_bar = true;
            continue;
        }

        selections.push((player_id, vec![obj_id]));
    }

    // CR 701.21a + CR 608.2d: nothing was sacrificed because the only named
    // referent was barred — the same "gated action didn't happen" signal the
    // empty-pool arm sets, so a conditional rider does not fire.
    if selections.is_empty() && refused_by_sacrifice_bar {
        state.cost_payment_failed_flag = true;
    }

    let completion = PendingPlayerScopeSacrificeCompletion {
        effect_kind: Some(EffectKind::from(&ability.effect)),
        ..Default::default()
    };
    let outcome = super::perform_player_scope_sacrifices(
        state,
        ability,
        selections,
        Some(completion),
        events,
    )?;

    Ok(finish(outcome))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::ability_utils::build_target_slots;
    use crate::game::effects::resolve_ability_chain;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityCondition, AbilityKind, AggregateFunction, Comparator, ControllerRef,
        CostPaidObjectSnapshot, Effect, FilterProp, ObjectProperty, ParentTargetMissingReason,
        PtStat, PtValue, PtValueScope, QuantityRef, SubAbilityLink, TargetFilter, TargetReadOrigin,
        TypeFilter, TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
    use crate::types::player::PlayerId;
    use crate::types::statics::{ProhibitionScope, StaticMode};
    use crate::types::StaticDefinition;

    fn make_sacrifice_ability(target: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Sacrifice {
                target: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
            vec![TargetRef::Object(target)],
            ObjectId(100),
            PlayerId(0),
        )
    }

    /// "<object>'s controller sacrifices it" as the parser emits it.
    fn possessor_sacrifice(object: TargetFilter) -> TargetFilter {
        TargetFilter::And {
            filters: vec![
                object,
                TargetFilter::Typed(
                    TypedFilter::permanent().controller(ControllerRef::ParentTargetController),
                ),
            ],
        }
    }

    /// A P0 ability naming P1's permanent through `possessor_sacrifice`.
    fn possessor_sacrifice_board(object: TargetFilter) -> (GameState, ObjectId, ResolvedAbility) {
        let mut state = GameState::new_two_player(42);
        let named = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Named Permanent".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::Sacrifice {
                target: possessor_sacrifice(object),
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
            vec![TargetRef::Object(named)],
            ObjectId(100),
            PlayerId(0),
        );
        (state, named, ability)
    }

    /// CR 608.2c + CR 701.21a: the actor leg names the object's controller, with
    /// only announcement pins and over a conflicting scoped player.
    #[test]
    fn conjoined_parent_reference_is_sacrificed_by_its_controller() {
        for object in [
            TargetFilter::ParentTarget,
            TargetFilter::ParentTargetSlot { index: 0 },
        ] {
            for scoped in [None, Some(PlayerId(0))] {
                let (mut state, named, mut ability) = possessor_sacrifice_board(object.clone());
                let incarnation = state.objects[&named].incarnation;
                ability.target_pins = vec![Some(ObjectIncarnationRef::of(named, incarnation))];
                ability.scoped_player = scoped;

                resolve(&mut state, &ability, &mut Vec::new()).unwrap();

                assert!(
                    state.players[1].graveyard.contains(&named),
                    "{object:?} with scoped player {scoped:?}"
                );
            }
        }
    }

    /// CR 400.7: a stale pin names a new object, and no other permanent stands in.
    #[test]
    fn conjoined_parent_reference_with_stale_pin_sacrifices_nothing() {
        let (mut state, named, mut ability) = possessor_sacrifice_board(TargetFilter::ParentTarget);
        let incarnation = state.objects[&named].incarnation;
        ability.target_incarnations = vec![ObjectIncarnationRef::of(named, incarnation + 1)];

        resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        assert!(state.battlefield.contains(&named));
    }

    /// CR 608.2b: an illegal announcement leaves the conjunction naming nothing.
    #[test]
    fn conjoined_parent_reference_with_illegal_announcement_sacrifices_nothing() {
        let (mut state, named, mut ability) = possessor_sacrifice_board(TargetFilter::ParentTarget);
        ability.targets = Vec::new();
        ability.parent_target_missing_reason =
            Some(ParentTargetMissingReason::IllegalAnnouncement {
                origin: TargetReadOrigin::OwnAnnouncement,
            });
        ability.optional = true;

        assert!(optional_sacrifice_is_infeasible(&state, &ability));
        let result = resolve(&mut state, &ability, &mut Vec::new()).unwrap();

        assert_eq!(result.map(|r| r.count), Some(0));
        assert!(state.battlefield.contains(&named));
    }

    fn make_choice_sacrifice_ability(up_to: bool) -> ResolvedAbility {
        let count = if up_to {
            QuantityExpr::up_to(QuantityExpr::Fixed { value: 1 })
        } else {
            QuantityExpr::Fixed { value: 1 }
        };
        ResolvedAbility::new(
            Effect::Sacrifice {
                target: TargetFilter::Any,
                count: count.into(),
                min_count: 0,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    /// CR 208.4b + CR 613.4b: Discriminating runtime test that base power/
    /// toughness (layer 7b) is enforced, NOT current power/toughness (after
    /// counters in 7c). This is the Angelic Aberration ETB filter:
    /// "sacrifice any number of creatures each with base power or toughness 1
    /// or less". The filter is `AnyOf [PtComparison{Power,Base,LE,1},
    /// PtComparison{Toughness,Base,LE,1}]`.
    ///
    /// The test drives the actual sacrifice handler (`resolve`), which computes
    /// the eligible set via `matches_target_filter` → `matches_filter_prop`'s
    /// base-scope arm. A base-1/1 creature carrying a +1/+1 counter (current
    /// 2/2) MUST be eligible (base power 1 ≤ 1) while a base-3/3 creature MUST
    /// NOT — the exact case that would fail under a current-P/T mapping.
    #[test]
    fn sacrifice_base_pt_filter_enforces_base_not_current() {
        use crate::types::ability::{Comparator, FilterProp, PtStat, PtValueScope, TypedFilter};
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);

        // A: base 1/1 with a +1/+1 counter → current 2/2. Base power 1 ≤ 1 ⇒ eligible.
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Counter Goblin".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&a).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.set_copiable_base_power(Some(1));
            obj.set_copiable_base_toughness(Some(1));
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
        }

        // B: base 3/3, current 3/3. Base power 3 and base toughness 3 ⇒ NOT eligible.
        let b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Big Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&b).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.set_copiable_base_power(Some(3));
            obj.set_copiable_base_toughness(Some(3));
            obj.set_power(Some(3));
            obj.set_toughness(Some(3));
        }

        // C: base 0/1 ⇒ eligible (base power 0 ≤ 1). A second eligible creature
        // forces the multi-choice path so the handler exposes the eligible set
        // via `EffectZoneChoice.cards` rather than auto-sacrificing.
        let c = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Wall".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&c).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.set_copiable_base_power(Some(0));
            obj.set_copiable_base_toughness(Some(1));
            obj.set_power(Some(0));
            obj.set_toughness(Some(1));
        }

        let filter =
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::AnyOf {
                props: vec![
                    FilterProp::PtComparison {
                        stat: PtStat::Power,
                        scope: PtValueScope::Base,
                        comparator: Comparator::LE,
                        value: QuantityExpr::Fixed { value: 1 },
                    },
                    FilterProp::PtComparison {
                        stat: PtStat::Toughness,
                        scope: PtValueScope::Base,
                        comparator: Comparator::LE,
                        value: QuantityExpr::Fixed { value: 1 },
                    },
                ],
            }]));

        // Mirror Angelic Aberration's actual count shape:
        // `UpTo(ObjectCount(<same base-PT filter>))`, min_count 0.
        let ability = ResolvedAbility::new(
            Effect::Sacrifice {
                target: filter.clone(),
                count: QuantityExpr::up_to(QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { filter },
                })
                .into(),
                min_count: 0,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert!(
                    cards.contains(&a),
                    "base-1/1-with-counter (current 2/2) must be eligible (base power 1 ≤ 1)"
                );
                assert!(
                    cards.contains(&c),
                    "base-0/1 must be eligible (base power 0 ≤ 1)"
                );
                assert!(
                    !cards.contains(&b),
                    "base-3/3 must NOT be eligible — would be a current-vs-base bug only if it leaked in"
                );
            }
            other => panic!("expected EffectZoneChoice with eligible set, got {other:?}"),
        }
    }

    /// Cluster J1 (building-block companion to the Disciple of Bolas
    /// cast-pipeline guard): "sacrifice **another** creature" as an EFFECT must
    /// exclude the ability's source from the eligible pool. With exactly one
    /// OTHER creature, the mandatory sacrifice auto-resolves onto it and the
    /// source survives.
    ///
    /// CR 701.21a: sacrifice moves the chosen permanent to its owner's
    /// graveyard. `FilterProp::Another` is evaluated via
    /// `FilterContext::from_ability` (source excluded). The paired negative
    /// (source survives) is made non-vacuous by asserting the OTHER creature was
    /// actually moved to the graveyard.
    #[test]
    fn sacrifice_another_creature_effect_excludes_source_from_pool() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Disciple".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];
        let other = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Hill Giant".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&other).unwrap().card_types.core_types = vec![CoreType::Creature];

        let ability = ResolvedAbility::new(
            Effect::Sacrifice {
                target: TargetFilter::Typed(
                    TypedFilter::creature().properties(vec![FilterProp::Another]),
                ),
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.battlefield.contains(&source),
            "FilterProp::Another must exclude the source — it survives"
        );
        assert!(
            state.players[0].graveyard.contains(&other),
            "the OTHER creature is the sole eligible target and is sacrificed"
        );
        assert!(
            !state.battlefield.contains(&other),
            "non-vacuous: the other creature actually left the battlefield"
        );
    }

    #[test]
    fn sacrifice_moves_to_graveyard() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let ability = make_sacrifice_ability(obj_id);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.battlefield.contains(&obj_id));
        assert!(state.players[0].graveyard.contains(&obj_id));
    }

    #[test]
    fn sacrifice_emits_permanent_sacrificed_event() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let ability = make_sacrifice_ability(obj_id);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(events.iter().any(|e| matches!(e, GameEvent::PermanentSacrificed { object_id, player_id, .. } if *object_id == obj_id && *player_id == PlayerId(0))));
    }

    #[test]
    fn empty_targets_sets_effect_zone_choice_when_multiple_permanents_exist() {
        let mut state = GameState::new_two_player(42);
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "A".to_string(),
            Zone::Battlefield,
        );
        let b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "B".to_string(),
            Zone::Battlefield,
        );
        let ability = make_choice_sacrifice_ability(false);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                effect_kind,
                zone,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 1);
                assert_eq!(*effect_kind, EffectKind::Sacrifice);
                assert_eq!(*zone, Zone::Battlefield);
                assert!(cards.contains(&a));
                assert!(cards.contains(&b));
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    /// CR 701.21a + CR 614.13a: an active pre-entry battlefield snapshot
    /// narrows only the entering devourer's own Devour-shaped sacrifice. Any
    /// other sacrifice that resolves while the snapshot is active (Land
    /// Equilibrium's "puts that land onto the battlefield then sacrifices a
    /// land") still offers the permanent that has just entered, so the
    /// mandatory sacrifice is not cancelled.
    #[test]
    fn pre_entry_snapshot_narrows_only_the_devourers_own_sacrifice() {
        use crate::types::ability::{AbilityDefinition, ReplacementDefinition};
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let resident = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Resident".to_string(),
            Zone::Battlefield,
        );
        // The battlefield as it stood before the simultaneous entry began.
        state.push_devour_change_zone_snapshot(state.battlefield.iter().copied().collect());
        let arriving = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Arriving".to_string(),
            Zone::Battlefield,
        );
        let devour_effect = Effect::Sacrifice {
            target: TargetFilter::Any,
            count: QuantityExpr::up_to(QuantityExpr::Fixed { value: 2 }).into(),
            min_count: 0,
        };
        let devourer = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Devourer".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&devourer)
            .unwrap()
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::Moved)
            .valid_card(TargetFilter::SelfRef)
            .destination_zone(Zone::Battlefield)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                devour_effect.clone(),
            ))]
        .into();
        assert!(
            state.active_devour_eligible_snapshot().is_some(),
            "reach: the pre-entry snapshot is active"
        );

        // Land Equilibrium-shaped sacrifice from an unrelated source.
        let general = make_choice_sacrifice_ability(false);
        let offered: Vec<ObjectId> =
            sacrifice_candidates(&state, &general, &TargetFilter::Any, PlayerId(0)).collect();
        assert!(
            offered.contains(&resident) && offered.contains(&arriving),
            "a non-Devour sacrifice offers the permanent that just entered: {offered:?}"
        );

        // CR 614.13a: the devourer's own sacrifice sees only the pre-entry board.
        let devour = ResolvedAbility::new(devour_effect, vec![], devourer, PlayerId(0));
        let offered: Vec<ObjectId> =
            sacrifice_candidates(&state, &devour, &TargetFilter::Any, PlayerId(0)).collect();
        assert_eq!(
            offered,
            vec![resident],
            "Devour may sacrifice only what was on the battlefield before the entry"
        );
    }

    #[test]
    fn empty_targets_with_single_permanent_auto_sacrifices_and_records_count() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Only Permanent".to_string(),
            Zone::Battlefield,
        );
        let ability = make_choice_sacrifice_ability(false);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.battlefield.contains(&obj_id));
        assert!(state.players[0].graveyard.contains(&obj_id));
        assert_eq!(state.last_effect_count, Some(1));
    }

    #[test]
    fn interactive_sacrifice_publishes_tracked_set_for_this_way_draw() {
        let mut state = GameState::new_two_player(42);
        let sacrifice_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Permanent A".to_string(),
            Zone::Battlefield,
        );
        let sacrifice_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Permanent B".to_string(),
            Zone::Battlefield,
        );
        for index in 0..2 {
            create_object(
                &mut state,
                CardId(10 + index),
                PlayerId(0),
                format!("Library Card {index}"),
                Zone::Library,
            );
        }

        let mut ability = ResolvedAbility::new(
            Effect::Sacrifice {
                target: TargetFilter::Any,
                count: QuantityExpr::up_to(QuantityExpr::Fixed { value: 2 }).into(),
                min_count: 0,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::TrackedSetSize,
                },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )));
        ability.kind = AbilityKind::Spell;

        let hand_before = state.players[0].hand.len();
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::EffectZoneChoice {
                effect_kind: EffectKind::Sacrifice,
                up_to: true,
                ..
            }
        ));

        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards {
                cards: vec![sacrifice_a, sacrifice_b],
            },
        )
        .unwrap();

        assert_eq!(state.last_effect_count, Some(2));
        assert!(state.players[0].graveyard.contains(&sacrifice_a));
        assert!(state.players[0].graveyard.contains(&sacrifice_b));
        assert_eq!(
            state.players[0].hand.len() - hand_before,
            2,
            "draw should read TrackedSetSize from permanents sacrificed this way"
        );
    }

    #[test]
    fn mandatory_empty_target_sacrifice_without_permanents_sets_failure_flag() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choice_sacrifice_ability(false);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.cost_payment_failed_flag);
    }

    // CR 701.21a: When the target filter scopes sacrifice to opponents
    // (ControllerRef::Opponent) or a target player/opponent
    // (ControllerRef::TargetPlayer/TargetOpponent),
    // the affected player — not the ability controller — both provides the
    // eligible permanent pool and makes the choice.
    fn make_scoped_sacrifice_ability(
        controller: ControllerRef,
        targets: Vec<TargetRef>,
    ) -> ResolvedAbility {
        // `TypedFilter::default()` with only a controller clause bypasses the
        // type-filter check (type_filters is empty → passes unconditionally),
        // letting the tests focus on controller scoping without wiring up a
        // full core_types vec on each bare-name test object.
        let typed = crate::types::ability::TypedFilter::default().controller(controller);
        ResolvedAbility::new(
            Effect::Sacrifice {
                target: TargetFilter::Typed(typed),
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
            targets,
            ObjectId(100),
            PlayerId(0),
        )
    }

    #[test]
    fn opponent_scope_routes_choice_to_opponent() {
        let mut state = GameState::new_two_player(42);
        // Ability controller permanent — must NOT appear in eligible pool.
        let _own = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mine".to_string(),
            Zone::Battlefield,
        );
        let opp_a = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "OppA".to_string(),
            Zone::Battlefield,
        );
        let opp_b = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "OppB".to_string(),
            Zone::Battlefield,
        );
        let ability = make_scoped_sacrifice_ability(ControllerRef::Opponent, vec![]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(1), "opponent must be the chooser");
                assert!(cards.contains(&opp_a) && cards.contains(&opp_b));
                assert_eq!(cards.len(), 2, "ability controller's permanent excluded");
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    #[test]
    fn target_player_scope_routes_choice_to_target_player() {
        let mut state = GameState::new_two_player(42);
        let _own = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mine".to_string(),
            Zone::Battlefield,
        );
        let tp_a = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "TpA".to_string(),
            Zone::Battlefield,
        );
        let tp_b = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "TpB".to_string(),
            Zone::Battlefield,
        );
        let ability = make_scoped_sacrifice_ability(
            ControllerRef::TargetPlayer,
            vec![TargetRef::Player(PlayerId(1))],
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(1));
                assert!(cards.contains(&tp_a) && cards.contains(&tp_b));
                assert_eq!(cards.len(), 2);
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    /// CR 115.1a/c/d + CR 701.21a: A targeted-opponent edict exposes only the
    /// opponent as its player target, then routes the sacrifice choice to that
    /// selected opponent.
    #[test]
    fn target_opponent_scope_excludes_self_and_routes_choice_to_target() {
        let mut state = GameState::new_two_player(42);
        let own = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mine".to_string(),
            Zone::Battlefield,
        );
        let opp_a = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "OppA".to_string(),
            Zone::Battlefield,
        );
        let opp_b = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "OppB".to_string(),
            Zone::Battlefield,
        );
        let mut ability = make_scoped_sacrifice_ability(ControllerRef::TargetOpponent, vec![]);

        let slots = build_target_slots(&state, &ability).expect("target slots build");
        assert_eq!(slots.len(), 1, "the edict has one player target slot");
        assert_eq!(
            slots[0].legal_targets,
            vec![TargetRef::Player(PlayerId(1))],
            "the ability controller must not be a legal target opponent"
        );

        ability.targets = vec![TargetRef::Player(PlayerId(1))];
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(1), "the targeted opponent chooses");
                assert!(cards.contains(&opp_a) && cards.contains(&opp_b));
                assert!(!cards.contains(&own));
                assert_eq!(cards.len(), 2);
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    #[test]
    fn parent_target_controller_scope_routes_choice_to_parent_controller() {
        let mut state = GameState::new_two_player(42);
        let parent = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Target Permanent".to_string(),
            Zone::Battlefield,
        );
        let _own_land = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Own Land".to_string(),
            Zone::Battlefield,
        );
        let their_land_a = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Their Land A".to_string(),
            Zone::Battlefield,
        );
        let their_land_b = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Their Land B".to_string(),
            Zone::Battlefield,
        );
        for id in [_own_land, their_land_a, their_land_b] {
            state
                .objects
                .get_mut(&id)
                .expect("test land exists")
                .card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
        }
        let ability = ResolvedAbility::new(
            Effect::Sacrifice {
                target: TargetFilter::Typed(
                    crate::types::ability::TypedFilter::land()
                        .controller(ControllerRef::ParentTargetController),
                ),
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
            vec![TargetRef::Object(parent)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(1));
                assert!(cards.contains(&their_land_a) && cards.contains(&their_land_b));
                assert_eq!(cards.len(), 2);
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    #[test]
    fn parent_target_controller_scope_uses_damage_event_source_controller() {
        let mut state = GameState::new_two_player(42);
        let damage_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Damage Source".to_string(),
            Zone::Stack,
        );
        let own = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Mine".to_string(),
            Zone::Battlefield,
        );
        let source_controller_permanent = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Theirs".to_string(),
            Zone::Battlefield,
        );
        state.current_trigger_event = Some(GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: damage_source,
            target: TargetRef::Player(PlayerId(0)),
            amount: 1,
            is_combat: false,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        });
        let ability = make_scoped_sacrifice_ability(ControllerRef::ParentTargetController, vec![]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.battlefield.contains(&own));
        assert!(!state.battlefield.contains(&source_controller_permanent));
        assert!(state.players[1]
            .graveyard
            .contains(&source_controller_permanent));
        assert_eq!(state.last_effect_count, Some(1));
    }

    #[test]
    fn scoped_player_scope_uses_trigger_event_player() {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(1);
        state.current_trigger_event = Some(GameEvent::PhaseChanged {
            phase: crate::types::phase::Phase::Upkeep,
        });
        let _own = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mine".to_string(),
            Zone::Battlefield,
        );
        let scoped_a = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "ScopedA".to_string(),
            Zone::Battlefield,
        );
        let scoped_b = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "ScopedB".to_string(),
            Zone::Battlefield,
        );
        let ability = make_scoped_sacrifice_ability(ControllerRef::ScopedPlayer, vec![]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(1));
                assert!(cards.contains(&scoped_a) && cards.contains(&scoped_b));
                assert_eq!(cards.len(), 2);
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    /// CR 701.21a: Even if the targeted path is reached (defense-in-depth),
    /// sacrifice must skip permanents not controlled by the ability controller.
    #[test]
    fn targeted_path_skips_opponent_permanents() {
        let mut state = GameState::new_two_player(42);
        // Create a permanent controlled by the opponent
        let opp_obj = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        // Simulate the targeted path with an opponent's object as target
        let ability = make_sacrifice_ability(opp_obj);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // The opponent's permanent must NOT be sacrificed
        assert!(
            state.battlefield.contains(&opp_obj),
            "opponent's permanent should remain on battlefield"
        );
        assert!(
            !state.players[1].graveyard.contains(&opp_obj),
            "opponent's permanent should not be in graveyard"
        );
    }

    #[test]
    fn up_to_empty_target_sacrifice_without_permanents_does_not_fail() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choice_sacrifice_ability(true);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.cost_payment_failed_flag);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    /// Issue #320 (Tergrid's Shadow): "Each player sacrifices two creatures."
    /// parses as `Effect::Sacrifice { target: Typed(Creature, controller: None) }`
    /// with `player_scope: All`. The player_scope iteration loop must rebind
    /// `controller` to each player so the sacrifice resolver picks the
    /// iterated player as chooser. Resolved
    /// incidentally by the issue #310 spell-cast `player_scope` propagation
    /// fix, but pinned here at the resolver layer for direct coverage.
    #[test]
    fn player_scope_all_sacrifice_iterates_each_player() {
        use crate::game::effects::resolve_ability_chain;
        use crate::types::ability::{PlayerFilter, TypeFilter, TypedFilter};
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        // Caster has 2 creatures, opponent has 2 creatures.
        let mut all_creatures = Vec::new();
        for (player, base) in [(PlayerId(0), 10), (PlayerId(1), 20)] {
            for offset in 0..2 {
                let id = create_object(
                    &mut state,
                    CardId(base + offset),
                    player,
                    format!("P{} Creature {offset}", player.0),
                    Zone::Battlefield,
                );
                state
                    .objects
                    .get_mut(&id)
                    .unwrap()
                    .card_types
                    .core_types
                    .push(CoreType::Creature);
                all_creatures.push((player, id));
            }
        }

        let mut ability = ResolvedAbility::new(
            Effect::Sacrifice {
                target: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
                count: QuantityExpr::Fixed { value: 2 }.into(),
                min_count: 0,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.player_scope = Some(PlayerFilter::All);

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // First scoped iteration is APNAP — caster (PlayerId 0). Both their
        // creatures are auto-sacrificed since count == eligible count.
        assert!(
            state.players[0]
                .graveyard
                .iter()
                .filter(|id| all_creatures.iter().any(|(_, c)| c == *id))
                .count()
                == 2,
            "caster must sacrifice 2 creatures"
        );

        // Second iteration enters EffectZoneChoice because P1 has exactly 2
        // creatures and count is exactly 2 — but the auto-take path applies
        // when eligible == count. Either way, the affected player must be
        // PlayerId(1). If a choice is pending, validate that.
        match &state.waiting_for {
            WaitingFor::EffectZoneChoice { player, .. } => {
                assert_eq!(*player, PlayerId(1), "second scoped player must be P1");
            }
            WaitingFor::Priority { .. } => {
                // Auto-resolved (eligible == count).
                assert_eq!(
                    state.players[1]
                        .graveyard
                        .iter()
                        .filter(|id| all_creatures.iter().any(|(_, c)| c == *id))
                        .count(),
                    2,
                    "opponent must also sacrifice 2 creatures"
                );
            }
            other => panic!("unexpected waiting_for: {other:?}"),
        }
    }

    /// Issue #458: Scapeshift end-to-end. Drives the real parser + engine
    /// pipeline — parse the actual Oracle text, assert the AST, then resolve
    /// the chain and verify the player may sacrifice 0..=all lands (not exactly
    /// one) and search for "that many" land cards.
    /// CR 107.1c (any number includes zero) + CR 608.2c (back-reference count).
    fn scapeshift_ability() -> ResolvedAbility {
        let parsed = crate::parser::parse_oracle_text(
            "Sacrifice any number of lands. Search your library for up to that many \
             land cards, put them onto the battlefield tapped, then shuffle.",
            "Scapeshift",
            &[],
            &["Sorcery".to_string()],
            &[],
        );
        assert_eq!(
            parsed.abilities.len(),
            1,
            "Scapeshift has one spell ability"
        );
        crate::game::ability_utils::build_resolved_from_def(
            &parsed.abilities[0],
            ObjectId(100),
            PlayerId(0),
        )
    }

    fn assert_scapeshift_ast(effect: &Effect) {
        // Top-level: Sacrifice with UpTo(ObjectCount{Land}) and min_count 0.
        let Effect::Sacrifice {
            count: crate::types::ability::SacrificeSelection::Count(count),
            min_count,
            ..
        } = effect
        else {
            panic!("expected Effect::Sacrifice, got {effect:?}");
        };
        assert_eq!(*min_count, 0, "\"any number\" includes zero (CR 107.1c)");
        let QuantityExpr::UpTo { max } = count else {
            panic!("expected UpTo sacrifice count, got {count:?}");
        };
        assert!(
            matches!(
                **max,
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { .. }
                }
            ),
            "expected ObjectCount ceiling, got {max:?}"
        );
    }

    fn scapeshift_search_effect(chain: &ResolvedAbility) -> Effect {
        let mut node = chain;
        loop {
            if matches!(node.effect, Effect::SearchLibrary { .. }) {
                return node.effect.clone();
            }
            node = node
                .sub_ability
                .as_deref()
                .expect("SearchLibrary must exist in the Scapeshift chain");
        }
    }

    fn scapeshift_state(land_card_ids: &[u64]) -> (GameState, Vec<ObjectId>) {
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        // Five battlefield lands controlled by PlayerId(0).
        let mut battlefield_lands = Vec::new();
        for i in 0..5u64 {
            let id = create_object(
                &mut state,
                CardId(10 + i),
                PlayerId(0),
                format!("BF Land {i}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Land);
            battlefield_lands.push(id);
        }

        // Land cards in the library.
        for &card_id in land_card_ids {
            let id = create_object(
                &mut state,
                CardId(card_id),
                PlayerId(0),
                format!("Library Land {card_id}"),
                Zone::Library,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Land);
        }
        // A non-land library card to prove the search filter is applied.
        let spell = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Library Spell".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&spell)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);

        (state, battlefield_lands)
    }

    #[test]
    fn scapeshift_sacrifice_three_lands_searches_for_three() {
        use crate::game::engine::apply;
        use crate::types::actions::GameAction;

        let chain = scapeshift_ability();
        assert_scapeshift_ast(&chain.effect);

        // SearchLibrary count must carry the EventContextAmount back-reference,
        // wrapped as UpTo so the searcher picks 0..=that-many.
        match scapeshift_search_effect(&chain) {
            Effect::SearchLibrary { count, .. } => {
                let QuantityExpr::UpTo { max } = count else {
                    panic!("expected UpTo search count, got {count:?}");
                };
                assert_eq!(
                    *max,
                    QuantityExpr::Ref {
                        qty: QuantityRef::EventContextAmount
                    },
                    "search count must back-reference the sacrificed count"
                );
            }
            other => panic!("expected SearchLibrary, got {other:?}"),
        }

        let (mut state, battlefield_lands) = scapeshift_state(&[20, 21, 22, 23]);
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &chain, &mut events, 0).unwrap();

        // Player may sacrifice 0..=5 lands — proves it is not a fixed 1.
        match &state.waiting_for {
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                min_count,
                up_to,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 5, "all five battlefield lands are eligible");
                assert_eq!(*min_count, 0, "may sacrifice zero (CR 107.1c)");
                assert!(*up_to, "variable-count sacrifice");
                assert_eq!(cards.len(), 5);
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }

        // Sacrifice exactly 3 lands.
        let chosen: Vec<ObjectId> = battlefield_lands[..3].to_vec();
        let result = apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards {
                cards: chosen.clone(),
            },
        )
        .unwrap();

        for id in &chosen {
            assert!(
                state.players[0].graveyard.contains(id),
                "sacrificed land should be in graveyard"
            );
        }
        assert_eq!(state.last_effect_count, Some(3), "stamped sacrificed count");

        // The SearchLibrary continuation: pick limit is the "that many" = 3
        // (the sacrificed count). The eligible pool is all 4 library lands —
        // the non-land library card is excluded by the Land filter.
        let search_cards = match &result.waiting_for {
            WaitingFor::SearchChoice {
                player,
                cards,
                count,
                up_to,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 3, "\"that many\" resolved to 3 sacrificed");
                assert!(*up_to);
                assert_eq!(
                    cards.len(),
                    4,
                    "all 4 library lands match (non-land excluded)"
                );
                cards.clone()
            }
            other => panic!("expected SearchChoice, got {other:?}"),
        };

        // Select 3 land cards — they enter the battlefield tapped, then shuffle.
        let found: Vec<ObjectId> = search_cards[..3].to_vec();
        apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards {
                cards: found.clone(),
            },
        )
        .unwrap();

        let on_bf_tapped = found
            .iter()
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.zone == Zone::Battlefield && obj.tapped)
            })
            .count();
        assert_eq!(
            on_bf_tapped, 3,
            "all 3 found lands enter the battlefield tapped"
        );
    }

    #[test]
    fn scapeshift_sacrifice_zero_lands_searches_for_zero() {
        use crate::game::engine::apply;
        use crate::types::actions::GameAction;

        let chain = scapeshift_ability();
        let (mut state, _battlefield_lands) = scapeshift_state(&[20, 21, 22, 23]);
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &chain, &mut events, 0).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ));

        // Sacrifice zero lands — must not panic. The "that many" back-reference
        // resolves to 0, so the search may pick at most 0 cards.
        let result = apply(
            &mut state,
            PlayerId(0),
            GameAction::SelectCards { cards: vec![] },
        )
        .unwrap();
        assert_eq!(state.last_effect_count, Some(0));
        assert!(
            state.players[0].graveyard.is_empty(),
            "no land should have been sacrificed, found {:?}",
            state.players[0].graveyard
        );
        // If a SearchChoice is presented at all, its pick limit must be 0.
        if let WaitingFor::SearchChoice { count, .. } = &result.waiting_for {
            assert_eq!(*count, 0, "search for \"up to 0\" must allow 0 picks");
        }
    }

    /// Issue #463 — Soul Shatter: "Each opponent sacrifices a creature or
    /// planeswalker with the greatest mana value among creatures and
    /// planeswalkers they control."
    ///
    /// CR 202.3 + CR 608.2h + CR 701.21a: each opponent's eligible pool must
    /// be restricted to *that opponent's* permanents tied for the greatest
    /// mana value among their own creatures/planeswalkers — never a global
    /// battlefield maximum.
    ///
    /// The board is constructed so the two opponents have *different* maxima
    /// and P2's max strictly exceeds P1's: P1 controls MV 2/3/5/5 (max 5),
    /// P2 controls MV 1/6 (max 6). A global-aggregate bug would compute
    /// max = 6 across both boards and offer P1 *nothing* (no MV-6 of P1's),
    /// while offering P2 only their MV-6. Correct per-controller scoping
    /// offers P1 exactly their two MV-5 permanents and P2 exactly their MV-6.
    /// Each opponent's resolution is driven through `resolve_ability_chain`
    /// with that opponent rebound as the acting controller — exactly what the
    /// `player_scope` loop in `effects/mod.rs` does per opponent.
    #[test]
    fn soul_shatter_offers_only_per_opponent_greatest_mv_permanents() {
        use crate::types::ability::{
            AggregateFunction, Comparator, ControllerRef, FilterProp, ObjectProperty, QuantityExpr,
            QuantityRef, TypeFilter, TypedFilter,
        };
        use crate::types::card_type::CoreType;
        use crate::types::mana::ManaCost;

        // 3-player game: caster P0, opponents P1 and P2.
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 99);

        // Place a creature/planeswalker for `owner` with the given mana value
        // and core type, returning its ObjectId.
        let place = |state: &mut GameState, owner: PlayerId, mv: u32, ty: CoreType| {
            let id = create_object(
                state,
                CardId(state.next_object_id),
                owner,
                format!("P{}-MV{mv}", owner.0),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).expect("object exists");
            obj.card_types.core_types.push(ty);
            obj.mana_cost = ManaCost::generic(mv);
            id
        };

        // P1 controls MV 2, 3, 5, 5 — max is 5 (two permanents tied).
        let p1_mv2 = place(&mut state, PlayerId(1), 2, CoreType::Creature);
        let p1_mv3 = place(&mut state, PlayerId(1), 3, CoreType::Planeswalker);
        let p1_mv5a = place(&mut state, PlayerId(1), 5, CoreType::Creature);
        let p1_mv5b = place(&mut state, PlayerId(1), 5, CoreType::Planeswalker);
        // P2 controls MV 1, 6 — max is 6, strictly greater than P1's max.
        let p2_mv1 = place(&mut state, PlayerId(2), 1, CoreType::Creature);
        let p2_mv6 = place(&mut state, PlayerId(2), 6, CoreType::Creature);

        // The Soul Shatter target filter: Or[Typed(Creature, You, [Cmc]),
        // Typed(Planeswalker, You, [Cmc])] where the Cmc prop carries the
        // per-controller `Aggregate { Max, ManaValue, eligible-set }`.
        let eligible_set = TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
                TargetFilter::Typed(
                    TypedFilter::default()
                        .with_type(TypeFilter::Planeswalker)
                        .controller(ControllerRef::You),
                ),
            ],
        };
        let superlative = FilterProp::Cmc {
            comparator: Comparator::EQ,
            value: QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(
                    crate::types::ability::PropertyAggregate::new(
                        AggregateFunction::Max,
                        ObjectProperty::ManaValue,
                        crate::types::ability::CardTypeSetSource::Objects {
                            filter: eligible_set,
                        },
                    )
                    .expect("statically valid property aggregate"),
                ),
            },
        };
        let soul_shatter_target = TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::You)
                        .properties(vec![superlative.clone()]),
                ),
                TargetFilter::Typed(
                    TypedFilter::default()
                        .with_type(TypeFilter::Planeswalker)
                        .controller(ControllerRef::You)
                        .properties(vec![superlative]),
                ),
            ],
        };

        // Build the per-opponent sacrifice resolution. The `player_scope`
        // loop (`effects/mod.rs`) rebinds `controller` to each opponent before
        // resolving the chain; we mirror that here by constructing the chain
        // with the opponent already bound as `controller`.
        let make_per_opponent = |opponent: PlayerId| {
            ResolvedAbility::new(
                Effect::Sacrifice {
                    target: soul_shatter_target.clone(),
                    count: QuantityExpr::Fixed { value: 1 }.into(),
                    min_count: 0,
                },
                vec![],
                ObjectId(500),
                opponent,
            )
        };

        // --- Opponent P1: max over P1's board is 5; pool = the two MV-5. ---
        let mut state_p1 = state.clone();
        let mut events = Vec::new();
        resolve_ability_chain(
            &mut state_p1,
            &make_per_opponent(PlayerId(1)),
            &mut events,
            0,
        )
        .unwrap();
        match &state_p1.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(1), "P1 is the chooser");
                let mut got = cards.clone();
                got.sort_by_key(|id| id.0);
                let mut want = vec![p1_mv5a, p1_mv5b];
                want.sort_by_key(|id| id.0);
                assert_eq!(
                    got, want,
                    "P1 must be offered exactly their two MV-5 permanents \
                     (a global max=6 bug would leave P1 with an empty pool)"
                );
                assert!(!cards.contains(&p1_mv2) && !cards.contains(&p1_mv3));
                assert!(!cards.contains(&p2_mv1) && !cards.contains(&p2_mv6));
            }
            other => panic!("expected EffectZoneChoice for P1, got {other:?}"),
        }

        // --- Opponent P2: max over P2's board is 6; pool = the single MV-6. ---
        let mut state_p2 = state.clone();
        let mut events = Vec::new();
        resolve_ability_chain(
            &mut state_p2,
            &make_per_opponent(PlayerId(2)),
            &mut events,
            0,
        )
        .unwrap();
        // P2 has exactly one permanent at their max (MV-6) and one other; the
        // single-permanent fast path auto-sacrifices it, so assert it landed
        // in P2's graveyard and the MV-1 stayed on the battlefield.
        assert!(
            state_p2.players[2].graveyard.contains(&p2_mv6),
            "P2's MV-6 (their per-board max) must be the sacrificed permanent"
        );
        assert!(
            state_p2.battlefield.contains(&p2_mv1),
            "P2's MV-1 is below their per-board max and must not be sacrificed"
        );
        assert!(
            state_p2.battlefield.contains(&p1_mv5a) && state_p2.battlefield.contains(&p1_mv5b),
            "P1's permanents are untouched when P2 is the sacrificing opponent"
        );
    }

    #[test]
    fn sacrifice_greatest_power_offers_only_tied_highest_power_creatures() {
        let mut state = GameState::new_two_player(42);
        let place = |state: &mut GameState, controller: PlayerId, power: i32| {
            let id = create_object(
                state,
                CardId(state.next_object_id),
                controller,
                format!("P{} Power {power}", controller.0),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).expect("object exists");
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(power));
            id
        };

        let caster_creature = place(&mut state, PlayerId(0), 9);
        let lower = place(&mut state, PlayerId(1), 2);
        let tied_a = place(&mut state, PlayerId(1), 5);
        let tied_b = place(&mut state, PlayerId(1), 5);

        let eligible_set =
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::ScopedPlayer));
        let greatest_power = FilterProp::PtComparison {
            stat: PtStat::Power,
            scope: PtValueScope::Current,
            comparator: Comparator::EQ,
            value: QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(
                    crate::types::ability::PropertyAggregate::new(
                        AggregateFunction::Max,
                        ObjectProperty::Power,
                        crate::types::ability::CardTypeSetSource::Objects {
                            filter: eligible_set,
                        },
                    )
                    .expect("statically valid property aggregate"),
                ),
            },
        };
        let target = TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .properties(vec![greatest_power]),
        );
        let ability = ResolvedAbility::new(
            Effect::Sacrifice {
                target,
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
            vec![],
            ObjectId(500),
            PlayerId(1),
        );
        let mut events = Vec::new();

        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        match &state.waiting_for {
            WaitingFor::EffectZoneChoice { player, cards, .. } => {
                assert_eq!(*player, PlayerId(1));
                let mut got = cards.clone();
                got.sort_by_key(|id| id.0);
                let mut want = vec![tied_a, tied_b];
                want.sort_by_key(|id| id.0);
                assert_eq!(got, want);
                assert!(!cards.contains(&lower));
                assert!(!cards.contains(&caster_creature));
            }
            other => panic!("expected EffectZoneChoice, got {other:?}"),
        }
    }

    /// CR 608.2c: "[Mandatory action]. If you do, [rider]." — a mandatory effect
    /// that performs its action satisfies the `IfYouDo`
    /// (`EffectOutcome { OptionalEffectPerformed }`) gate on its sibling, even
    /// though there was no "you may" decision. Regression for issue #1514: Dark
    /// Depths' "sacrifice it. If you do, create Marit Lage" never created the
    /// token because the mandatory sacrifice left `optional_effect_performed`
    /// false. Building-block test on the `Sacrifice` → `Token` chain (covers the
    /// whole mandatory-rider class, not just Dark Depths).
    #[test]
    fn mandatory_sacrifice_if_you_do_rider_fires() {
        use crate::types::ability::{AbilityCondition, PtValue, SubAbilityLink};

        let mut state = GameState::new_two_player(42);
        let victim = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Doomed Permanent".to_string(),
            Zone::Battlefield,
        );

        // "Sacrifice it. If you do, create a 1/1 token." — a mandatory sacrifice
        // with an `IfYouDo`-gated Token sibling, exactly the shape the parser
        // emits for Dark Depths' Marit Lage rider.
        let mut rider = ResolvedAbility::new(
            Effect::Token {
                attack_requirement: None,
                enters_blocking: None,
                name: "Test Token".to_string(),
                power: PtValue::Fixed(1),
                toughness: PtValue::Fixed(1),
                types: vec!["Creature".to_string()],
                colors: vec![],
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
            ObjectId(100),
            PlayerId(0),
        )
        .condition(AbilityCondition::effect_performed());
        rider.sub_link = SubAbilityLink::SequentialSibling;

        let mut ability = make_sacrifice_ability(victim);
        ability.sub_ability = Some(Box::new(rider));

        let tokens_before = state.battlefield.len();
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // The victim was sacrificed and the IfYouDo rider created the token.
        assert!(
            !state.battlefield.contains(&victim),
            "mandatory sacrifice must remove the victim"
        );
        let created = state
            .battlefield
            .iter()
            .filter_map(|id| state.objects.get(id))
            .any(|obj| obj.is_token && obj.name == "Test Token");
        assert!(
            created,
            "the mandatory-sacrifice IfYouDo rider must create the token \
             (battlefield went from {tokens_before} to {})",
            state.battlefield.len()
        );
    }

    /// CR 118.12 + CR 608.2c: "Sacrifice it and gain 1 life. If you do, create a
    /// token." The rider needs the whole compound, so a refused sacrifice keeps it
    /// false even though the later member performed.
    #[test]
    fn compound_if_you_do_needs_every_mandatory_member() {
        for refuse in [false, true] {
            let mut state = GameState::new_two_player(42);
            let victim = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Victim".to_string(),
                Zone::Battlefield,
            );
            if refuse {
                state
                    .objects
                    .get_mut(&victim)
                    .unwrap()
                    .static_definitions
                    .push(
                        StaticDefinition::new(StaticMode::Other("CantBeSacrificed".to_string()))
                            .affected(TargetFilter::SelfRef),
                    );
            }
            let mut rider = ResolvedAbility::new(
                Effect::Token {
                    attack_requirement: None,
                    enters_blocking: None,
                    name: "Test Token".to_string(),
                    power: PtValue::Fixed(1),
                    toughness: PtValue::Fixed(1),
                    types: vec!["Creature".to_string()],
                    colors: vec![],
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
                ObjectId(100),
                PlayerId(0),
            )
            .condition(AbilityCondition::effect_performed());
            rider.sub_link = SubAbilityLink::SequentialSibling;
            let mut gain = ResolvedAbility::new(
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            gain.sub_link = SubAbilityLink::ContinuationStep;
            gain.sub_ability = Some(Box::new(rider));
            let mut ability = make_sacrifice_ability(victim);
            ability.sub_ability = Some(Box::new(gain));

            let life_before = state.players[0].life;
            let mut events = Vec::new();
            resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

            assert_eq!(state.battlefield.contains(&victim), refuse);
            assert_eq!(state.players[0].life, life_before + 1, "later member ran");
            let created = state
                .battlefield
                .iter()
                .filter_map(|id| state.objects.get(id))
                .any(|obj| obj.is_token && obj.name == "Test Token");
            assert_eq!(created, !refuse, "refuse={refuse}");
        }
    }

    /// Build the LKI carcass a `CostPaidObjectSnapshot` carries. The fields are
    /// irrelevant to these tests (the binding is by `object_id`), but the
    /// snapshot type requires them.
    fn cost_paid_lki(name: &str, controller: PlayerId) -> crate::types::game_state::LKISnapshot {
        crate::types::game_state::LKISnapshot {
            name: name.to_string(),
            token_image_ref: None,
            power: (Some(2)).into(),
            toughness: (Some(2)).into(),
            base_power: (Some(2)).into(),
            base_toughness: (Some(2)).into(),
            mana_value: 2,
            controller,
            owner: controller,
            card_types: vec![CoreType::Creature],
            subtypes: vec![],
            supertypes: vec![],
            keywords: vec![],
            colors: vec![],
            chosen_attributes: Vec::new(),
            counters: (std::collections::HashMap::new()).into(),
            tapped: false,
            is_suspected: false,
            was_prepared: false,
            ring_bearer_of: None,
            attachments: Vec::new(),
            produceable_mana_types: Vec::new(),
            intensity: 0,
        }
    }

    fn make_battlefield_creature(
        state: &mut GameState,
        card: u64,
        name: &str,
        controller: PlayerId,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            controller,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types = vec![CoreType::Creature];
        obj.set_copiable_base_power(Some(2));
        obj.set_copiable_base_toughness(Some(2));
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        id
    }

    /// A `Sacrifice { target: CostPaidObject }` whose referent is bound through
    /// the canonical ladder, carrying an *inherited live parent target*
    /// alongside it. This is the shape that distinguishes the two bindings:
    /// `ability.targets` holds a live, unrelated permanent that the generic
    /// `effect_object_targets` catch-all arm would return verbatim.
    fn make_cost_paid_sacrifice(
        source: ObjectId,
        controller: PlayerId,
        inherited_parent_target: ObjectId,
        cost_paid: Option<(ObjectId, u64)>,
        effect_context: Option<(ObjectId, u64)>,
    ) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::Sacrifice {
                target: TargetFilter::CostPaidObject,
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
            // CR 115.1: an inherited parent target, propagated onto this
            // sub-ability by `should_propagate_parent_targets` because
            // `can_inherit_parent_targets` does not exclude `CostPaidObject`.
            vec![TargetRef::Object(inherited_parent_target)],
            source,
            controller,
        );
        ability.cost_paid_object = cost_paid.map(|(id, incarnation)| CostPaidObjectSnapshot {
            resolution_read_zone: None,
            cost_origin: Default::default(),
            object_id: id,
            lki: cost_paid_lki("Cost Paid Creature", controller),
            incarnation,
        });
        ability.effect_context_object =
            effect_context.map(|(id, incarnation)| CostPaidObjectSnapshot {
                resolution_read_zone: None,
                cost_origin: Default::default(),
                object_id: id,
                lki: cost_paid_lki("Context Creature", controller),
                incarnation,
            });
        ability
    }

    /// CR 400.7: bind a referent at the incarnation it currently has, the way a
    /// production cost-payment seam does via `CostPaidObjectSnapshot::capture`.
    /// Callers that need a PRE-departure binding must call this BEFORE moving
    /// the object, otherwise they record the post-move epoch and any staleness
    /// assertion built on it passes vacuously.
    fn bind_at_current_incarnation(state: &GameState, id: ObjectId) -> (ObjectId, u64) {
        (
            id,
            state
                .objects
                .get(&id)
                .expect("referent must exist when it is bound")
                .incarnation,
        )
    }

    /// CR 608.2k + CR 701.21a: a stack-timed `Sacrifice { target:
    /// CostPaidObject }` whose referent has DEPARTED the battlefield must be a
    /// HARD no-op. It must not sacrifice the live parent target it inherited,
    /// and it must not fall through to the untargeted battlefield pool and make
    /// the controller sacrifice one of their own permanents.
    ///
    /// Before the fix, `CostPaidObject` reached the catch-all `_ =>` arm of
    /// `effect_object_targets` (effects/mod.rs), which returns EVERY object in
    /// the inherited target list for any filter but `SpecificObject` /
    /// `ParentTargetSlot` — so `bystander` was sacrificed.
    #[test]
    fn cost_paid_object_sacrifice_ignores_inherited_parent_target_when_referent_departed() {
        let mut state = GameState::new_two_player(42);

        // The cost-paid referent: created on the battlefield, then moved to the
        // graveyard so it has DEPARTED before this effect resolves.
        let departed = make_battlefield_creature(&mut state, 1, "Departed Referent", PlayerId(0));
        // The inherited live parent target — an UNRELATED permanent that must
        // survive. Controlled by the ability controller so the wrong outcome is
        // fully legal for the resolver and only the binding distinguishes right
        // from wrong.
        let bystander = make_battlefield_creature(&mut state, 2, "Innocent Bystander", PlayerId(0));
        // A third permanent so an untargeted-pool fallthrough would have a
        // non-degenerate pool to choose from.
        let spare = make_battlefield_creature(&mut state, 3, "Spare Permanent", PlayerId(0));

        // Depart the referent through the real engine zone move (CR 400.7),
        // not a hand-poked field, so the departure is exactly what production
        // produces.
        let mut setup_events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, departed, Zone::Graveyard, &mut setup_events);

        let source = make_battlefield_creature(&mut state, 4, "Sacrifice Source", PlayerId(0));
        let ability = make_cost_paid_sacrifice(
            source,
            PlayerId(0),
            bystander,
            Some(bind_at_current_incarnation(&state, departed)),
            None,
        );

        let before: Vec<ObjectId> = state.battlefield.iter().copied().collect();
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events).unwrap();

        // Reach guard (no vacuous negative): the effect really ran this
        // resolver and reported a completed zero-sacrifice result, rather than
        // short-circuiting somewhere upstream.
        assert!(
            result.is_some(),
            "the departed-referent path must complete synchronously, not park on a choice"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::Sacrifice,
                    ..
                }
            )),
            "the hard no-op must still emit EffectResolved, mirroring the \
             stale-parent-slot early return; events = {events:?}"
        );

        // THE DEFECT: the inherited live parent target must NOT be sacrificed.
        assert!(
            state.battlefield.contains(&bystander),
            "a departed CostPaidObject referent must never sacrifice the \
             inherited live parent target (CR 608.2k names one specific object)"
        );
        assert!(
            state.battlefield.contains(&spare),
            "a departed CostPaidObject referent must not fall through to the \
             untargeted battlefield pool (CR 701.21a)"
        );
        assert_eq!(
            state.battlefield.iter().copied().collect::<Vec<_>>(),
            before,
            "a departed CostPaidObject referent is a hard no-op: the \
             battlefield must be unchanged"
        );
    }

    /// The positive twin: when the `cost_paid_object` referent is still a
    /// battlefield permanent, THAT object is sacrificed — and only it, even
    /// though a live inherited parent target is present and would be returned
    /// by the generic inheritance arm.
    #[test]
    fn cost_paid_object_sacrifice_sacrifices_referent_not_inherited_parent_target() {
        let mut state = GameState::new_two_player(42);

        let referent = make_battlefield_creature(&mut state, 1, "Cost Paid Referent", PlayerId(0));
        let bystander = make_battlefield_creature(&mut state, 2, "Innocent Bystander", PlayerId(0));
        let spare = make_battlefield_creature(&mut state, 3, "Spare Permanent", PlayerId(0));
        let source = make_battlefield_creature(&mut state, 4, "Sacrifice Source", PlayerId(0));

        let ability = make_cost_paid_sacrifice(
            source,
            PlayerId(0),
            bystander,
            Some(bind_at_current_incarnation(&state, referent)),
            None,
        );

        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            result.is_some(),
            "a present referent resolves synchronously"
        );
        assert!(
            !state.battlefield.contains(&referent),
            "the cost-paid referent must be the sacrificed object (CR 608.2k)"
        );
        assert!(
            state.players[0].graveyard.contains(&referent),
            "CR 701.21a: sacrifice moves the permanent to its owner graveyard"
        );
        // Discrimination: the inherited parent target and the spare survive, so
        // this is not a test that merely counts one sacrifice.
        assert!(
            state.battlefield.contains(&bystander),
            "the inherited live parent target must not be sacrificed"
        );
        assert!(
            state.battlefield.contains(&spare),
            "no other permanent may be sacrificed"
        );
    }

    /// The `effect_context_object` rung of the same canonical ladder
    /// (`cost_paid_object` then `effect_context_object`, targeting.rs). A
    /// departed slot-2 referent is equally a hard no-op, proving the fix binds
    /// through the full documented ladder rather than only the first slot.
    #[test]
    fn cost_paid_object_sacrifice_effect_context_rung_departed_is_a_no_op() {
        let mut state = GameState::new_two_player(42);

        let departed = make_battlefield_creature(&mut state, 1, "Departed Context", PlayerId(0));
        let bystander = make_battlefield_creature(&mut state, 2, "Innocent Bystander", PlayerId(0));
        let source = make_battlefield_creature(&mut state, 3, "Sacrifice Source", PlayerId(0));

        let mut setup_events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, departed, Zone::Graveyard, &mut setup_events);

        // No `cost_paid_object` — slot 2 only, exercising the `.or(...)` rung.
        let ability = make_cost_paid_sacrifice(
            source,
            PlayerId(0),
            bystander,
            None,
            Some(bind_at_current_incarnation(&state, departed)),
        );

        let before: Vec<ObjectId> = state.battlefield.iter().copied().collect();
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.battlefield.iter().copied().collect::<Vec<_>>(),
            before,
            "a departed effect-context referent is a hard no-op too"
        );
        assert!(
            state.battlefield.contains(&bystander),
            "the inherited live parent target must survive the slot-2 path"
        );
    }

    /// The present-referent twin of the slot-2 rung: proves the
    /// `effect_context_object` fallback is genuinely load-bearing and that the
    /// no-op above is not simply "slot 2 is never read".
    #[test]
    fn cost_paid_object_sacrifice_effect_context_rung_present_is_sacrificed() {
        let mut state = GameState::new_two_player(42);

        let referent = make_battlefield_creature(&mut state, 1, "Context Referent", PlayerId(0));
        let bystander = make_battlefield_creature(&mut state, 2, "Innocent Bystander", PlayerId(0));
        let source = make_battlefield_creature(&mut state, 3, "Sacrifice Source", PlayerId(0));

        let ability = make_cost_paid_sacrifice(
            source,
            PlayerId(0),
            bystander,
            None,
            Some(bind_at_current_incarnation(&state, referent)),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            !state.battlefield.contains(&referent),
            "the effect-context referent must be sacrificed when still present"
        );
        assert!(
            state.battlefield.contains(&bystander),
            "the inherited live parent target must not be sacrificed"
        );
    }

    /// Absence, as distinct from departure: neither ladder slot is bound at
    /// all. The effect must still be a hard no-op rather than inheriting the
    /// live parent target or scanning the battlefield pool.
    #[test]
    fn cost_paid_object_sacrifice_unbound_referent_is_a_no_op() {
        let mut state = GameState::new_two_player(42);

        let bystander = make_battlefield_creature(&mut state, 1, "Innocent Bystander", PlayerId(0));
        let spare = make_battlefield_creature(&mut state, 2, "Spare Permanent", PlayerId(0));
        let source = make_battlefield_creature(&mut state, 3, "Sacrifice Source", PlayerId(0));

        let ability = make_cost_paid_sacrifice(source, PlayerId(0), bystander, None, None);

        let before: Vec<ObjectId> = state.battlefield.iter().copied().collect();
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.battlefield.iter().copied().collect::<Vec<_>>(),
            before,
            "an unbound CostPaidObject referent sacrifices nothing"
        );
        assert!(
            state.battlefield.contains(&bystander) && state.battlefield.contains(&spare),
            "neither the inherited parent target nor the untargeted pool may be used"
        );
    }

    /// CR 400.7 LEAVE-AND-RETURN, SAME STORAGE ID. The referent departs the
    /// battlefield and comes BACK before this sub-ability resolves, so the
    /// engine reuses its `ObjectId` while `incarnation` advances. The returned
    /// permanent is a NEW object that the cost-paid reference no longer names,
    /// so the sacrifice must be a hard no-op -- it must sacrifice neither the
    /// new incarnation nor the inherited live parent target, and must not fall
    /// through to the untargeted battlefield pool.
    ///
    /// This is the case the departed-only tests above cannot reach: they leave
    /// the referent in the graveyard, where a bare `ObjectId` comparison
    /// already fails for the unrelated reason that it is not on the
    /// battlefield. Only a return under the same id distinguishes an identity
    /// check from a zone check.
    ///
    /// NON-VACUITY: the binding is taken BEFORE the round trip, and the test
    /// asserts the incarnation actually advanced. Binding after the return
    /// would record the new epoch and the assertion would hold no matter what
    /// the resolver did.
    #[test]
    fn cost_paid_object_sacrifice_ignores_same_id_return_of_departed_referent() {
        let mut state = GameState::new_two_player(42);

        let referent = make_battlefield_creature(&mut state, 1, "Round Tripper", PlayerId(0));
        let bystander = make_battlefield_creature(&mut state, 2, "Innocent Bystander", PlayerId(0));
        let spare = make_battlefield_creature(&mut state, 3, "Spare Permanent", PlayerId(0));

        // Bind while the referent is still the object the cost paid for.
        let bound = bind_at_current_incarnation(&state, referent);
        let incarnation_at_binding = bound.1;

        // Round trip through the real engine zone mover (CR 400.7), so the
        // returned permanent is a genuinely new object rather than a poked
        // field. Two moves, so the epoch advances twice.
        let mut setup_events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, referent, Zone::Graveyard, &mut setup_events);
        crate::game::zones::move_to_zone(
            &mut state,
            referent,
            Zone::Battlefield,
            &mut setup_events,
        );

        // REACH-GUARDS: the round trip really happened, the storage id really
        // was reused, and the epoch really moved. Without these the test could
        // pass on a fixture that never departed at all.
        assert!(
            state.battlefield.contains(&referent),
            "fixture intent: the referent must be back on the battlefield"
        );
        let incarnation_after_return = state
            .objects
            .get(&referent)
            .expect("the returned object keeps its storage id")
            .incarnation;
        assert!(
            incarnation_after_return > incarnation_at_binding,
            "fixture intent: the round trip must advance the incarnation              (bound at {incarnation_at_binding}, now {incarnation_after_return});              otherwise this test cannot discriminate identity from zone"
        );

        let source = make_battlefield_creature(&mut state, 4, "Sacrifice Source", PlayerId(0));
        let ability = make_cost_paid_sacrifice(source, PlayerId(0), bystander, Some(bound), None);

        let before: Vec<ObjectId> = state.battlefield.iter().copied().collect();
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events).unwrap();

        // Positive reach-guard: the resolver ran to completion rather than
        // bailing out somewhere upstream of the branch under test.
        assert!(
            result.is_some(),
            "reach-guard: the sacrifice effect must have resolved"
        );

        // CR 400.7: the returned permanent is a new object, so it is NOT the
        // cost-paid referent and must survive.
        assert!(
            state.battlefield.contains(&referent),
            "the returned same-id object is a NEW object (CR 400.7) and must not be sacrificed"
        );
        // CR 608.2k: the inherited parent target is not this effect's subject.
        assert!(
            state.battlefield.contains(&bystander),
            "the inherited live parent target must not be sacrificed"
        );
        // CR 701.21a: no fallthrough to the untargeted battlefield pool.
        assert!(
            state.battlefield.contains(&spare),
            "a stale referent must not fall through to the untargeted pool"
        );
        let after: Vec<ObjectId> = state.battlefield.iter().copied().collect();
        assert_eq!(before, after, "the whole effect must be a hard no-op");
    }

    /// POSITIVE TWIN of the leave-and-return case. Identical fixture and
    /// identical binding, except the referent never moves -- so the epoch it
    /// was bound at is still current and it IS sacrificed. Without this pair
    /// the negative above would also pass if the branch simply never
    /// sacrificed anything.
    #[test]
    fn cost_paid_object_sacrifice_sacrifices_referent_that_never_left() {
        let mut state = GameState::new_two_player(42);

        let referent = make_battlefield_creature(&mut state, 1, "Round Tripper", PlayerId(0));
        let bystander = make_battlefield_creature(&mut state, 2, "Innocent Bystander", PlayerId(0));
        let spare = make_battlefield_creature(&mut state, 3, "Spare Permanent", PlayerId(0));

        let bound = bind_at_current_incarnation(&state, referent);

        let source = make_battlefield_creature(&mut state, 4, "Sacrifice Source", PlayerId(0));
        let ability = make_cost_paid_sacrifice(source, PlayerId(0), bystander, Some(bound), None);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            !state.battlefield.contains(&referent),
            "a referent still at its bound incarnation must be sacrificed"
        );
        assert!(
            state.battlefield.contains(&bystander) && state.battlefield.contains(&spare),
            "only the referent may be sacrificed"
        );
    }

    /// CR 608.2d: "sacrifice three nonland permanents" is one instruction the
    /// player can only carry out in full. Two matching permanents make the
    /// option impossible (its "If you do" reward must not follow a partial
    /// sacrifice); three satisfy it. "Up to three" may pick fewer and stays
    /// feasible on the same two-permanent pool. A dynamic count is judged after
    /// resolving against the state, and a count that resolves to zero with an
    /// empty pool keeps the pre-existing empty-pool answer.
    #[test]
    fn optional_sacrifice_exact_count_requires_a_full_pool() {
        let mut state = GameState::new_two_player(42);
        let filter = TargetFilter::Typed(
            TypedFilter::permanent()
                .with_type(TypeFilter::Non(Box::new(TypeFilter::Land)))
                .controller(ControllerRef::You),
        );
        let ability_with = |count: QuantityExpr| {
            ResolvedAbility::new(
                Effect::Sacrifice {
                    target: filter.clone(),
                    count: count.into(),
                    min_count: 0,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            )
        };

        let add_nonland = |state: &mut GameState, card: u64| {
            let id = create_object(
                state,
                CardId(card),
                PlayerId(0),
                format!("Nonland Permanent {card}"),
                Zone::Battlefield,
            );
            state.objects.get_mut(&id).unwrap().card_types.core_types = vec![CoreType::Artifact];
            id
        };
        add_nonland(&mut state, 1);
        add_nonland(&mut state, 2);

        assert!(
            optional_sacrifice_is_infeasible(
                &state,
                &ability_with(QuantityExpr::Fixed { value: 3 }),
            ),
            "two permanents cannot pay a mandatory three-permanent sacrifice"
        );
        assert!(
            !optional_sacrifice_is_infeasible(
                &state,
                &ability_with(QuantityExpr::up_to(QuantityExpr::Fixed { value: 3 })),
            ),
            "\"up to three\" is feasible with two permanents"
        );

        // CR 608.2d: a non-Fixed count is resolved from the live state before
        // the pool is judged. Two nonland permanents plus two lands resolve the
        // battlefield-population count to four, above the two-filler nonland
        // pool, so the option is infeasible even though the count is not
        // literal.
        let add_land = |state: &mut GameState, card: u64| {
            let id = create_object(
                state,
                CardId(card),
                PlayerId(0),
                format!("Land {card}"),
                Zone::Battlefield,
            );
            state.objects.get_mut(&id).unwrap().card_types.core_types = vec![CoreType::Land];
            id
        };
        add_land(&mut state, 10);
        add_land(&mut state, 11);
        let battlefield_count = QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter::permanent()),
            },
        };
        assert!(
            optional_sacrifice_is_infeasible(&state, &ability_with(battlefield_count)),
            "a dynamic count that resolves above the pool is infeasible"
        );

        // CR 608.2d: a count that resolves to zero keeps the pre-existing
        // empty-pool answer — no candidate makes the option infeasible.
        let empty = GameState::new_two_player(42);
        assert!(
            optional_sacrifice_is_infeasible(
                &empty,
                &ability_with(QuantityExpr::Fixed { value: 0 }),
            ),
            "zero with an empty pool keeps the pre-existing empty-pool answer"
        );

        add_nonland(&mut state, 3);
        assert!(
            !optional_sacrifice_is_infeasible(
                &state,
                &ability_with(QuantityExpr::Fixed { value: 3 }),
            ),
            "three permanents satisfy the exact count"
        );
    }

    /// Synthetic fixture — not a real card. Models only the player-scoped
    /// static prohibition "You can't sacrifice Treasure tokens." (CR 701.21a);
    /// the creature body, subtypes and {2}{R} cost are arbitrary filler, and no
    /// upkeep trigger is modeled because these tests resolve a constructed
    /// sacrifice against the bar alone.
    /// The nearest printed card is Quark, Humble Proprietor, whose static
    /// ability "You can't sacrifice Treasure tokens." this fixture models in
    /// isolation.
    fn synthetic_treasure_barring_static(state: &mut GameState) -> ObjectId {
        // Synthetic: not a real card; the prohibition is the only modeled
        // characteristic.
        let barrer = create_object(
            state,
            CardId(90),
            PlayerId(0),
            "Synthetic Treasure Barrer".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&barrer).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.card_types.subtypes = vec!["Human".to_string()];
            obj.base_card_types = obj.card_types.clone();
            obj.set_power(Some(1));
            obj.set_toughness(Some(2));
            obj.set_copiable_base_power(Some(1));
            obj.set_copiable_base_toughness(Some(2));
            obj.mana_cost = crate::types::mana::parse_mtgjson_mana_cost("{2}{R}");
            obj.base_mana_cost = obj.mana_cost.clone();
            obj.static_definitions
                .push(StaticDefinition::new(StaticMode::CantSacrifice {
                    who: ProhibitionScope::Controller,
                    filter: TargetFilter::Typed(
                        TypedFilter::default().subtype("Treasure".to_string()),
                    ),
                }));
        }
        barrer
    }

    fn artifact_permanent(
        state: &mut GameState,
        card: u64,
        name: &str,
        treasure: bool,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            PlayerId(0),
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types = vec![CoreType::Artifact];
        if treasure {
            obj.is_token = true;
            obj.card_types.subtypes.push("Treasure".to_string());
        }
        id
    }

    /// Sol Ring — printed Artifact, {1}, Oracle text "{T}: Add {C}{C}."
    /// (integration fixture card data). The mana ability is registered so the
    /// name carries the printed card, though these sacrifice tests never
    /// activate it.
    fn printed_sol_ring(state: &mut GameState, card: u64) -> ObjectId {
        let id = artifact_permanent(state, card, "Sol Ring", false);
        let parsed = crate::parser::parse_oracle_text(
            "{T}: Add {C}{C}.",
            "Sol Ring",
            &[],
            &["Artifact".to_string()],
            &[],
        );
        assert!(
            !parsed.abilities.is_empty(),
            "Sol Ring's printed mana ability must parse"
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.mana_cost = crate::types::mana::parse_mtgjson_mana_cost("{1}");
        obj.base_mana_cost = obj.mana_cost.clone();
        obj.abilities = std::sync::Arc::new(parsed.abilities);
        obj.base_abilities = std::sync::Arc::clone(&obj.abilities);
        id
    }

    /// "You may sacrifice it. If you do, you gain 1 life." as a chain the
    /// resolver can drive to completion: the root names `referent` and the
    /// `SequentialSibling` rider is gated on the CR 608.2c/608.2d
    /// optional-effect-performed signal. The prefilled root context simulates an
    /// accepted "may" prompt — that latch lives on the ability context, not on
    /// `GameState`.
    fn optional_sacrifice_rider_chain(referent: ObjectId) -> ResolvedAbility {
        let mut rider = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .condition(AbilityCondition::effect_performed());
        rider.sub_link = SubAbilityLink::SequentialSibling;

        let mut ability = make_sacrifice_ability(referent);
        ability.context.optional_effect_performed = true;
        ability.sub_ability = Some(Box::new(rider));
        ability
    }

    /// CR 608.2d + CR 609.3: an "If you do" rider must not run when the only
    /// named referent is a sacrifice the controller is barred from making — the
    /// failed gate (`cost_payment_failed_flag`) overrides any accepted "may"
    /// latch on the chain.
    #[test]
    fn optional_sacrifice_rider_does_not_fire_when_named_referent_is_barred() {
        let mut state = GameState::new_two_player(42);
        synthetic_treasure_barring_static(&mut state);
        let treasure = artifact_permanent(&mut state, 1, "Animated Treasure", true);
        let life_before = state.players[0].life;
        let ability = optional_sacrifice_rider_chain(treasure);
        let mut events = Vec::new();

        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert!(
            state.battlefield.contains(&treasure),
            "the barred referent must survive"
        );
        assert_eq!(
            state.players[0].life, life_before,
            "an If-you-do rider must not run off a refused sacrifice"
        );
        assert!(state.cost_payment_failed_flag);
    }

    /// Control for the test above: the same chain naming an unbarred artifact
    /// sacrifices it and the rider runs.
    #[test]
    fn optional_sacrifice_rider_fires_when_named_referent_is_not_barred() {
        let mut state = GameState::new_two_player(42);
        synthetic_treasure_barring_static(&mut state);
        let sol_ring = printed_sol_ring(&mut state, 1);
        let life_before = state.players[0].life;
        let ability = optional_sacrifice_rider_chain(sol_ring);
        let mut events = Vec::new();

        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert!(
            !state.battlefield.contains(&sol_ring),
            "the unbarred referent must be sacrificed"
        );
        assert!(state.players[0].graveyard.contains(&sol_ring));
        assert_eq!(
            state.players[0].life,
            life_before + 1,
            "the If-you-do rider must run after a performed sacrifice"
        );
        assert!(!state.cost_payment_failed_flag);
    }

    /// "You may sacrifice it. When you do, you gain 1 life." as a chain the
    /// resolver can drive: the root names `referent` through `ParentTarget`
    /// (the anaphoric back-reference "it" prints as) and the `WhenYouDo` rider
    /// is the CR 603.12 reflexive. The prefilled root context simulates an
    /// accepted "may" prompt — that latch lives on the ability context, not on
    /// `GameState`.
    fn optional_sacrifice_when_you_do_chain(referent: ObjectId) -> ResolvedAbility {
        let mut rider = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .condition(AbilityCondition::WhenYouDo);
        rider.sub_link = SubAbilityLink::SequentialSibling;

        let mut ability = make_sacrifice_ability(referent);
        if let Effect::Sacrifice { target, .. } = &mut ability.effect {
            *target = TargetFilter::ParentTarget;
        }
        ability.context.optional_effect_performed = true;
        ability.sub_ability = Some(Box::new(rider));
        ability
    }

    /// CR 608.2d + CR 603.12: a "When you do" reflexive must not trigger when
    /// the named referent of an optional sacrifice is refused by a sacrifice
    /// bar — the event the reflexive keys on never occurred (CR 701.21a: the
    /// controller cannot sacrifice it).
    #[test]
    fn optional_sacrifice_when_you_do_does_not_fire_when_named_referent_is_barred() {
        let mut state = GameState::new_two_player(42);
        synthetic_treasure_barring_static(&mut state);
        let treasure = artifact_permanent(&mut state, 1, "Animated Treasure", true);
        let life_before = state.players[0].life;
        let ability = optional_sacrifice_when_you_do_chain(treasure);
        let mut events = Vec::new();

        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert!(
            state.battlefield.contains(&treasure),
            "the barred referent must survive"
        );
        assert!(
            state.deferred_triggers.is_empty() && state.stack.is_empty(),
            "a refused sacrifice must create no When-you-do reflexives"
        );
        assert_eq!(
            state.players[0].life, life_before,
            "a When-you-do rider must not run off a refused sacrifice"
        );
        assert!(state.cost_payment_failed_flag);
    }

    /// Control for the test above: the same chain naming an unbarred artifact
    /// sacrifices it, triggers the CR 603.12 reflexive, and the rider resolves.
    #[test]
    fn optional_sacrifice_when_you_do_fires_when_named_referent_is_not_barred() {
        let mut state = GameState::new_two_player(42);
        synthetic_treasure_barring_static(&mut state);
        let sol_ring = printed_sol_ring(&mut state, 1);
        let life_before = state.players[0].life;
        let ability = optional_sacrifice_when_you_do_chain(sol_ring);
        let mut events = Vec::new();

        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert!(
            !state.battlefield.contains(&sol_ring),
            "the unbarred referent must be sacrificed"
        );
        assert!(state.players[0].graveyard.contains(&sol_ring));
        assert!(!state.cost_payment_failed_flag);
        assert_eq!(
            state.deferred_triggers.len(),
            1,
            "the performed sacrifice must create one reflexive trigger"
        );

        // CR 603.12: the reflexive is put on the stack after the parent's
        // resolution and resolves on its own; drive it through priority so the
        // life gain proves the trigger actually fired.
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        assert!(
            crate::game::triggers::drain_deferred_trigger_queue(&mut state, &mut events).is_none(),
            "the target-less reflexive reaches the stack without a prompt"
        );
        assert_eq!(state.stack.len(), 1, "the reflexive must be on the stack");
        let mut safety = 4;
        while !state.stack.is_empty() && safety > 0 {
            crate::game::engine::apply_as_current(&mut state, GameAction::PassPriority)
                .expect("resolve the reflexive trigger through priority");
            safety -= 1;
        }
        assert_eq!(
            state.players[0].life,
            life_before + 1,
            "the When-you-do rider must run after a performed sacrifice"
        );
    }

    /// CR 608.2d + CR 118.3: "You may sacrifice two nonland permanents. If you
    /// do, you gain 1 life." with ONE legal permanent is an impossible option:
    /// the printed cost cannot be paid in full (CR 118.3), so no prompt opens,
    /// the short pool is left untouched, and the gated "If you do" rider does
    /// not run.
    /// Two legal permanents keep the ordinary offer: the choice window opens
    /// and nothing is sacrificed before it is answered.
    #[test]
    fn optional_sacrifice_short_pool_auto_declines_without_prompt_or_rider() {
        let filter = TargetFilter::Typed(
            TypedFilter::permanent()
                .with_type(TypeFilter::Non(Box::new(TypeFilter::Land)))
                .controller(ControllerRef::You),
        );
        let chain = || {
            let mut rider = ResolvedAbility::new(
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            )
            .condition(AbilityCondition::effect_performed());
            rider.sub_link = SubAbilityLink::SequentialSibling;

            let mut ability = ResolvedAbility::new(
                Effect::Sacrifice {
                    target: filter.clone(),
                    count: QuantityExpr::Fixed { value: 2 }.into(),
                    min_count: 0,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            ability.optional = true;
            ability.sub_ability = Some(Box::new(rider));
            ability
        };
        let add_nonland = |state: &mut GameState, card: u64| {
            let id = create_object(
                state,
                CardId(card),
                PlayerId(0),
                format!("Nonland Permanent {card}"),
                Zone::Battlefield,
            );
            state.objects.get_mut(&id).unwrap().card_types.core_types = vec![CoreType::Artifact];
            id
        };

        // One matching permanent: "sacrifice two" cannot be paid in full.
        let mut short = GameState::new_two_player(42);
        let only = add_nonland(&mut short, 1);
        let life_before = short.players[0].life;
        let mut events = Vec::new();
        resolve_ability_chain(&mut short, &chain(), &mut events, 0).unwrap();

        assert!(
            short.battlefield.contains(&only),
            "an infeasible exact sacrifice must leave the short pool untouched"
        );
        assert!(
            !matches!(short.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "an impossible short-pool sacrifice must not offer an accept prompt"
        );
        assert_eq!(
            short.players[0].life, life_before,
            "the If-you-do rider must not run off a declined sacrifice"
        );

        // Control: two matching permanents make the option feasible, so the
        // ordinary "you may" choice opens and nothing happens before it does.
        let mut full = GameState::new_two_player(42);
        let first = add_nonland(&mut full, 1);
        let second = add_nonland(&mut full, 2);
        let life_before = full.players[0].life;
        let mut events = Vec::new();
        resolve_ability_chain(&mut full, &chain(), &mut events, 0).unwrap();

        assert!(
            matches!(full.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "a feasible optional sacrifice must still offer the choice"
        );
        assert!(
            full.battlefield.contains(&first) && full.battlefield.contains(&second),
            "nothing may be sacrificed before the optional choice is answered"
        );
        assert_eq!(full.players[0].life, life_before);
    }

    /// CR 701.21a + CR 608.2d: "you may sacrifice it" naming a Treasure token
    /// barred by the synthetic prohibition is an impossible option. The
    /// targeted path must leave the token on the battlefield AND signal that
    /// nothing happened, so an "If you do" rider cannot fire off an empty
    /// sacrifice.
    #[test]
    fn targeted_sacrifice_barred_referent_survives_and_fails_the_gate() {
        let mut state = GameState::new_two_player(42);
        synthetic_treasure_barring_static(&mut state);
        let treasure = artifact_permanent(&mut state, 1, "Treasure Token", true);
        let ability = make_sacrifice_ability(treasure);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.battlefield.contains(&treasure),
            "a Treasure the controller can't sacrifice must stay on the battlefield"
        );
        assert!(
            !state.players[0].graveyard.contains(&treasure),
            "nothing may be sacrificed when the only named referent is barred"
        );
        assert!(
            state.cost_payment_failed_flag,
            "the gated action did not happen, so a conditional rider must not fire"
        );
    }

    /// Control for the test above: the same synthetic prohibition and board,
    /// but the named referent is an unbarred artifact. It is sacrificed and the
    /// failure flag stays clear — the bar is per permanent, not a blanket
    /// suppression.
    #[test]
    fn targeted_sacrifice_unbarred_referent_is_sacrificed() {
        let mut state = GameState::new_two_player(42);
        synthetic_treasure_barring_static(&mut state);
        let sol_ring = printed_sol_ring(&mut state, 1);
        let treasure = artifact_permanent(&mut state, 2, "Treasure Token", true);
        let ability = make_sacrifice_ability(sol_ring);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            !state.battlefield.contains(&sol_ring),
            "an unbarred referent must be sacrificed"
        );
        assert!(
            state.players[0].graveyard.contains(&sol_ring),
            "the sacrificed artifact moves to its owner's graveyard"
        );
        assert!(
            state.battlefield.contains(&treasure),
            "the barred Treasure is not the named referent and must survive"
        );
        assert!(
            !state.cost_payment_failed_flag,
            "a performed sacrifice must not signal failure"
        );
    }
}
