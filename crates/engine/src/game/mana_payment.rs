use std::collections::{HashMap, HashSet};

use thiserror::Error;

use crate::analysis::resource::ResourceAxis;
use crate::game::quantity::{
    continuous_modification_uses_unspent_mana, static_condition_uses_unspent_mana,
};
#[cfg(test)]
use crate::types::ability::ManaSpendPermission;
use crate::types::events::{GameEvent, ManaTapState};
use crate::types::game_state::{ActivationShardChoice, GameState, ShardChoice};
use crate::types::identifiers::ObjectId;
use crate::types::mana::ManaSpendPolicy;
use crate::types::mana::{
    ExactManaRemovalError, ManaCost, ManaCostComponent, ManaCostShard, ManaExpiry, ManaPipId,
    ManaPool, ManaRestriction, ManaShape, ManaSpellGrant, ManaType, ManaUnit, PaymentContext,
    PoolSlot,
};
use crate::types::player::PlayerId;
use crate::types::statics::StaticMode;

/// Color demand array indexed by WUBRG (White=0, Blue=1, Black=2, Red=3, Green=4).
/// CR 107.4a: The five colors are white ({W}), blue ({U}), black ({B}), red ({R}), green ({G}).
pub type ColorDemand = [u32; 5];

/// Units of each mana type kept in a debug "infinite mana" pool. Large enough to
/// cover any single resolution's worth of spends.
const INFINITE_MANA_PER_TYPE: usize = 100;

/// CR 106.1b + CR 106.4: `player`'s own pool of each type of mana, the axes an infinite-mana
/// producer records for them and `refill_infinite_mana` tops up.
pub(crate) fn infinite_mana_axes(player: PlayerId) -> [ResourceAxis; 6] {
    ManaType::ALL.map(|mana| ResourceAxis::Mana(player, mana))
}

/// CR 106.4 + CR 613.1: Whether any active continuous effect reads unspent
/// mana (Omnath's "+1/+1 for each unspent green mana"), so that spending or
/// adding pool mana must re-evaluate layers.
///
/// Static sources come from the layer system's own enumeration
/// (`layers::for_each_static_effect_source`) and each definition passes the
/// same zone-of-function gate the layers apply
/// (`functioning_abilities::static_functions_in_zone`). That admits exactly
/// the sources the layers would evaluate: battlefield and command-zone
/// statics, off-zone statics that opt into their zone (CR 113.6b), and
/// characteristic-defining abilities in any zone (CR 604.3), while an
/// ordinary static on a card in a library, hand, or graveyard does not count.
pub(crate) fn has_unspent_mana_continuous_effects(state: &GameState) -> bool {
    state.transient_continuous_effects.iter().any(|effect| {
        effect
            .condition
            .as_ref()
            .is_some_and(static_condition_uses_unspent_mana)
            || effect
                .modifications
                .iter()
                .any(continuous_modification_uses_unspent_mana)
    }) || static_source_reads_unspent_mana(state)
}

fn static_source_reads_unspent_mana(state: &GameState) -> bool {
    let mut found = false;
    super::layers::for_each_static_effect_source(state, |_, obj| {
        found = found
            || obj.static_definitions.iter_all().any(|def| {
                def.mode == StaticMode::Continuous
                    && super::functioning_abilities::static_functions_in_zone(obj, def)
                    && (def
                        .condition
                        .as_ref()
                        .is_some_and(static_condition_uses_unspent_mana)
                        || def
                            .modifications
                            .iter()
                            .any(continuous_modification_uses_unspent_mana))
            });
    });
    found
}

/// Whether `player`'s mana pool is exempt from the CR 500.5 / CR 106.4 step-end empty: the
/// debug infinite-mana toggle or the Horde's "infinite mana" rule, never a loop's mark.
pub(crate) fn keeps_infinite_mana(state: &GameState, player: PlayerId) -> bool {
    state.debug_infinite_mana.contains(&player)
        || super::horde::has_horde_infinite_mana(state, player)
}

/// Debug/Horde: top every player for whom [`keeps_infinite_mana`] holds and whose
/// `GameState::unbounded_resources` entry marks mana in their own pool back up to
/// `INFINITE_MANA_PER_TYPE` unrestricted, non-expiring units of each mana type
/// it marks there — and ONLY those types (CR 106.1b + CR 106.4).
///
/// Idempotent — only the shortfall is added — and returns immediately when no
/// player is flagged, so it is cheap to call after every action. Paired with the
/// `UnitDisposition::Keep` override in `turns::drain_pending_phase_transition_progress`
/// (which suppresses the CR 500.4 end-of-step empty for flagged players), this
/// keeps the pool continuously full. Both the affordability check
/// (`reduce_cost_by_pool`) and the real payment path read the same
/// `player.mana_pool`, so a flagged player can pay any cost without divergence
/// between "shows castable" and "actually pays".
///
/// Two legitimate producers flag players for this top-up (see
/// [`GameState::mark_unbounded_loop`]): the developer-convenience
/// `DebugAction::SetInfiniteMana` toggle, and the production Horde advanced rule
/// (`deck_loading::grant_horde_emblem` under `HordePostCombatActivation::OncePerPermanent`,
/// "the Horde has infinite mana"). It is not a rules-legal effect a normal player
/// can invoke; it is driven either by that debug action or by the Horde ruleset.
pub fn refill_infinite_mana(state: &mut GameState) {
    // Flagged = exempt players whose unbounded-resource set names at least one Mana axis
    // of their own pool, paired with the exact mana type(s) it names there.
    //
    // CR 106.1b + CR 106.4: refill only the recorded mana type(s) — colorless ≠ colored,
    // colors are not interchangeable.
    let flagged: Vec<(PlayerId, Vec<ManaType>)> = state
        .unbounded_resources
        .iter()
        .filter(|(pid, _)| keeps_infinite_mana(state, **pid))
        .filter_map(|(pid, axes)| {
            let colors: Vec<ManaType> = axes
                .iter()
                .filter_map(|a| match a {
                    ResourceAxis::Mana(owner, mt) if owner == pid => Some(*mt),
                    _ => None,
                })
                .collect();
            // Keep the "any Mana axis" gate: a player with no recorded mana color
            // is not flagged for a mana top-up.
            (!colors.is_empty()).then_some((*pid, colors))
        })
        .collect();
    if flagged.is_empty() {
        return;
    }
    for (player_id, colors) in &flagged {
        let player_id = *player_id;
        let Some(player) = state.players.iter().find(|p| p.id == player_id) else {
            continue;
        };
        // Read every per-color `have` count up front (immutable borrow), then
        // release the borrow before routing additions through
        // `state.add_mana_to_pool` (which needs `&mut state`).
        let to_add: Vec<(ManaType, usize)> = colors
            .iter()
            .map(|&color| {
                // Count only the units this top-up owns (unrestricted, non-expiring)
                // so card-produced restricted/expiring mana never suppresses a refill.
                let have = player.mana_pool.count_where(|u| {
                    u.color == color && u.restrictions.is_empty() && u.expiry.is_none()
                });
                (color, INFINITE_MANA_PER_TYPE.saturating_sub(have))
            })
            .collect();
        for (color, count) in to_add {
            for _ in 0..count {
                // CR 118.3a: stamp pip ids so debug-refilled mana is pinnable too.
                let _ = state.add_mana_to_pool(
                    player_id,
                    ManaUnit::new(color, ObjectId(0), false, Vec::new()),
                );
            }
        }
    }
    // Mark display dirty only after the mutable-player borrow above is released.
    for (player_id, _) in &flagged {
        super::public_state::mark_public_state_player_dirty(state, *player_id);
    }
    super::public_state::mark_mana_display_dirty(state);
}

/// WUBRG slot a mana type occupies in a [`ColorDemand`], or `None` for
/// colorless — which has no colored-demand slot (CR 107.4c). The single
/// authority for the index order every `ColorDemand` producer and consumer
/// shares, so callers outside this module read a demand array by the same
/// mapping that builds one.
pub fn mana_type_to_demand_index(mt: ManaType) -> Option<usize> {
    match mt {
        ManaType::White => Some(0),
        ManaType::Blue => Some(1),
        ManaType::Black => Some(2),
        ManaType::Red => Some(3),
        ManaType::Green => Some(4),
        ManaType::Colorless => None,
    }
}

/// Accumulate the colored-pip demand of a single cost shard into `demand` (WUBRG).
///
/// CR 107.4b: Generic pips ({1}, {X}) are payable with any mana and so contribute
/// nothing to colored demand. Only colored requirements (Single, Hybrid, the colored
/// half of {2/C}/Phyrexian/{C/color}) increment the per-color counts. Hybrids count
/// both halves because either color could be the one chosen to pay.
fn accumulate_shard_demand(demand: &mut ColorDemand, shard: ManaCostShard) {
    match shard_to_mana_type(shard) {
        ShardRequirement::Single(mt) => {
            if let Some(i) = mana_type_to_demand_index(mt) {
                demand[i] += 1;
            }
        }
        ShardRequirement::Hybrid(a, b) | ShardRequirement::HybridPhyrexian(a, b) => {
            // Both colors count as demanded (either could be needed)
            if let Some(i) = mana_type_to_demand_index(a) {
                demand[i] += 1;
            }
            if let Some(i) = mana_type_to_demand_index(b) {
                demand[i] += 1;
            }
        }
        ShardRequirement::TwoGenericHybrid(mt)
        | ShardRequirement::Phyrexian(mt)
        | ShardRequirement::ColorlessHybrid(mt)
        // CR 107.4f: K'rrik promotion never reaches the
        // demand calc (shard_to_mana_type is the only
        // producer), but the variant must be handled for
        // exhaustiveness. Same demand shape as TwoGenericHybrid.
        | ShardRequirement::TwoGenericHybridPhyrexian(mt) => {
            if let Some(i) = mana_type_to_demand_index(mt) {
                demand[i] += 1;
            }
        }
        ShardRequirement::Snow | ShardRequirement::X => {}
        ShardRequirement::TwoOrMoreColorSource => {}
    }
}

/// Count how many colored pips the other cards in hand demand (WUBRG).
/// Used to decide which hybrid color to spend — spend the least-demanded one.
pub fn compute_hand_color_demand(
    state: &GameState,
    player_id: PlayerId,
    excluding: ObjectId,
) -> ColorDemand {
    let mut demand = [0u32; 5];
    let player = match state.players.iter().find(|p| p.id == player_id) {
        Some(p) => p,
        None => return demand,
    };
    for &obj_id in &player.hand {
        if obj_id == excluding {
            continue;
        }
        if let Some(obj) = state.objects.get(&obj_id) {
            if let ManaCost::Cost { shards, .. } = &obj.mana_cost {
                for shard in shards {
                    accumulate_shard_demand(&mut demand, *shard);
                }
            }
        }
    }
    demand
}

/// Colored-pip demand of an *outer* cost still being paid (WUBRG).
///
/// CR 107.4b: generic pips of the outer cost contribute nothing — they can be paid
/// with any mana, so funding a nested sub-cost from them strands no colored
/// requirement. Only the outer cost's colored shards are "reserved": spending one of
/// those colors on a nested mana-ability sub-cost could leave the outer cost
/// unpayable, so the nested spend deprioritizes them. Empty for NoCost / Self* costs.
pub fn outer_cost_color_demand(cost: &ManaCost) -> ColorDemand {
    let mut demand = [0u32; 5];
    if let ManaCost::Cost { shards, .. } = cost {
        for &shard in shards {
            accumulate_shard_demand(&mut demand, shard);
        }
    }
    demand
}

pub(super) fn outer_cost_pool_color_demand(
    cost: &ManaCost,
    pool: &ManaPool,
    context: Option<&PaymentContext<'_>>,
    permission: Option<ManaSpendPolicy>,
) -> ColorDemand {
    let mut demand = outer_cost_color_demand(cost);
    let Some(policy) = permission.filter(|policy| policy.has_filtered_inputs()) else {
        return demand;
    };
    // CR 609.4b + CR 118.10: A nested generic cost can strand the outer
    // payment by spending its only substitute, just as by spending an exact
    // payer. Reserve available substitutes for shortages of native colors.
    let counts = ManaType::ALL.map(|color| eligible_color_count(pool, color, context));
    for (required, demanded) in ManaType::ALL.into_iter().zip(demand) {
        let mut missing = (demanded as usize).saturating_sub(counts[required as usize]);
        for actual in policy.substitution_types(required).colors().iter() {
            if actual == required || missing == 0 {
                continue;
            }
            let index = actual as usize;
            let available = counts[index].saturating_sub(demand[index] as usize);
            let reserved = available.min(missing);
            demand[index] += reserved as u32;
            missing -= reserved;
        }
    }
    demand
}

#[derive(Debug, Clone, Error, PartialEq)]
pub enum PaymentError {
    #[error("Insufficient mana")]
    InsufficientMana,
    #[error("Invalid cost")]
    InvalidCost,
}

/// CR 118.3a: Apply a payment solver's exact selected units in consumption
/// order. This is deliberately separate from selection: it never chooses a
/// substitute unit when a recorded pip is absent or differs.
pub(crate) fn remove_exact_mana_units(
    pool: &mut ManaPool,
    units: &[ManaUnit],
) -> Result<(), ExactManaRemovalError> {
    let mut seen = std::collections::HashSet::new();
    for unit in units {
        if unit.pip_id.0 != 0 && !seen.insert(unit.pip_id) {
            return Err(ExactManaRemovalError::DuplicatePip(unit.pip_id));
        }
    }
    // Validate against a scratch pool first, so a malformed replay command
    // cannot partially debit a real pool. The final pass then performs the
    // same exact semantic removals on the live pool; it never replaces it.
    let mut validation_pool = pool.clone();
    validation_pool.remove_exact(units)?;
    pool.remove_exact(units)
}

/// Result of a Phyrexian mana payment that used life instead of mana (CR 107.4f).
///
/// CR 107.4f: A Phyrexian mana symbol represents a cost that can be paid either
/// with one mana of its color or by paying 2 life.
#[derive(Debug, Clone, PartialEq)]
pub struct LifePayment {
    pub amount: i32,
}

/// Produce mana and add it to a player's mana pool (CR 106.3 + CR 106.4).
///
/// CR 106.3: Mana is produced by mana abilities. The source of the mana is the
/// source of the ability that produced it (CR 113.7).
/// CR 106.4: When an effect instructs a player to add mana, it goes into their mana pool.
/// CR 614.1a: Before adding, the proposed `ProduceMana` event is routed through
/// the replacement pipeline so static effects (Contamination, Pale Moon, etc.)
/// can rewrite the mana type or prevent production entirely.
pub fn produce_mana(
    state: &mut GameState,
    source_id: ObjectId,
    mana_type: ManaType,
    player_id: PlayerId,
    tapped_for_mana: bool,
    events: &mut Vec<GameEvent>,
) -> Vec<ManaUnit> {
    produce_mana_with_attributes(
        state,
        source_id,
        mana_type,
        player_id,
        tapped_for_mana,
        &[],
        &[],
        None,
        events,
    )
}

/// Produce mana and add it to a player's mana pool, carrying spend restrictions,
/// spell grants, and expiry semantics (CR 106.6 + CR 106.4).
///
/// CR 106.6: Some spells or abilities that produce mana restrict how that mana
/// can be spent (e.g., Flamebraider: "Spend this mana only to cast Elemental
/// spells or activate abilities of Elemental sources."). Restrictions attach to
/// each produced `ManaUnit` so the spend-mana payment gate can reject illegal
/// uses via `ManaRestriction::allows_spell` / `allows_activation`.
#[allow(clippy::too_many_arguments)]
pub fn produce_mana_with_attributes(
    state: &mut GameState,
    source_id: ObjectId,
    mana_type: ManaType,
    player_id: PlayerId,
    tapped_for_mana: bool,
    restrictions: &[ManaRestriction],
    grants: &[ManaSpellGrant],
    expiry: Option<ManaExpiry>,
    events: &mut Vec<GameEvent>,
) -> Vec<ManaUnit> {
    let source_could_produce_two_or_more_colors =
        super::mana_sources::source_could_produce_two_or_more_colors(state, source_id);
    produce_mana_with_attributes_from_source_quality(
        state,
        source_id,
        mana_type,
        player_id,
        tapped_for_mana,
        source_could_produce_two_or_more_colors,
        restrictions,
        grants,
        expiry,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn produce_mana_with_attributes_from_source_quality(
    state: &mut GameState,
    source_id: ObjectId,
    mana_type: ManaType,
    player_id: PlayerId,
    tapped_for_mana: bool,
    source_could_produce_two_or_more_colors: bool,
    restrictions: &[ManaRestriction],
    grants: &[ManaSpellGrant],
    expiry: Option<ManaExpiry>,
    events: &mut Vec<GameEvent>,
) -> Vec<ManaUnit> {
    use crate::game::replacement::{self, ReplacementResult};
    use crate::types::proposed_event::ProposedEvent;

    let proposed =
        ProposedEvent::produce_mana_with_context(source_id, player_id, mana_type, tapped_for_mana);
    let (final_mana_type, final_count) = match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(ProposedEvent::ProduceMana {
            mana_type: resolved,
            count,
            ..
        }) => (resolved, count),
        // CR 614.1: A fully-prevented mana production produces no mana.
        ReplacementResult::Prevented => return Vec::new(),
        // CR 614.5: Mana-type replacements do not require a player choice; any
        // other outcome (including unexpected pipeline results) falls back to
        // the original type so mana production is never silently dropped.
        _ => (mana_type, 1),
    };

    // CR 107.4h + CR 106.3: mana produced by a snow source is snow mana (payable for {S}).
    let source_is_snow = super::mana_sources::source_is_snow(state, source_id);

    let mut produced = Vec::with_capacity(final_count as usize);
    for _ in 0..final_count {
        let unit = ManaUnit {
            color: final_mana_type,
            source_id,
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: source_is_snow.then_some(crate::types::mana::ManaSupertype::Snow),
            source_could_produce_two_or_more_colors,
            restrictions: restrictions.to_vec(),
            grants: grants.to_vec(),
            expiry,
        };

        // CR 118.3a: stamp a stable pip id on pool entry so the unit can be pinned.
        if let Some(unit) = state.add_mana_to_pool(player_id, unit) {
            produced.push(unit);
        }

        events.push(GameEvent::ManaAdded {
            player_id,
            mana_type: final_mana_type,
            source_id,
            tap_state: ManaTapState::from_tap(tapped_for_mana),
        });
    }
    if final_count > 0 && has_unspent_mana_continuous_effects(state) {
        state.layers_dirty.mark_full();
    }
    produced
}

/// Check if the mana pool can pay the given cost (CR 202.1a).
///
/// CR 202.1a: Paying a mana cost requires matching the type of any colored or colorless
/// mana symbols as well as paying the generic mana indicated in the cost.
///
/// This convenience wrapper assumes zero Phyrexian-life payments are available. Cost
/// validation paths that know the caster's life total and CantLoseLife status must call
/// [`can_pay_for_spell`] with a computed `max_life_payments` to honor CR 107.4f.
pub fn can_pay(pool: &ManaPool, cost: &ManaCost) -> bool {
    can_pay_for_spell(
        pool,
        cost,
        None,
        crate::types::mana::CostPermissionContext::default(),
    )
}

/// Candidate ordering mode for [`select_convoke_taps`]. CR 702.51a makes convoke a
/// player *option* ("you MAY tap ..."), so both orderings pay the same cost legally —
/// they only differ in WHICH untapped creatures are chosen when several qualify.
///
/// This is a private (`pub(crate)`) selector-mode switch, not a rules-bearing engine
/// type: it expresses the real present distinction between the live/general canonical
/// tap order and the loop-detection replay's fodder-first order, without letting a
/// future live/AI/UI caller silently inherit the detection-only preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConvokeTapOrder {
    /// Lowest-ObjectId-per-color (the historical live/general default). Deterministic and
    /// byte-unchanged from the pre-mode behavior; the pinned contract of the unit tests.
    ///
    /// Constructed only in tests today: the sole production caller (`resolve_pin(ConvokeTaps)`)
    /// is a loop-replay artifact that uses `DetectionFodderFirst`. This variant is retained as
    /// the API-complete default so the FIRST future live/AI/UI convoke-suggestion caller must
    /// opt into an order explicitly rather than silently inherit the detection preference.
    #[cfg_attr(not(test), allow(dead_code))]
    Canonical,
    /// Reproduced fodder (token) creatures first, newest token first; lowest ObjectId among
    /// nontokens. Used only by the CR 733.2a object-growth loop-detection replay so it taps the
    /// disposable fodder it reproduces rather than a stable-partition engine permanent.
    DetectionFodderFirst,
}

/// CR 601.2h + CR 702.51a/b: the SINGLE authority for choosing a deterministic,
/// minimal convoke tap-set that covers the locked post-affinity `remaining_cost` from
/// `player`'s current pool plus untapped creatures they control. Shares the convoke
/// eligibility authority (`is_convoke_eligible` + `object_cant_tap`) with the AI
/// candidate enumeration (`candidates::mana_payment_actions`) — never a second
/// eligibility path. Both `resolve_pin(ConvokeTaps)` (replay) and the loop-shortcut
/// injector route through this function.
///
/// Deterministic + minimal: for each colored pip an untapped creature of that color is
/// tapped (CR 702.51a — a colored convoke tap pays a matching colored pip); each residual
/// generic pip is paid by an untapped creature (colorless marker). `order` selects which
/// qualifying creature is preferred within a color (see [`ConvokeTapOrder`]): `Canonical`
/// takes the lowest ObjectId; `DetectionFodderFirst` prefers reproduced fodder tokens.
/// `can_pay` (the same authority the real finalize uses) arbitrates after each tap, so the
/// returned set is exactly sufficient. Returns `None` when no legal untapped-creature set
/// can cover the cost (⇒ the replay raises `ReplayFailure::UnpayableConvoke`, CR 702.51b).
/// Hybrid/Phyrexian/{X}/{C}-only pips that a colorless marker can't satisfy fail closed
/// here (outside the deterministic convoke class the offer targets).
pub(crate) fn select_convoke_taps(
    state: &GameState,
    player: PlayerId,
    remaining_cost: &ManaCost,
    order: ConvokeTapOrder,
) -> Option<Vec<(ObjectId, ManaType)>> {
    let ManaCost::Cost { shards, .. } = remaining_cost else {
        // NoCost / unresolved placeholder: nothing to convoke.
        return Some(Vec::new());
    };
    let pool = state
        .players
        .iter()
        .find(|p| p.id == player)?
        .mana_pool
        .clone();
    let mut sim = pool;
    let mut taps: Vec<(ObjectId, ManaType)> = Vec::new();
    let mut used: Vec<ObjectId> = Vec::new();

    let mut candidates: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state.objects.get(id).is_some_and(|o| {
                crate::game::casting::tap_payment_eligible(
                    state,
                    o,
                    player,
                    crate::types::game_state::ConvokeMode::Convoke,
                )
            })
        })
        // CR 701.26a + CR 508.1f: a "can't become tapped" creature can't convoke.
        .filter(|id| !crate::game::restrictions::object_cant_tap(state, *id))
        .collect();
    match order {
        // CR 702.51b: canonical lowest-ObjectId order ⇒ reproducible live/general replay.
        ConvokeTapOrder::Canonical => candidates.sort_by_key(|id| id.0),
        // CR 702.51a + CR 733.2a: the object-growth loop-detection replay MAY tap any legal
        // creature (convoke is optional), so it prefers the reproduced fodder tokens it
        // recreates each period over a stable-partition engine permanent. Tapping a stable
        // object would drift its `tapped` flag across the period, so
        // `loop_states_cover_modulo_fodder_growth`'s `object_content_eq` (game_state.rs, the
        // `tapped` compare) would fail and suppress an otherwise-valid infinite loop — the
        // exact bug an UNTAPPED lower-ObjectId cost-reducer (e.g. B/G Witherbloom below the
        // fodder Saprolings) triggered in live 4p play.
        //
        // `is_token` is a PROXY for "not in the stable partition": it handles the targeted
        // class (reproduced token fodder + a nontoken engine) exactly. Out-of-class shapes (a
        // token that is ITSELF the stable engine, or nontoken fodder) fall outside and stay
        // fail-CLOSED — the sort merely reorders preference; `pick`'s `.find()` below still
        // taps the engine when fodder can't cover a colored pip (no payability regression, the
        // cover check just fails conservatively). Unknown/missing objects sort as nontoken
        // (stable), the fail-closed direction. Newest token first: a repetition taps the token
        // its predecessor minted, which the identity advance carries.
        ConvokeTapOrder::DetectionFodderFirst => candidates.sort_by_cached_key(|id| {
            let is_fodder = state.objects.get(id).is_some_and(|o| o.is_token);
            (!is_fodder, if is_fodder { u64::MAX - id.0 } else { id.0 })
        }),
    }

    let pick =
        |used: &[ObjectId], color: Option<crate::types::mana::ManaColor>| -> Option<ObjectId> {
            candidates.iter().copied().find(|id| {
                !used.contains(id)
                    && match color {
                        Some(c) => state.objects.get(id).is_some_and(|o| o.color.contains(&c)),
                        None => true,
                    }
            })
        };

    // Colored pips first — each needs a same-color creature (CR 702.51a).
    for shard in shards {
        if can_pay(&sim, remaining_cost) {
            break;
        }
        if let Some(color) = shard_single_color(*shard) {
            let id = pick(&used, Some(color))?;
            used.push(id);
            let mt = crate::game::mana_sources::mana_color_to_type(&color);
            sim.add(ManaUnit::convoke_payment(mt, id));
            taps.push((id, mt));
        }
        // Non-basic-color shards fall through to the generic/colorless while-loop; if a
        // colorless marker can't satisfy them, `can_pay` stays false and candidates
        // exhaust ⇒ `None` (fail-closed, e.g. hybrid/Phyrexian/{X}).
    }
    // Generic + colorless residual: tap any creature (colorless marker) until payable.
    while !can_pay(&sim, remaining_cost) {
        let id = pick(&used, None)?;
        used.push(id);
        sim.add(ManaUnit::convoke_payment(ManaType::Colorless, id));
        taps.push((id, ManaType::Colorless));
    }
    Some(taps)
}

/// CR 702.51a: the single basic color a mana-cost shard requires, or `None` for
/// generic-like / hybrid / Phyrexian / {X} shards a colored convoke tap can't uniquely
/// pay.
fn shard_single_color(shard: ManaCostShard) -> Option<crate::types::mana::ManaColor> {
    use crate::types::mana::ManaColor;
    match shard {
        ManaCostShard::White => Some(ManaColor::White),
        ManaCostShard::Blue => Some(ManaColor::Blue),
        ManaCostShard::Black => Some(ManaColor::Black),
        ManaCostShard::Red => Some(ManaColor::Red),
        ManaCostShard::Green => Some(ManaColor::Green),
        _ => None,
    }
}

/// Classification of a mana cost for auto-pay eligibility.
///
/// `Unambiguous` means the cost can be paid without a player-level rules decision:
/// all shards map to a single mana type (after X has been concretized). `pay_mana_cost`
/// can resolve the payment deterministically, and the `WaitingFor::ManaPayment` state
/// adds no information — it is pure ceremony.
///
/// The other variants name which rules decision a player still owes. CR 118.13a +
/// CR 601.2b require these choices while proposing the spell or ability, so we must
/// surface the `ManaPayment` UI for them before payment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentClassification {
    /// No hybrid or Phyrexian shards remain — `pay_mana_cost` can auto-tap and spend.
    Unambiguous,
    /// Hybrid shard (`{W/U}`, `{2/W}`, `{C/W}`, ...) requires a color choice. CR 107.4e.
    NeedsHybridChoice,
    /// Phyrexian shard (`{W/P}`, `{W/U/P}`, ...) requires a mana-vs-2-life choice. CR 107.4f.
    NeedsPhyrexianChoice,
}

/// Decide whether a concretized mana cost can be paid without any further player decision.
///
/// Inspects each shard through the existing `ShardRequirement` discriminator and flags
/// the first hybrid or Phyrexian requirement found. Generic / `Single(color)` / `Snow`
/// shards are always unambiguous — `pay_mana_cost` already picks sources deterministically
/// and handles auto-tap of free producers.
///
/// CR 118.13a + CR 601.2b: The player chooses how to pay for hybrid and Phyrexian mana
/// while proposing the spell or ability. This predicate is the single authority on
/// whether that choice is actually present in a given cost.
pub fn classify_payment(cost: &ManaCost) -> PaymentClassification {
    let ManaCost::Cost { shards, .. } = cost else {
        return PaymentClassification::Unambiguous;
    };
    for shard in shards {
        match shard_to_mana_type(*shard) {
            ShardRequirement::Hybrid(..)
            | ShardRequirement::TwoGenericHybrid(..)
            | ShardRequirement::ColorlessHybrid(..) => {
                return PaymentClassification::NeedsHybridChoice;
            }
            ShardRequirement::Phyrexian(..)
            | ShardRequirement::HybridPhyrexian(..)
            // CR 107.4f: K'rrik-promoted {2/C} carries the Phyrexian-pause
            // shape (mana-vs-life choice). `shard_to_mana_type` never
            // emits this, but if a caller passes a pre-promoted shard
            // through `classify_payment`, surface the right classification.
            | ShardRequirement::TwoGenericHybridPhyrexian(..) => {
                return PaymentClassification::NeedsPhyrexianChoice;
            }
            ShardRequirement::Single(..)
            | ShardRequirement::Snow
            | ShardRequirement::X
            | ShardRequirement::TwoOrMoreColorSource => {}
        }
    }
    PaymentClassification::Unambiguous
}

/// CR 107.4f + CR 118.3: True for shard requirements that carry the Phyrexian
/// mana-vs-life choice — `{C/P}`, hybrid `{C/C/P}`, and the K'rrik-promoted
/// `{2/C/P}`. The payment seams defer these until after strict requirements so
/// each life-vs-mana decision sees the pool that actually remains.
fn is_phyrexian_requirement(req: &ShardRequirement) -> bool {
    matches!(
        req,
        ShardRequirement::Phyrexian(..)
            | ShardRequirement::HybridPhyrexian(..)
            | ShardRequirement::TwoGenericHybridPhyrexian(..)
    )
}

/// CR 107.4f + CR 601.2h: Build the mana demand for auto-tapping after the
/// player has chosen mana or life for each Phyrexian-shaped shard. A shard
/// paid with life must not cause an otherwise-unused mana source to tap.
pub(super) fn mana_cost_for_phyrexian_choices(
    cost: &ManaCost,
    choices: &[ShardChoice],
    life_colors: crate::types::mana::LifePaymentColors,
) -> ManaCost {
    let ManaCost::Cost { shards, generic } = cost else {
        return cost.clone();
    };
    let mut choice_index = 0usize;
    let shards = shards
        .iter()
        .copied()
        .filter(|shard| {
            let requirement = effective_shard_requirement(shard_to_mana_type(*shard), life_colors);
            if !is_phyrexian_requirement(&requirement) {
                return true;
            }
            let keep = !matches!(choices.get(choice_index), Some(ShardChoice::PayLife));
            choice_index += 1;
            keep
        })
        .collect();
    ManaCost::Cost {
        shards,
        generic: *generic,
    }
}

/// CR 107.4f + CR 118.13a: whether `shard` is a printed Phyrexian or hybrid
/// Phyrexian symbol. Read from the raw symbol, never through a payment-only
/// promotion (`effective_shard_requirement`), so a K'rrik-style permission to pay
/// life for colored mana never makes an ordinary colored symbol part of an
/// activation's announcement (CR 601.2b).
pub(crate) fn is_native_phyrexian_shard(shard: ManaCostShard) -> bool {
    matches!(
        shard_to_mana_type(shard),
        ShardRequirement::Phyrexian(..) | ShardRequirement::HybridPhyrexian(..)
    )
}

/// CR 107.4f + CR 119.4: whether some symbol of `cost` can be paid with life —
/// a printed Phyrexian symbol, or a symbol a payment permission (K'rrik, Son of
/// Yawgmoth: "For each {B} in a cost, you may pay 2 life rather than pay that
/// mana.") promotes under `life_colors`, read through the same
/// `effective_shard_requirement` the payer uses.
pub(crate) fn cost_has_life_payable_shard(
    cost: &ManaCost,
    life_colors: crate::types::mana::LifePaymentColors,
) -> bool {
    let ManaCost::Cost { shards, .. } = cost else {
        return false;
    };
    shards.iter().any(|shard| {
        is_phyrexian_requirement(&effective_shard_requirement(
            shard_to_mana_type(*shard),
            life_colors,
        ))
    })
}

/// CR 107.4f + CR 119.4: the least mana that pays `cost` when up to `life_payments` of its
/// symbols are paid with 2 life each: printed Phyrexian symbols, and those a payment
/// permission (K'rrik, Son of Yawgmoth) promotes under `life_colors`. The symbols worth
/// the most mana ({2/B}) are taken first.
pub(crate) fn least_mana_with_life(
    cost: &ManaCost,
    life_colors: crate::types::mana::LifePaymentColors,
    life_payments: u32,
) -> u32 {
    let ManaCost::Cost { shards, .. } = cost else {
        return cost.mana_value();
    };
    let mut life_payable: Vec<u32> = shards
        .iter()
        .filter(|shard| {
            is_phyrexian_requirement(&effective_shard_requirement(
                shard_to_mana_type(**shard),
                life_colors,
            ))
        })
        .map(ManaCostShard::mana_value_contribution)
        .collect();
    life_payable.sort_unstable_by(|a, b| b.cmp(a));
    let by_life: u32 = life_payable
        .iter()
        .take(usize::try_from(life_payments).unwrap_or(usize::MAX))
        .sum();
    cost.mana_value().saturating_sub(by_life)
}

/// CR 107.4f + CR 118.13a + CR 601.2b: the canonical identities — index and raw
/// symbol — of the printed Phyrexian symbols in `cost`, in printed order. These
/// are exactly the symbols whose payment is announced as an ability is proposed.
pub(crate) fn native_phyrexian_shards(cost: &ManaCost) -> Vec<(usize, ManaCostShard)> {
    match cost {
        ManaCost::Cost { shards, .. } => shards
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, shard)| is_native_phyrexian_shard(*shard))
            .collect(),
        ManaCost::NoCost
        | ManaCost::SelfManaCost
        | ManaCost::SelfManaValue
        | ManaCost::SelfManaCostReduced { .. } => Vec::new(),
    }
}

/// CR 601.2b + CR 118.13a + CR 107.4f: the announcement that pays every printed
/// Phyrexian symbol of `cost` with 2 life, keyed by its index in `cost`.
pub(crate) fn all_life_announcement(cost: &ManaCost) -> Vec<ActivationShardChoice> {
    native_phyrexian_shards(cost)
        .into_iter()
        .map(|(shard_index, shard)| ActivationShardChoice {
            shard_index,
            shard,
            choice: ShardChoice::PayLife,
        })
        .collect()
}

/// CR 107.4f: the mana a Phyrexian symbol stands for when it is paid with mana —
/// one mana of its color, or of either color for a hybrid Phyrexian symbol.
/// `None` for every symbol that is not Phyrexian.
pub(crate) fn phyrexian_mana_equivalent(shard: ManaCostShard) -> Option<ManaCostShard> {
    use ManaCostShard as S;
    match shard {
        S::PhyrexianWhite => Some(S::White),
        S::PhyrexianBlue => Some(S::Blue),
        S::PhyrexianBlack => Some(S::Black),
        S::PhyrexianRed => Some(S::Red),
        S::PhyrexianGreen => Some(S::Green),
        S::PhyrexianWhiteBlue => Some(S::WhiteBlue),
        S::PhyrexianWhiteBlack => Some(S::WhiteBlack),
        S::PhyrexianBlueBlack => Some(S::BlueBlack),
        S::PhyrexianBlueRed => Some(S::BlueRed),
        S::PhyrexianBlackRed => Some(S::BlackRed),
        S::PhyrexianBlackGreen => Some(S::BlackGreen),
        S::PhyrexianRedWhite => Some(S::RedWhite),
        S::PhyrexianRedGreen => Some(S::RedGreen),
        S::PhyrexianGreenWhite => Some(S::GreenWhite),
        S::PhyrexianGreenBlue => Some(S::GreenBlue),
        S::White
        | S::Blue
        | S::Black
        | S::Red
        | S::Green
        | S::Colorless
        | S::Snow
        | S::X
        | S::TwoOrMoreColorSource
        | S::WhiteBlue
        | S::WhiteBlack
        | S::BlueBlack
        | S::BlueRed
        | S::BlackRed
        | S::BlackGreen
        | S::RedWhite
        | S::RedGreen
        | S::GreenWhite
        | S::GreenBlue
        | S::TwoWhite
        | S::TwoBlue
        | S::TwoBlack
        | S::TwoRed
        | S::TwoGreen
        | S::ColorlessWhite
        | S::ColorlessBlue
        | S::ColorlessBlack
        | S::ColorlessRed
        | S::ColorlessGreen => None,
    }
}

/// CR 118.13a + CR 601.2b + CR 601.2h: the announcement options for an
/// activation's printed Phyrexian symbols. STRUCTURAL: each symbol may be
/// announced as either payment. Nothing is paid by announcing, and the resources
/// are checked when the total is paid (CR 601.2h; CR 118.3 + CR 119.4), after the
/// CR 601.2g mana-ability opportunity — whose mana abilities can add the mana or,
/// as a side effect, the life (Pristine Talisman). So neither the current pool
/// nor the current life total narrows an option here.
pub(crate) fn native_phyrexian_announcement_options(
    cost: &ManaCost,
) -> Vec<crate::types::game_state::PhyrexianShard> {
    let ManaCost::Cost { shards, .. } = cost else {
        return Vec::new();
    };
    shards
        .iter()
        .enumerate()
        .filter_map(|(shard_index, shard)| {
            let color = match shard_to_mana_type(*shard) {
                ShardRequirement::Phyrexian(color)
                | ShardRequirement::HybridPhyrexian(color, _) => mana_type_to_color_fallback(color),
                ShardRequirement::Single(_)
                | ShardRequirement::Hybrid(..)
                | ShardRequirement::TwoGenericHybrid(_)
                | ShardRequirement::Snow
                | ShardRequirement::TwoOrMoreColorSource
                | ShardRequirement::X
                | ShardRequirement::ColorlessHybrid(_)
                | ShardRequirement::TwoGenericHybridPhyrexian(_) => return None,
            };
            Some(crate::types::game_state::PhyrexianShard {
                shard_index,
                color,
                options: crate::types::game_state::ShardOptions::ManaOrLife,
            })
        })
        .collect()
}

/// CR 118.13a + CR 601.2b: whether `records` is a complete, well-formed
/// announcement for `cost`: exactly one record per printed Phyrexian symbol, each
/// keyed by that symbol's index and carrying that same raw symbol. A duplicate,
/// out-of-range, symbol-mismatched or missing key fails.
pub(crate) fn native_announcement_matches(
    cost: &ManaCost,
    records: &[ActivationShardChoice],
) -> bool {
    let domain = native_phyrexian_shards(cost);
    // With as many records as symbols, one matching record per symbol leaves no
    // room for a duplicate or a stray key.
    domain.len() == records.len()
        && domain.iter().all(|&(index, shard)| {
            let mut keyed = records.iter().filter(|record| record.shard_index == index);
            matches!(keyed.next(), Some(record) if record.shard == shard) && keyed.next().is_none()
        })
}

/// CR 107.4f + CR 601.2b + CR 601.2h: the cost a manually paid activation
/// actually pays once its announcement is bound. A Phyrexian symbol announced as
/// mana becomes the colored (or hybrid) mana it stands for, so only a live
/// payment-only permission can offer life for it; a symbol announced as life
/// keeps its Phyrexian shape and is paid with 2 life. Generic mana and symbol
/// order are unchanged, so every index still names the same printed symbol.
pub(crate) fn native_phyrexian_payment_view(
    cost: &ManaCost,
    native: &[ActivationShardChoice],
) -> ManaCost {
    let ManaCost::Cost { shards, generic } = cost else {
        return cost.clone();
    };
    let shards = shards
        .iter()
        .copied()
        .enumerate()
        .map(|(index, shard)| {
            match native
                .iter()
                .find(|record| record.shard_index == index && record.shard == shard)
                .map(|record| record.choice)
            {
                Some(ShardChoice::PayMana) => phyrexian_mana_equivalent(shard).unwrap_or(shard),
                Some(ShardChoice::PayLife) | None => shard,
            }
        })
        .collect();
    ManaCost::Cost {
        shards,
        generic: *generic,
    }
}

/// CR 601.2f + CR 601.2g + CR 118.13a: the mana component of an activation's
/// SELECTED total — its payment view without the Phyrexian symbols announced as
/// 2 life. Whether this is nonzero is what decides the CR 601.2g mana-ability
/// opportunity; it is read with no payment-only permission, so a K'rrik-style
/// grant never erases the opportunity for colored mana it could later pay.
pub(crate) fn native_selected_mana(cost: &ManaCost, native: &[ActivationShardChoice]) -> ManaCost {
    let view = native_phyrexian_payment_view(cost, native);
    let ManaCost::Cost { shards, generic } = view else {
        return view;
    };
    let shards = shards
        .into_iter()
        .enumerate()
        .filter(|(index, _)| {
            !native
                .iter()
                .any(|record| record.shard_index == *index && record.choice == ShardChoice::PayLife)
        })
        .map(|(_, shard)| shard)
        .collect();
    ManaCost::Cost { shards, generic }
}

/// CR 107.4f + CR 601.2h: the per-symbol choice vector the existing payer
/// consumes for `view` — one entry per Phyrexian-shaped symbol under the LIVE
/// `life_colors`, in printed order — rebuilt from raw-index-keyed records, so a
/// permission gained or lost since a selection never shifts another symbol's
/// choice.
///
/// * a symbol announced as life (`native`) is paid with life;
/// * otherwise the actual selection for that index applies;
/// * a symbol with no selection (newly promoted by a permission gained after the
///   selection) is paid with mana — a new optional grant never spends life
///   silently.
///
/// `None` when a selection is no longer honorable: a record keyed to a symbol
/// the locked cost does not hold, or a life selection for a symbol that is no
/// longer Phyrexian-shaped (its permission was lost) — never converted silently.
pub(crate) fn phyrexian_choice_vector(
    raw: &ManaCost,
    view: &ManaCost,
    life_colors: crate::types::mana::LifePaymentColors,
    native: &[ActivationShardChoice],
    selected: &[ActivationShardChoice],
) -> Option<Vec<ShardChoice>> {
    let (
        ManaCost::Cost {
            shards: raw_shards, ..
        },
        ManaCost::Cost { shards, .. },
    ) = (raw, view)
    else {
        return Some(Vec::new());
    };
    let names_locked_symbol =
        |record: &ActivationShardChoice| raw_shards.get(record.shard_index) == Some(&record.shard);
    if !native.iter().all(names_locked_symbol) || !selected.iter().all(names_locked_symbol) {
        return None;
    }
    let phyrexian_shaped = |index: usize| {
        is_phyrexian_requirement(&effective_shard_requirement(
            shard_to_mana_type(shards[index]),
            life_colors,
        ))
    };
    if selected.iter().any(|record| {
        record.choice == ShardChoice::PayLife && !phyrexian_shaped(record.shard_index)
    }) {
        return None;
    }
    Some(
        (0..shards.len())
            .filter(|&index| phyrexian_shaped(index))
            .map(|index| {
                let announced = native
                    .iter()
                    .find(|record| record.shard_index == index)
                    .map(|record| record.choice);
                if announced == Some(ShardChoice::PayLife) {
                    return ShardChoice::PayLife;
                }
                selected
                    .iter()
                    .find(|record| record.shard_index == index)
                    .map_or(ShardChoice::PayMana, |record| record.choice)
            })
            .collect(),
    )
}

/// CR 107.4f + CR 118.3: Order shard indices so every non-Phyrexian shard is
/// resolved before any Phyrexian-shape shard, mirroring `can_pay_for_spell`'s
/// deferral. Deciding a Phyrexian shard against the pool *after* strict
/// requirements are met stops a contested colored source from being spent on
/// the Phyrexian option and starving a strict shard — e.g. `{B/P}{B}` with one
/// Swamp must spend the black on the strict `{B}` and pay life for `{B/P}`.
/// Phyrexian indices keep their relative order so per-shard `ShardChoice`
/// cursors and `PhyrexianShard` results stay aligned with the printed cost.
/// `None` retains the planner's mana-only treatment of Phyrexian symbols.
/// CR 601.2h + CR 107.4h: costs may be paid in any order. Pay colored/source
/// requirements before Snow so its any-type payment cannot consume the only
/// unit for a later strict requirement. Two-brid symbols follow Snow: their
/// two-generic fallback must not consume the reserved Snow unit (CR 107.4e).
/// Preserve order within each group and ordinary ordering without Snow.
fn payment_shard_order(
    shards: &[ManaCostShard],
    life_colors: Option<crate::types::mana::LifePaymentColors>,
    permission: Option<ManaSpendPolicy>,
) -> Vec<usize> {
    let mut order: Vec<_> = (0..shards.len()).collect();
    let has_snow = shards.contains(&ManaCostShard::Snow);
    let filtered = permission.is_some_and(ManaSpendPolicy::has_filtered_inputs);
    order.sort_by_key(|&i| {
        let is_phyrexian = life_colors.is_some_and(|colors| {
            is_phyrexian_requirement(&effective_shard_requirement(
                shard_to_mana_type(shards[i]),
                colors,
            ))
        });
        // CR 601.2h: Reserve the flexible units for requirements with no
        // native payer before assigning hybrids or two-generic fallbacks.
        let quality_order = if filtered && !is_phyrexian {
            match shard_to_mana_type(shards[i]) {
                ShardRequirement::Single(ManaType::Colorless) => 0,
                ShardRequirement::Single(_) => 1,
                ShardRequirement::Snow => 3,
                ShardRequirement::TwoGenericHybrid(_) => 4,
                ShardRequirement::Hybrid(_, _)
                | ShardRequirement::Phyrexian(_)
                | ShardRequirement::TwoOrMoreColorSource
                | ShardRequirement::X
                | ShardRequirement::ColorlessHybrid(_)
                | ShardRequirement::HybridPhyrexian(_, _)
                | ShardRequirement::TwoGenericHybridPhyrexian(_) => 2,
            }
        } else if !has_snow || is_phyrexian {
            0
        } else {
            match shard_to_mana_type(shards[i]) {
                ShardRequirement::Snow => 1,
                ShardRequirement::TwoGenericHybrid(_) => 2,
                ShardRequirement::Single(_)
                | ShardRequirement::Hybrid(_, _)
                | ShardRequirement::Phyrexian(_)
                | ShardRequirement::TwoOrMoreColorSource
                | ShardRequirement::X
                | ShardRequirement::ColorlessHybrid(_)
                | ShardRequirement::HybridPhyrexian(_, _)
                | ShardRequirement::TwoGenericHybridPhyrexian(_) => 0,
            }
        };
        (is_phyrexian, quality_order)
    });
    order
}

struct RemainingPaymentColorDemand {
    preferred: ColorDemand,
    required: ColorDemand,
    required_colorless: u32,
}

// CR 107.4a + CR 107.4f: distinguish colored requirements from Phyrexian
// mana preferences that may instead use life. Explicit PayMana choices and
// the planner's mana-only view remain required. Read the actual payment order;
// choice indices follow only its Phyrexian-shaped symbols.
fn remaining_payment_color_demand(
    shards: &[ManaCostShard],
    remaining_order: &[usize],
    life_colors: Option<crate::types::mana::LifePaymentColors>,
    phyrexian_choices: Option<&[ShardChoice]>,
) -> RemainingPaymentColorDemand {
    let mut demand = RemainingPaymentColorDemand {
        preferred: [0; 5],
        required: [0; 5],
        required_colorless: 0,
    };
    let mut choice_cursor = 0;
    for &index in remaining_order {
        let is_phyrexian = life_colors.is_some_and(|colors| {
            is_phyrexian_requirement(&effective_shard_requirement(
                shard_to_mana_type(shards[index]),
                colors,
            ))
        });
        let choice = if is_phyrexian {
            let choice = phyrexian_choices.and_then(|choices| choices.get(choice_cursor));
            choice_cursor += 1;
            if choice == Some(&ShardChoice::PayLife) {
                continue;
            }
            choice
        } else {
            None
        };
        // CR 107.4c/e: WUBRG omits colorless. Reserve the C alternative of a
        // hybrid too, matching the colored reserve's conservative both-halves policy.
        if matches!(
            shard_to_mana_type(shards[index]),
            ShardRequirement::Single(ManaType::Colorless) | ShardRequirement::ColorlessHybrid(_)
        ) {
            demand.required_colorless += 1;
        }
        accumulate_shard_demand(&mut demand.preferred, shards[index]);
        if !is_phyrexian || choice == Some(&ShardChoice::PayMana) {
            accumulate_shard_demand(&mut demand.required, shards[index]);
        }
    }
    demand
}

/// Check if the pool can pay the cost, respecting mana restrictions when `spell` is provided.
///
/// CR 106.6: Some abilities that produce mana restrict how that mana can be spent.
/// When `spell` is `Some`, restricted mana (e.g., "only for creature spells") is only
/// counted if the restriction permits the given spell. When `None`, all mana is eligible.
///
/// CR 118.14 + CR 609.4b: the typed permission relaxes colored requirements;
/// only AnyTypeOrColor also relaxes a colorless requirement.
///
/// CR 107.4f + CR 118.3 + CR 119.8: `max_life_payments` caps the number of
/// Phyrexian shards that can be satisfied by paying 2 life. Callers compute this
/// from the prospective caster's life total and CantLoseLife status (see
/// [`crate::game::life_costs::can_pay_life_cost`]); pool-only contexts pass 0.
/// When a Phyrexian shard's mana option is unavailable, one payment is consumed
/// from the budget; if the budget is exhausted, the cost can't be paid.
pub fn can_pay_for_spell(
    pool: &ManaPool,
    cost: &ManaCost,
    spell: Option<&PaymentContext<'_>>,
    permissions: crate::types::mana::CostPermissionContext,
) -> bool {
    // CR 601.2h: A cost is payable only when the atomic selector can produce a
    // complete payment; partial payments are not allowed.
    // CR 118.3a: The selected mana units are only previewed here. The caller's
    // pool is not mutated until the committed payment removes those exact units.
    select_mana_payment_with_life_budget(
        pool,
        cost,
        None,
        spell,
        permissions.mana_spend_permission,
        None,
        permissions.life_colors,
        &[],
        Some(usize::try_from(permissions.max_life).unwrap_or(usize::MAX)),
    )
    .is_ok_and(|(_, life_payments)| life_payments.len() <= permissions.max_life as usize)
}

/// Pay a mana cost from the pool (CR 601.2h).
///
/// CR 601.2h: The player pays the total cost. Partial payments are not allowed.
/// Unpayable costs can't be paid.
///
/// Pool-level arithmetic only — the ability-cost payment authority
/// (`game/costs.rs::pay_cost`, see `.planning/cost-payment-unification/`)
/// sits above this and owns `AbilityCost` dispatch.
pub fn pay_from_pool(
    pool: &mut ManaPool,
    cost: &ManaCost,
) -> Result<(Vec<ManaUnit>, Vec<LifePayment>), PaymentError> {
    pay_cost_with_demand(pool, cost, None, None, None)
}

/// CR 601.2g: Simulate paying `cost` from a clone of `pool` and return the
/// residual cost the pool cannot cover. The auto-tap planner consults this so
/// floating mana (e.g. a pre-tapped Sol Ring) isn't double-counted by tapping
/// additional sources for shards the pool already satisfies.
///
/// This is the dry-run twin of `pay_cost_with_demand_and_choices`: it mirrors
/// that function's shard-by-shard eligibility checks against a scratch pool,
/// but records unmet shards into a new `ManaCost` instead of erroring on
/// shortfall. `spell`/`mana_spend_permission` gate eligibility as the real payment
/// does — restricted mana the spell can't use stays in the pool and the shard
/// stays in the residual.
///
/// Returns `ManaCost::NoCost` when the pool fully covers the cost so callers
/// can short-circuit.
pub(crate) fn reduce_cost_by_pool(
    pool: &ManaPool,
    cost: &ManaCost,
    spell: Option<&PaymentContext<'_>>,
    mana_spend_permission: Option<ManaSpendPolicy>,
    demand: Option<&ColorDemand>,
) -> ManaCost {
    if !holds_typed_only(pool) {
        return reduce_cost_by_pool_with_fundability(
            pool,
            cost,
            spell,
            mana_spend_permission,
            demand,
            None,
        );
    }
    // CR 106.6 + CR 107.4e: a greedy hybrid half can spend mana the generic
    // portion needs and leave mana that can't pay it, reporting a payable cost
    // as owed. Search the halves for the residual that owes least.
    least_residual(
        0,
        |_| true,
        |accepts| {
            reduce_cost_by_pool_with_fundability(
                pool,
                cost,
                spell,
                mana_spend_permission,
                demand,
                Some(ResidualSearch {
                    accepts,
                    defer: SymbolDeferral::FlexibleSymbols,
                }),
            )
        },
    )
    .unwrap_or_else(|| cost.clone())
}

/// CR 601.2g + CR 601.2h: Of the residuals `search` offers, the one with the
/// least mana value among those `admits` allows; the first offered wins a tie.
/// The search ends at an admitted residual that owes no more than `floor`.
pub(crate) fn least_residual(
    floor: u32,
    admits: impl Fn(&ManaCost) -> bool,
    search: impl FnOnce(&dyn Fn(&ManaCost) -> bool) -> ManaCost,
) -> Option<ManaCost> {
    let least: std::cell::RefCell<Option<ManaCost>> = std::cell::RefCell::new(None);
    let accepts = |residual: &ManaCost| {
        let improves = least
            .borrow()
            .as_ref()
            .is_none_or(|best| residual.mana_value() < best.mana_value());
        if improves && admits(residual) {
            *least.borrow_mut() = Some(residual.clone());
        }
        residual.mana_value() <= floor && least.borrow().as_ref() == Some(residual)
    };
    // A cost with nothing to choose is reduced without asking `accepts`.
    let searched = search(&accepts);
    accepts(&searched);
    least.into_inner()
}

/// Asks whether the rest of the board can fund a whole-cost residual while the
/// reducer chooses what the pool pays.
#[derive(Clone, Copy)]
pub(crate) struct ResidualSearch<'a> {
    pub(crate) accepts: &'a dyn Fn(&ManaCost) -> bool,
    pub(crate) defer: SymbolDeferral,
}

/// CR 601.2g + CR 601.2h: The symbols a residual search may leave for a source
/// that is still to be activated although the pool could pay them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SymbolDeferral {
    /// Hybrid symbols, and typed symbols under a permission that lets only some
    /// mana substitute.
    FlexibleSymbols,
    /// Every symbol a source of typed-only mana could pay. {S} and {Z} are not
    /// among them.
    TypedSymbols,
}

/// CR 106.6 + CR 601.2g + CR 601.2h: Leaves typed symbols to an untapped source
/// whose mana can't pay generic costs, so the pool can pay the generic portion.
/// `None` when no such residual is fundable, or when every component of `cost`
/// is one that mana can pay.
pub(crate) fn reduce_cost_deferring_typed_symbols(
    pool: &ManaPool,
    cost: &ManaCost,
    spell: Option<&PaymentContext<'_>>,
    mana_spend_permission: Option<ManaSpendPolicy>,
    demand: Option<&ColorDemand>,
    accepts: &dyn Fn(&ManaCost) -> bool,
) -> Option<ManaCost> {
    let ManaCost::Cost { shards, generic } = cost else {
        return None;
    };
    let has_generic_component = *generic > 0
        || shards.iter().any(|&shard| match shard_to_mana_type(shard) {
            ShardRequirement::TwoGenericHybrid(_)
            | ShardRequirement::TwoGenericHybridPhyrexian(_)
            | ShardRequirement::Snow
            | ShardRequirement::TwoOrMoreColorSource
            | ShardRequirement::X => true,
            ShardRequirement::Single(_)
            | ShardRequirement::Hybrid(_, _)
            | ShardRequirement::ColorlessHybrid(_)
            | ShardRequirement::Phyrexian(_)
            | ShardRequirement::HybridPhyrexian(_, _) => false,
        });
    if pool.is_empty() || !has_generic_component {
        return None;
    }
    let residual = reduce_cost_by_pool_with_fundability(
        pool,
        cost,
        spell,
        mana_spend_permission,
        demand,
        Some(ResidualSearch {
            accepts,
            defer: SymbolDeferral::TypedSymbols,
        }),
    );
    accepts(&residual).then_some(residual)
}

pub(crate) fn reduce_cost_by_pool_with_fundability(
    pool: &ManaPool,
    cost: &ManaCost,
    spell: Option<&PaymentContext<'_>>,
    mana_spend_permission: Option<ManaSpendPolicy>,
    demand: Option<&ColorDemand>,
    fundable: Option<ResidualSearch<'_>>,
) -> ManaCost {
    #[cfg(test)]
    let work_root = HybridWorkRoot::reducer(
        cost,
        if fundable.is_some() {
            ReductionFunding::RequireFundable
        } else {
            ReductionFunding::Unconstrained
        },
    );
    let (shards, generic) = match cost {
        ManaCost::NoCost
        | ManaCost::SelfManaCost
        | ManaCost::SelfManaValue
        | ManaCost::SelfManaCostReduced { .. } => {
            #[cfg(test)]
            work_root.residual(cost);
            return cost.clone();
        }
        ManaCost::Cost { shards, generic } => (shards, *generic),
    };

    let order = payment_shard_order(shards, None, mana_spend_permission);
    let defers_typed_symbols =
        fundable.is_some_and(|search| search.defer == SymbolDeferral::TypedSymbols);
    let mut memo = (defers_typed_symbols
        || fundable.is_some()
            && (mana_spend_permission.is_none()
                || mana_spend_permission.is_some_and(ManaSpendPolicy::has_filtered_inputs))
            // CR 106.6 + CR 107.4e: with such mana in the pool, a symbol also
            // branches over generic payers and permitted substitutes.
            && (holds_typed_only(pool)
                || shards.iter().any(|&shard| {
                    let requirement = shard_to_mana_type(shard);
                    if let Some((SearchedSymbol::Typed(color), policy)) =
                        residual_searched_symbol(&requirement, mana_spend_permission, pool)
                    {
                        return pool.count_where(|unit| {
                            policy.accepts(unit.color, color) && spell_permits_unit(spell, unit)
                        }) > 0;
                    }
                    hybrid_halves(requirement).is_some_and(|(a, b)| {
                        pool.count_where(|unit| {
                            is_eligible_color_unit(unit, a, spell)
                                || is_eligible_color_unit(unit, b, spell)
                        }) > 0
                    })
                })))
    .then(|| HybridResidualMemo::new(pool, &order));
    let residual = reduce_cost_by_pool_from(
        pool,
        PaymentContinuation {
            shards,
            generic,
            order: &order,
            next_position: 0,
            quality_demand: SourceQualityDemand::from_shards(shards),
        },
        spell,
        mana_spend_permission,
        demand,
        &[],
        fundable,
        &mut memo,
    );
    #[cfg(test)]
    work_root.residual(&residual);
    residual
}

/// The original cost and traversal at a source-quality selection seam. Keeping
/// raw indices also preserves hybrid memo lookahead and explicit choice order.
#[derive(Clone, Copy)]
struct PaymentContinuation<'a> {
    shards: &'a [ManaCostShard],
    generic: u32,
    order: &'a [usize],
    next_position: usize,
    quality_demand: SourceQualityDemand,
}

/// Only the properties read by the pool payment searches. Actual units retain
/// their source, grants, expiry and pip; neither memo ever returns those units.
#[derive(PartialEq, Eq)]
struct PaymentClass {
    color: ManaType,
    supertype: Option<crate::types::mana::ManaSupertype>,
    source_color_capability: super::mana_sources::SourceColorCapability,
    restrictions: Vec<ManaRestriction>,
}

impl From<&ManaShape> for PaymentClass {
    fn from(shape: &ManaShape) -> Self {
        let ManaShape {
            color,
            source_id: _,
            supertype,
            source_could_produce_two_or_more_colors,
            restrictions,
            grants: _,
            expiry: _,
        } = shape;
        Self {
            color: *color,
            supertype: *supertype,
            source_color_capability: (*source_could_produce_two_or_more_colors).into(),
            restrictions: restrictions.clone(),
        }
    }
}

/// Whether the pool payment searches cannot tell units of these shapes apart.
pub(crate) fn interchangeable(a: &ManaShape, b: &ManaShape) -> bool {
    PaymentClass::from(a) == PaymentClass::from(b)
}

#[derive(Default)]
struct PaymentClasses(Vec<PaymentClass>);

impl PaymentClasses {
    fn from_pool(pool: &ManaPool) -> Self {
        let mut classes = Self::default();
        for (shape, _) in pool.shapes() {
            classes.ordinal(shape);
        }
        classes
    }

    fn ordinal(&mut self, shape: &ManaShape) -> usize {
        let class = PaymentClass::from(shape);
        if let Some(index) = self.0.iter().position(|existing| *existing == class) {
            index
        } else {
            let index = self.0.len();
            self.0.push(class);
            index
        }
    }

    fn pool_key(&mut self, pool: &ManaPool, pins: &[ManaPipId]) -> PaymentPoolKey {
        let mut counts: Vec<(usize, usize)> = Vec::new();
        for (shape, count) in pool.shapes() {
            let ordinal = self.ordinal(shape);
            if let Some((_, total)) = counts.iter_mut().find(|(class, _)| *class == ordinal) {
                *total += count;
            } else if count > 0 {
                counts.push((ordinal, count));
            }
        }
        counts.sort_unstable();
        let mut pinned = Vec::new();
        if !pins.is_empty() {
            for unit in pool.units() {
                let (shape, pip) = unit.into_shape_and_pip();
                if pins.contains(&pip) {
                    pinned.push((self.ordinal(&shape), pip));
                }
            }
            pinned.sort_unstable();
        }
        PaymentPoolKey {
            counts,
            pinned,
            ordered: None,
        }
    }

    fn ordered_pool(
        &mut self,
        pool: &ManaPool,
        pins: &[ManaPipId],
    ) -> Vec<(usize, Option<ManaPipId>)> {
        pool.units()
            .map(|unit| {
                let (shape, pip) = unit.into_shape_and_pip();
                (self.ordinal(&shape), pins.contains(&pip).then_some(pip))
            })
            .collect()
    }
}

/// Sparse append-only class ordinals do not encode dictionary growth. Order is
/// retained only when the continuation can observe slot-first spending.
#[derive(Debug, PartialEq, Eq, Hash)]
struct PaymentPoolKey {
    counts: Vec<(usize, usize)>,
    pinned: Vec<(usize, ManaPipId)>,
    ordered: Option<Vec<(usize, Option<ManaPipId>)>>,
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct FailedPaymentKey {
    next_position: usize,
    colors: (ManaType, ManaType),
    quality_demand: SourceQualityDemand,
    choice_cursor: usize,
    max_life_payments: Option<usize>,
    preferred_hybrid_colors: Vec<(ManaType, ManaType, ManaType)>,
    pool: PaymentPoolKey,
}

/// One immutable-context proof only; successful branches are never cached.
#[derive(Default)]
struct FailedPaymentStates {
    classes: Option<PaymentClasses>,
    failed: HashSet<FailedPaymentKey>,
}

impl FailedPaymentStates {
    #[allow(clippy::too_many_arguments)]
    fn key(
        &mut self,
        continuation: PaymentContinuation<'_>,
        pool: &ManaPool,
        colors: (ManaType, ManaType),
        pins: &[ManaPipId],
        choice_cursor: usize,
        preferences: &[(ManaType, ManaType, ManaType)],
        max_life_payments: Option<usize>,
        spell: Option<&PaymentContext<'_>>,
        mana_spend_permission: Option<ManaSpendPolicy>,
        life_colors: crate::types::mana::LifePaymentColors,
    ) -> FailedPaymentKey {
        let classes = self
            .classes
            .get_or_insert_with(|| PaymentClasses::from_pool(pool));
        let mut pool_key = classes.pool_key(pool, pins);
        if !continuation.pool_order_is_irrelevant(spell, mana_spend_permission, Some(life_colors)) {
            pool_key.ordered = Some(classes.ordered_pool(pool, pins));
        }
        FailedPaymentKey {
            next_position: continuation.next_position,
            colors,
            quality_demand: continuation.quality_demand,
            choice_cursor,
            max_life_payments,
            preferred_hybrid_colors: preferences.to_vec(),
            pool: pool_key,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct HybridResidualKey {
    next_position: usize,
    quality_demand: SourceQualityDemand,
    pool: PaymentPoolKey,
    unpaid_gaps: Vec<Vec<ManaCostShard>>,
}

struct HybridResidualMemo {
    classes: PaymentClasses,
    position_by_raw_index: Vec<usize>,
    results: HashMap<HybridResidualKey, ManaCost>,
}

impl HybridResidualMemo {
    fn new(pool: &ManaPool, order: &[usize]) -> Self {
        let mut position_by_raw_index = vec![0; order.len()];
        for (position, &raw_index) in order.iter().enumerate() {
            position_by_raw_index[raw_index] = position;
        }
        Self {
            classes: PaymentClasses::from_pool(pool),
            position_by_raw_index,
            results: HashMap::new(),
        }
    }

    fn key(
        &mut self,
        pool: &ManaPool,
        continuation: PaymentContinuation<'_>,
        prefix: &[Option<ManaCostShard>],
        spell: Option<&PaymentContext<'_>>,
        mana_spend_permission: Option<ManaSpendPolicy>,
        demand: Option<&ColorDemand>,
    ) -> HybridResidualKey {
        let mut pool_key = self.classes.pool_key(pool, &[]);
        if !continuation.pool_order_is_irrelevant(spell, mana_spend_permission, None)
            || continuation.has_mixed_demanded_color(pool, spell, demand)
        {
            pool_key.ordered = Some(self.classes.ordered_pool(pool, &[]));
        }
        // Future raw indices separate gaps. Paid prefix slots disappear only
        // inside their gap, so every future continuation flattens identically.
        let mut unpaid_gaps = vec![Vec::new()];
        for (raw_index, &position) in self.position_by_raw_index.iter().enumerate() {
            if position >= continuation.next_position {
                unpaid_gaps.push(Vec::new());
            } else if let Some(Some(shard)) = prefix.get(raw_index) {
                unpaid_gaps.last_mut().unwrap().push(*shard);
            }
        }
        HybridResidualKey {
            next_position: continuation.next_position,
            quality_demand: continuation.quality_demand,
            pool: pool_key,
            unpaid_gaps,
        }
    }
}

impl PaymentContinuation<'_> {
    /// CR 106.6 + CR 107.4b + CR 107.4e + CR 107.4f + CR 107.4h:
    /// ordinary type payments followed by
    /// unrestricted generic payment cannot distinguish same-type eligible
    /// units. Quality, two-generic and restricted-X stages can observe order.
    /// Mana that can't pay generic costs is distinguished by its restrictions,
    /// which `PaymentClass` holds, not by its slot.
    fn pool_order_is_irrelevant(
        self,
        spell: Option<&PaymentContext<'_>>,
        mana_spend_permission: Option<ManaSpendPolicy>,
        life_colors: Option<crate::types::mana::LifePaymentColors>,
    ) -> bool {
        if self.quality_demand != SourceQualityDemand::default()
            || mana_spend_permission.is_some()
            || matches!(spell, Some(PaymentContext::Spell(meta))
                if meta.spend_only_on_x_colors.is_some()
                    && self.generic.min(meta.spend_only_on_x_generic_count) > 0)
        {
            return false;
        }
        self.order[self.next_position..].iter().all(|&index| {
            let requirement = shard_to_mana_type(self.shards[index]);
            let requirement = match life_colors {
                Some(colors) => effective_shard_requirement(requirement, colors),
                None => requirement,
            };
            match requirement {
                ShardRequirement::Single(_)
                | ShardRequirement::Hybrid(_, _)
                | ShardRequirement::ColorlessHybrid(_)
                | ShardRequirement::Phyrexian(_)
                | ShardRequirement::HybridPhyrexian(_, _)
                | ShardRequirement::X => true,
                ShardRequirement::Snow
                | ShardRequirement::TwoOrMoreColorSource
                | ShardRequirement::TwoGenericHybrid(_)
                | ShardRequirement::TwoGenericHybridPhyrexian(_) => false,
            }
        })
    }

    /// CR 118.10 + CR 702.51a: a hard outer reserve distinguishes a real
    /// colored unit from an eligible convoke stand-in of that same color.
    /// Soft hand demand in the payer is not this reserve.
    fn has_mixed_demanded_color(
        self,
        pool: &ManaPool,
        spell: Option<&PaymentContext<'_>>,
        demand: Option<&ColorDemand>,
    ) -> bool {
        let Some(demand) = demand.filter(|_| self.generic > 0) else {
            return false;
        };
        [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ]
        .into_iter()
        .zip(demand)
        .any(|(color, &reserved)| {
            reserved > 0
                && pool.count_where(|unit| {
                    is_eligible_color_unit(unit, color, spell) && unit.is_convoke_payment()
                }) > 0
                && pool.count_where(|unit| {
                    is_eligible_color_unit(unit, color, spell) && !unit.is_convoke_payment()
                }) > 0
                && self.order[self.next_position..].iter().any(|&index| {
                    match shard_to_mana_type(self.shards[index]) {
                        ShardRequirement::Single(required)
                        | ShardRequirement::Phyrexian(required) => required == color,
                        ShardRequirement::Hybrid(a, b)
                        | ShardRequirement::HybridPhyrexian(a, b) => a == color || b == color,
                        ShardRequirement::ColorlessHybrid(required) => required == color,
                        ShardRequirement::Snow
                        | ShardRequirement::TwoOrMoreColorSource
                        | ShardRequirement::TwoGenericHybrid(_)
                        | ShardRequirement::TwoGenericHybridPhyrexian(_)
                        | ShardRequirement::X => false,
                    }
                })
        })
    }

    /// CR 107.4b + CR 107.4e + CR 107.4f + CR 118.3 + CR 118.10: a necessary mana count,
    /// including this mana-paid hybrid. Automatic life choices need no mana.
    /// Eligibility, exact colors, Snow, Z, pins and life still use the payer.
    fn minimum_mana_units(
        self,
        choices: Option<&[ShardChoice]>,
        life_colors: crate::types::mana::LifePaymentColors,
        mut choice_cursor: usize,
    ) -> usize {
        let mut minimum = usize::try_from(self.generic)
            .unwrap_or(usize::MAX)
            .saturating_add(1);
        for &index in &self.order[self.next_position..] {
            let required = match effective_shard_requirement(
                shard_to_mana_type(self.shards[index]),
                life_colors,
            ) {
                ShardRequirement::Single(_)
                | ShardRequirement::Hybrid(_, _)
                | ShardRequirement::ColorlessHybrid(_)
                | ShardRequirement::TwoGenericHybrid(_)
                | ShardRequirement::Snow
                | ShardRequirement::TwoOrMoreColorSource => true,
                ShardRequirement::X => false,
                ShardRequirement::Phyrexian(_)
                | ShardRequirement::HybridPhyrexian(_, _)
                | ShardRequirement::TwoGenericHybridPhyrexian(_) => {
                    let choice = choices.and_then(|choices| choices.get(choice_cursor));
                    if choice.is_some() {
                        choice_cursor += 1;
                    }
                    matches!(choice, Some(ShardChoice::PayMana))
                }
            };
            minimum = minimum.saturating_add(usize::from(required));
        }
        minimum
    }

    /// CR 107.4e + CR 107.4h + CR 106.6: retain the eligible units needed
    /// later, while letting surplus pay a hybrid without consuming Snow.
    fn hybrid_color(
        self,
        pool: &ManaPool,
        preferred: ManaType,
        alternative: ManaType,
        spell: Option<&PaymentContext<'_>>,
        pins: &[ManaPipId],
    ) -> ManaType {
        if self
            .quality_demand
            .hybrid_color(pool, preferred, alternative, spell, pins)
            == preferred
        {
            return preferred;
        }
        let future = remaining_payment_color_demand(
            self.shards,
            &self.order[self.next_position..],
            None,
            None,
        );
        let color_reserve = mana_type_to_demand_index(alternative)
            .map_or(future.required_colorless, |index| future.preferred[index])
            as usize;
        let restricted_x_wanted = self.generic > 0
            && matches!(spell,
            Some(PaymentContext::Spell(meta)) if meta.spend_only_on_x_generic_count > 0
                && meta.spend_only_on_x_colors.as_ref().is_some_and(|colors|
                    colors.iter().any(|&color| ManaType::from(color) == alternative)));
        if restricted_x_wanted {
            return preferred;
        }
        if color_reserve == 0 {
            return alternative;
        }

        // CR 106.6: use the existing payer to identify which eligible unit
        // this alternative spends, then count the future color's remainder.
        let mut remaining = pool.clone();
        if spend_eligible(
            &mut remaining,
            alternative,
            spell,
            pins,
            self.quality_demand,
            ManaCostComponent::Typed,
        )
        .is_none()
        {
            return preferred;
        }
        if remaining.count_where(|unit| is_eligible_color_unit(unit, alternative, spell))
            >= color_reserve
        {
            alternative
        } else {
            preferred
        }
    }

    /// CR 107.4e + CR 106.6 + CR 601.2h: choose an eligible hybrid half
    /// together with its complete suffix, using this same payment traversal.
    /// Commit the successful suffix once.
    #[allow(clippy::too_many_arguments)]
    fn pay_hybrid_and_suffix(
        self,
        pool: &mut ManaPool,
        colors: (ManaType, ManaType),
        hand_demand: Option<&ColorDemand>,
        spell: Option<&PaymentContext<'_>>,
        mana_spend_permission: Option<ManaSpendPolicy>,
        phyrexian_choices: Option<&[ShardChoice]>,
        life_colors: crate::types::mana::LifePaymentColors,
        pins: &[ManaPipId],
        choice_cursor: usize,
        preferred_hybrid_colors: &[(ManaType, ManaType, ManaType)],
        max_life_payments: Option<usize>,
        failed_states: &mut FailedPaymentStates,
    ) -> Result<(Vec<ManaUnit>, Vec<LifePayment>), PaymentError> {
        #[cfg(test)]
        record_hybrid_work(HybridWorkEvent::PaymentEntry);
        if pool.count_where(|unit| spell_permits_unit(spell, unit))
            < self.minimum_mana_units(phyrexian_choices, life_colors, choice_cursor)
        {
            #[cfg(test)]
            record_hybrid_work(HybridWorkEvent::CountRejection);
            return Err(PaymentError::InsufficientMana);
        }
        failed_states
            .classes
            .get_or_insert_with(|| PaymentClasses::from_pool(pool));
        let key = (!failed_states.failed.is_empty()).then(|| {
            failed_states.key(
                self,
                pool,
                colors,
                pins,
                choice_cursor,
                preferred_hybrid_colors,
                max_life_payments,
                spell,
                mana_spend_permission,
                life_colors,
            )
        });
        if key
            .as_ref()
            .is_some_and(|key| failed_states.failed.contains(key))
        {
            #[cfg(test)]
            record_hybrid_work(HybridWorkEvent::FailedKeyHit);
            return Err(PaymentError::InsufficientMana);
        }
        let mut failure = PaymentError::InsufficientMana;
        // CR 107.4e + CR 118.3a: pins prioritize eligible units, not a
        // particular hybrid shard. Keep the other half as a payable fallback.
        let preferred_pin = mana_spend_permission
            .filter(|policy| policy.has_filtered_inputs())
            .and_then(|policy| {
                pool.first_pinned_where(pins, |unit| {
                    !unit.is_convoke_payment()
                        && spell_permits_unit(spell, unit)
                        && self.quality_demand.preserves_after(pool, unit, spell)
                        && (policy.accepts(unit.color, colors.0)
                            || policy.accepts(unit.color, colors.1))
                })
            })
            .map(|(_, unit)| unit.color);
        let colors_to_try = preferred_pin.into_iter().chain(
            hybrid_payment_colors(colors, mana_spend_permission)
                .filter(|&color| Some(color) != preferred_pin),
        );
        for color in colors_to_try {
            let mut remaining = pool.clone();
            #[cfg(test)]
            record_hybrid_work(HybridWorkEvent::PaymentAlternativeClone);
            let Some(unit) = spend_hybrid_color(
                &mut remaining,
                color,
                colors,
                spell,
                pins,
                self.quality_demand,
            ) else {
                continue;
            };
            let mut preferences = preferred_hybrid_colors.to_vec();
            if color == colors.0 || color == colors.1 {
                remember_hybrid_payment_color(&mut preferences, colors.0, colors.1, color);
            }
            match pay_cost_with_demand_and_choices_from(
                &mut remaining,
                self,
                hand_demand,
                spell,
                mana_spend_permission,
                phyrexian_choices,
                life_colors,
                pins,
                choice_cursor,
                preferences,
                max_life_payments,
                failed_states,
            ) {
                Ok((mut spent, life))
                    if max_life_payments.is_none_or(|limit| life.len() <= limit) =>
                {
                    spent.insert(0, unit);
                    *pool = remaining;
                    return Ok((spent, life));
                }
                Err(error) => failure = error,
                Ok(_) => {}
            }
        }
        if failure == PaymentError::InsufficientMana {
            let key = key.unwrap_or_else(|| {
                failed_states.key(
                    self,
                    pool,
                    colors,
                    pins,
                    choice_cursor,
                    preferred_hybrid_colors,
                    max_life_payments,
                    spell,
                    mana_spend_permission,
                    life_colors,
                )
            });
            failed_states.failed.insert(key);
        }
        Err(failure)
    }

    /// CR 106.6 + CR 118.3a + CR 609.4b: choose the mana for one symbol together
    /// with its complete suffix. The ordinary choice is tried first, and the
    /// pool changes only when the whole suffix is paid.
    #[allow(clippy::too_many_arguments)]
    fn pay_symbol_and_suffix(
        self,
        pool: &mut ManaPool,
        symbol: SearchedSymbol,
        hand_demand: Option<&ColorDemand>,
        spell: Option<&PaymentContext<'_>>,
        mana_spend_permission: Option<ManaSpendPolicy>,
        phyrexian_choices: Option<&[ShardChoice]>,
        life_colors: crate::types::mana::LifePaymentColors,
        pins: &[ManaPipId],
        choice_cursor: usize,
        preferred_hybrid_colors: &[(ManaType, ManaType, ManaType)],
        max_life_payments: Option<usize>,
        failed_states: &mut FailedPaymentStates,
    ) -> Result<(Vec<ManaUnit>, Vec<LifePayment>), PaymentError> {
        let (SearchedSymbol::Typed(color) | SearchedSymbol::TypedOrTwoGeneric(color)) = symbol;
        let key = failed_states.key(
            self,
            pool,
            (color, color),
            pins,
            choice_cursor,
            preferred_hybrid_colors,
            max_life_payments,
            spell,
            mana_spend_permission,
            life_colors,
        );
        if failed_states.failed.contains(&key) {
            return Err(PaymentError::InsufficientMana);
        }
        let finish = |mut branch: ManaPool, first: ManaUnit, second: Option<ManaUnit>| {
            let (suffix_spent, suffix_life) = pay_cost_with_demand_and_choices_from(
                &mut branch,
                self,
                hand_demand,
                spell,
                mana_spend_permission,
                phyrexian_choices,
                life_colors,
                pins,
                choice_cursor,
                preferred_hybrid_colors.to_vec(),
                max_life_payments,
                failed_states,
            )
            .ok()?;
            let mut spent = vec![first];
            spent.extend(second);
            spent.extend(suffix_spent);
            Some((branch, spent, suffix_life))
        };
        let paid = find_symbol_payment(
            pool,
            symbol,
            mana_spend_permission.unwrap_or_default(),
            spell,
            pins,
            self.quality_demand,
            finish,
        );
        let Some((branch, spent, life)) = paid else {
            failed_states.failed.insert(key);
            return Err(PaymentError::InsufficientMana);
        };
        *pool = branch;
        Ok((spent, life))
    }

    /// Use the production continuation for the simulated payment prefix too.
    /// An incomplete pool keeps its existing preferred color.
    #[allow(clippy::too_many_arguments)]
    fn hybrid_color_for_preview(
        self,
        pool: &ManaPool,
        colors: (ManaType, ManaType),
        spell: Option<&PaymentContext<'_>>,
        mana_spend_permission: Option<ManaSpendPolicy>,
        life_colors: crate::types::mana::LifePaymentColors,
        life_budget: u32,
        preferred_hybrid_colors: &mut Vec<(ManaType, ManaType, ManaType)>,
    ) -> ManaType {
        #[cfg(test)]
        let _work_attempt = HybridWorkRoot::payment("preview", self);
        let color = self
            .pay_hybrid_and_suffix(
                &mut pool.clone(),
                colors,
                None,
                spell,
                mana_spend_permission,
                None,
                life_colors,
                &[],
                0,
                preferred_hybrid_colors,
                Some(usize::try_from(life_budget).unwrap_or(usize::MAX)),
                &mut FailedPaymentStates::default(),
            )
            .ok()
            .and_then(|(spent, _)| spent.first().map(|unit| unit.color))
            .unwrap_or(colors.0);
        if color == colors.0 || color == colors.1 {
            remember_hybrid_payment_color(preferred_hybrid_colors, colors.0, colors.1, color);
        }
        color
    }

    /// CR 601.2h + CR 107.4f: necessary bounds before testing a Z allocation.
    /// Availability probes reserve the mandatory source qualities, including
    /// the current Z. They may overestimate other shared mana, but cannot prove a payment.
    /// Only the actual continuation can do that. Optional life costs require
    /// no mandatory mana; unavoidable life gives the search a lower bound.
    fn minimum_life_after_z(
        self,
        pool: &ManaPool,
        spell: Option<&PaymentContext<'_>>,
        permission: Option<ManaSpendPolicy>,
        choices: Option<&[ShardChoice]>,
        life_colors: crate::types::mana::LifePaymentColors,
    ) -> Option<usize> {
        let quality = SourceQualityDemand {
            multicolor: self.quality_demand.multicolor + 1,
            ..self.quality_demand
        };
        let mut spare = pool.clone();
        spare.retain_shapes(|unit| quality.preserves_after(pool, unit, spell));
        let color_available =
            |color| sim_phyrexian_mana_available(&spare, spell, permission, color);
        let two_generic_available = || {
            let mut probe = spare.clone();
            spend_generic_eligible(&mut probe, spell, None, &[]).is_some()
                && spend_generic_eligible(&mut probe, spell, None, &[]).is_some()
        };
        let mut minimum_units = self.generic as usize + 1;
        let mut minimum_life = 0;
        let mut choice_cursor = 0;
        for &idx in &self.order[self.next_position..] {
            let requirement =
                effective_shard_requirement(shard_to_mana_type(self.shards[idx]), life_colors);
            let mana_available = match requirement {
                ShardRequirement::Single(color) => {
                    if !sim_phyrexian_mana_available(&spare, spell, permission, color) {
                        return None;
                    }
                    minimum_units += 1;
                    continue;
                }
                ShardRequirement::Hybrid(a, b) => {
                    if !color_available(a) && !color_available(b) {
                        return None;
                    }
                    minimum_units += 1;
                    continue;
                }
                ShardRequirement::ColorlessHybrid(color) => {
                    if !color_available(ManaType::Colorless) && !color_available(color) {
                        return None;
                    }
                    minimum_units += 1;
                    continue;
                }
                ShardRequirement::TwoGenericHybrid(color) => {
                    if !color_available(color) && !two_generic_available() {
                        return None;
                    }
                    minimum_units += 1;
                    continue;
                }
                ShardRequirement::Snow | ShardRequirement::TwoOrMoreColorSource => {
                    minimum_units += 1;
                    continue;
                }
                ShardRequirement::X => continue,
                ShardRequirement::Phyrexian(color) => color_available(color),
                ShardRequirement::HybridPhyrexian(a, b) => color_available(a) || color_available(b),
                ShardRequirement::TwoGenericHybridPhyrexian(color) => {
                    color_available(color) || two_generic_available()
                }
            };
            match choices.and_then(|choices| choices.get(choice_cursor)) {
                Some(ShardChoice::PayLife) => minimum_life += 1,
                Some(ShardChoice::PayMana) => {
                    if !mana_available {
                        return None;
                    }
                    minimum_units += 1;
                }
                None => minimum_life += usize::from(!mana_available),
            }
            choice_cursor += 1;
        }
        let eligible = |u: &ManaShape| spell_permits_unit(spell, u);
        let snow = pool.count_where(|u| pays_snow(u) && eligible(u));
        let multicolor = pool.count_where(|u| pays_multicolor_source(u) && eligible(u));
        let either =
            pool.count_where(|u| (pays_snow(u) || pays_multicolor_source(u)) && eligible(u));
        (pool.count_where(eligible) >= minimum_units
            && snow >= self.quality_demand.snow
            && multicolor > self.quality_demand.multicolor
            && either > self.quality_demand.snow + self.quality_demand.multicolor)
            .then_some(minimum_life)
    }
}

#[cfg(test)]
thread_local! {
    static HYBRID_ALTERNATIVE_ENTRIES: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
    static HYBRID_PAYMENT_WORK: std::cell::RefCell<Option<HybridPaymentWork>> =
        const { std::cell::RefCell::new(None) };
    static PAYMENT_STEPS: std::cell::Cell<Option<PaymentSteps>> =
        const { std::cell::Cell::new(None) };
}

/// Work done to choose which units pay a cost: units branched on, and
/// assignments of units to a cost's slots.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
struct PaymentSteps {
    taken: usize,
    limit: usize,
}

#[cfg(test)]
fn record_payment_step() {
    PAYMENT_STEPS.with(|steps| {
        let Some(PaymentSteps { taken, limit }) = steps.get() else {
            return;
        };
        assert!(taken < limit, "payment took more than {limit} steps");
        steps.set(Some(PaymentSteps {
            taken: taken + 1,
            limit,
        }));
    });
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReductionFunding {
    Unconstrained,
    RequireFundable,
}

#[cfg(test)]
#[derive(Debug)]
struct HybridReductionWork {
    cost: ManaCost,
    funding: ReductionFunding,
    requests: usize,
    entry_clones: usize,
    alternative_entries: usize,
    alternative_clones: usize,
    reuse: usize,
    residual: Option<ManaCost>,
}

#[cfg(test)]
#[derive(Debug)]
struct HybridSelectorWork {
    label: &'static str,
    cost: ManaCost,
    next_position: usize,
    entries: usize,
    alternative_clones: usize,
    count_rejections: usize,
    failed_key_hits: usize,
}

#[cfg(test)]
#[derive(Debug)]
struct HybridPaymentWork {
    label: &'static str,
    entry_clone_limit: usize,
    payment_clone_limit: usize,
    reductions: Vec<HybridReductionWork>,
    selectors: Vec<HybridSelectorWork>,
    current_reduction: Option<usize>,
    current_selector: Option<usize>,
}

#[cfg(test)]
#[allow(
    dead_code,
    reason = "Shared observer includes memo events absent in the pre-repair comparison"
)]
enum HybridWorkEvent {
    ReducerRequest,
    ReducerEntryClone,
    ReducerAlternativeEntry,
    ReducerAlternativeClone,
    ResidualHit,
    PaymentEntry,
    PaymentAlternativeClone,
    CountRejection,
    FailedKeyHit,
}

#[cfg(test)]
fn record_hybrid_work(event: HybridWorkEvent) {
    HYBRID_PAYMENT_WORK.with_borrow_mut(|work| {
        let Some(work) = work else { return };
        match event {
            HybridWorkEvent::ReducerRequest
            | HybridWorkEvent::ReducerEntryClone
            | HybridWorkEvent::ReducerAlternativeEntry
            | HybridWorkEvent::ReducerAlternativeClone
            | HybridWorkEvent::ResidualHit => {
                let root = &mut work.reductions[work.current_reduction.expect("reduction root")];
                match event {
                    HybridWorkEvent::ReducerRequest => root.requests += 1,
                    HybridWorkEvent::ReducerEntryClone => {
                        root.entry_clones += 1;
                        assert!(root.entry_clones <= work.entry_clone_limit,
                            "{}: actual fundable reducer entry scratch-clone ceiling exceeded: E={} > B={}, root {:?}",
                            work.label, root.entry_clones, work.entry_clone_limit, root.cost);
                    }
                    HybridWorkEvent::ReducerAlternativeEntry => root.alternative_entries += 1,
                    HybridWorkEvent::ReducerAlternativeClone => root.alternative_clones += 1,
                    HybridWorkEvent::ResidualHit => root.reuse += 1,
                    HybridWorkEvent::PaymentEntry
                    | HybridWorkEvent::PaymentAlternativeClone
                    | HybridWorkEvent::CountRejection
                    | HybridWorkEvent::FailedKeyHit => unreachable!(),
                }
            }
            HybridWorkEvent::PaymentEntry
            | HybridWorkEvent::PaymentAlternativeClone
            | HybridWorkEvent::CountRejection
            | HybridWorkEvent::FailedKeyHit => {
                let attempt = &mut work.selectors[work.current_selector.expect("payment proof root")];
                match event {
                    HybridWorkEvent::PaymentEntry => attempt.entries += 1,
                    HybridWorkEvent::PaymentAlternativeClone => {
                        attempt.alternative_clones += 1;
                        assert!(attempt.alternative_clones <= work.payment_clone_limit,
                            "{} / {}: actual suffix branch-clone ceiling exceeded: {} > {}, root {:?}",
                            work.label, attempt.label, attempt.alternative_clones, work.payment_clone_limit, attempt.cost);
                    }
                    HybridWorkEvent::CountRejection => attempt.count_rejections += 1,
                    HybridWorkEvent::FailedKeyHit => attempt.failed_key_hits += 1,
                    HybridWorkEvent::ReducerRequest
                    | HybridWorkEvent::ReducerEntryClone
                    | HybridWorkEvent::ReducerAlternativeEntry
                    | HybridWorkEvent::ReducerAlternativeClone
                    | HybridWorkEvent::ResidualHit => unreachable!(),
                }
            }
        }
    });
}

/// Stack-scoped attribution also isolates nested Z proofs and independent retries.
#[cfg(test)]
enum HybridWorkRootKind {
    Reduction,
    Selector,
}

#[cfg(test)]
struct HybridWorkRoot {
    kind: HybridWorkRootKind,
    id: Option<usize>,
    previous: Option<usize>,
}

#[cfg(test)]
impl HybridWorkRoot {
    fn reducer(cost: &ManaCost, funding: ReductionFunding) -> Self {
        HYBRID_PAYMENT_WORK.with_borrow_mut(|work| {
            let Some(work) = work else {
                return Self {
                    kind: HybridWorkRootKind::Reduction,
                    id: None,
                    previous: None,
                };
            };
            let id = work.reductions.len();
            let previous = work.current_reduction.replace(id);
            work.reductions.push(HybridReductionWork {
                cost: cost.clone(),
                funding,
                requests: 0,
                entry_clones: 0,
                alternative_entries: 0,
                alternative_clones: 0,
                reuse: 0,
                residual: None,
            });
            Self {
                kind: HybridWorkRootKind::Reduction,
                id: Some(id),
                previous,
            }
        })
    }

    fn payment(label: &'static str, continuation: PaymentContinuation<'_>) -> Self {
        HYBRID_PAYMENT_WORK.with_borrow_mut(|work| {
            let Some(work) = work else {
                return Self {
                    kind: HybridWorkRootKind::Selector,
                    id: None,
                    previous: None,
                };
            };
            let id = work.selectors.len();
            let previous = work.current_selector.replace(id);
            work.selectors.push(HybridSelectorWork {
                label,
                cost: ManaCost::Cost {
                    shards: continuation.shards.to_vec(),
                    generic: continuation.generic,
                },
                next_position: continuation.next_position,
                entries: 0,
                alternative_clones: 0,
                count_rejections: 0,
                failed_key_hits: 0,
            });
            Self {
                kind: HybridWorkRootKind::Selector,
                id: Some(id),
                previous,
            }
        })
    }

    fn residual(&self, residual: &ManaCost) {
        HYBRID_PAYMENT_WORK.with_borrow_mut(|work| {
            if let Some((work, id)) = work.as_mut().zip(self.id) {
                work.reductions[id].residual = Some(residual.clone());
            }
        });
    }
}

#[cfg(test)]
impl Drop for HybridWorkRoot {
    fn drop(&mut self) {
        if self.id.is_some() {
            HYBRID_PAYMENT_WORK.with_borrow_mut(|work| {
                if let Some(work) = work {
                    match self.kind {
                        HybridWorkRootKind::Reduction => work.current_reduction = self.previous,
                        HybridWorkRootKind::Selector => work.current_selector = self.previous,
                    }
                }
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn reduce_cost_by_pool_from(
    pool: &ManaPool,
    continuation: PaymentContinuation<'_>,
    spell: Option<&PaymentContext<'_>>,
    mana_spend_permission: Option<ManaSpendPolicy>,
    demand: Option<&ColorDemand>,
    residual_prefix: &[Option<ManaCostShard>],
    fundable: Option<ResidualSearch<'_>>,
    memo: &mut Option<HybridResidualMemo>,
) -> ManaCost {
    #[cfg(test)]
    if fundable.is_some() {
        record_hybrid_work(HybridWorkEvent::ReducerRequest);
    }
    let key = memo.as_mut().map(|memo| {
        memo.key(
            pool,
            continuation,
            residual_prefix,
            spell,
            mana_spend_permission,
            demand,
        )
    });
    if let Some(result) = memo
        .as_ref()
        .zip(key.as_ref())
        .and_then(|(memo, key)| memo.results.get(key))
    {
        #[cfg(test)]
        record_hybrid_work(HybridWorkEvent::ResidualHit);
        return result.clone();
    }
    let PaymentContinuation {
        shards,
        generic,
        order,
        next_position,
        mut quality_demand,
    } = continuation;
    let any_color = mana_spend_permission.is_some();
    let defers_typed_symbols =
        fundable.is_some_and(|search| search.defer == SymbolDeferral::TypedSymbols);
    let mut scratch = pool.clone();
    #[cfg(test)]
    if fundable.is_some() {
        record_hybrid_work(HybridWorkEvent::ReducerEntryClone);
    }
    let mut residual_shards = vec![None; shards.len()];
    residual_shards[..residual_prefix.len()].copy_from_slice(residual_prefix);
    let mut residual_generic = generic;

    for (position, &idx) in order.iter().enumerate().skip(next_position) {
        let remaining_payment = PaymentContinuation {
            shards,
            generic,
            order,
            next_position: position + 1,
            quality_demand,
        };
        let shard = shards[idx];
        // CR 107.4e + CR 601.2g: each eligible hybrid half can leave
        // different requirements unpaid. Ask the existing source planner
        // about the completed whole-cost residual, retaining the old preferred
        // residual if neither allocation is fundable. All spending is scratch.
        let hybrid_halves = hybrid_halves(shard_to_mana_type(shard));
        if let Some(((a, b), search)) = hybrid_halves.zip(fundable).filter(|((a, b), _)| {
            let policy = mana_spend_permission.unwrap_or_default();
            let substitutions = policy.substitutions_for(&[*a, *b]);
            (!any_color || policy.has_filtered_inputs() || defers_typed_symbols)
                && scratch.count_where(|unit| {
                    is_eligible_color_unit(unit, *a, spell)
                        || is_eligible_color_unit(unit, *b, spell)
                        || (!unit.is_convoke_payment()
                            && spell_permits_unit(spell, unit)
                            && substitutions.contains(unit.color))
                }) > 0
        }) {
            #[cfg(test)]
            HYBRID_ALTERNATIVE_ENTRIES.with(|entries| {
                if let Some(count) = entries.get() {
                    entries.set(Some(count + 1));
                }
            });
            #[cfg(test)]
            record_hybrid_work(HybridWorkEvent::ReducerAlternativeEntry);
            let preferred = remaining_payment.hybrid_color(&scratch, a, b, spell, &[]);
            let other = if preferred == a { b } else { a };
            let mut residuals = Vec::new();
            for color in hybrid_payment_colors((preferred, other), mana_spend_permission) {
                let mut branch = scratch.clone();
                #[cfg(test)]
                record_hybrid_work(HybridWorkEvent::ReducerAlternativeClone);
                if spend_hybrid_color(&mut branch, color, (a, b), spell, &[], quality_demand)
                    .is_none()
                {
                    continue;
                }
                let residual = reduce_cost_by_pool_from(
                    &branch,
                    remaining_payment,
                    spell,
                    mana_spend_permission,
                    demand,
                    &residual_shards,
                    fundable,
                    memo,
                );
                if !residuals.contains(&residual) {
                    if (search.accepts)(&residual) {
                        if let Some((memo, key)) = memo.as_mut().zip(key) {
                            memo.results.insert(key, residual.clone());
                        }
                        return residual;
                    }
                    residuals.push(residual);
                }
            }
            if let Some(preferred_residual) = residuals.first() {
                // CR 107.4e + CR 601.2g: the remaining board may fund this
                // hybrid while the floating color pays later requirements.
                let mut unpaid = residual_shards.clone();
                unpaid[idx] = Some(shard);
                let deferred = reduce_cost_by_pool_from(
                    &scratch,
                    remaining_payment,
                    spell,
                    mana_spend_permission,
                    demand,
                    &unpaid,
                    fundable,
                    memo,
                );
                if !residuals.contains(&deferred) && (search.accepts)(&deferred) {
                    if let Some((memo, key)) = memo.as_mut().zip(key) {
                        memo.results.insert(key, deferred.clone());
                    }
                    return deferred;
                }
                if let Some((memo, key)) = memo.as_mut().zip(key) {
                    memo.results.insert(key, preferred_residual.clone());
                }
                return preferred_residual.clone();
            }
        }
        let requirement = shard_to_mana_type(shard);
        if let Some(((symbol, policy), search)) = fundable.and_then(|search| {
            residual_searched_symbol(&requirement, mana_spend_permission, &scratch)
                .map(|payment| (payment, search))
        }) {
            // CR 601.2g + CR 609.4b: a source may pay this shard while a
            // flexible floating unit pays a later requirement.
            let mut preferred_residual = None;
            let accepted = find_symbol_payment(
                &scratch,
                symbol,
                policy,
                spell,
                &[],
                quality_demand,
                |branch, _, _| {
                    let residual = reduce_cost_by_pool_from(
                        &branch,
                        remaining_payment,
                        spell,
                        mana_spend_permission,
                        demand,
                        &residual_shards,
                        fundable,
                        memo,
                    );
                    if (search.accepts)(&residual) {
                        return Some(residual);
                    }
                    preferred_residual.get_or_insert(residual);
                    None
                },
            );
            let residual = accepted.or_else(|| {
                let preferred_residual = preferred_residual?;
                residual_shards[idx] = Some(shard);
                let deferred = reduce_cost_by_pool_from(
                    &scratch,
                    remaining_payment,
                    spell,
                    mana_spend_permission,
                    demand,
                    &residual_shards,
                    fundable,
                    memo,
                );
                Some(if (search.accepts)(&deferred) {
                    deferred
                } else {
                    preferred_residual
                })
            });
            if let Some(residual) = residual {
                if let Some((memo, key)) = memo.as_mut().zip(key) {
                    memo.results.insert(key, residual.clone());
                }
                return residual;
            }
        }
        if let Some(search) = fundable.filter(|_| {
            defers_typed_symbols
                && matches!(
                    requirement,
                    ShardRequirement::Single(_)
                        | ShardRequirement::Phyrexian(_)
                        | ShardRequirement::TwoGenericHybrid(_)
                        | ShardRequirement::TwoGenericHybridPhyrexian(_)
                )
        }) {
            // CR 601.2g + CR 601.2h: an untapped source may pay this symbol
            // while the floating unit that could pay it pays a generic cost.
            let mut unpaid = residual_shards.clone();
            unpaid[idx] = Some(shard);
            let deferred = reduce_cost_by_pool_from(
                &scratch,
                remaining_payment,
                spell,
                mana_spend_permission,
                demand,
                &unpaid,
                fundable,
                memo,
            );
            if (search.accepts)(&deferred) {
                if let Some((memo, key)) = memo.as_mut().zip(key) {
                    memo.results.insert(key, deferred.clone());
                }
                return deferred;
            }
        }
        let paid = match requirement {
            // CR 107.4a + CR 107.4f + CR 609.4b: Use the exact type or a permitted substitute.
            // Phyrexian's life-payment option lives in the real payment path — at the planner
            // layer we only check mana coverage; life-only payments leave the shard in the
            // residual but auto-tap's `needs` then generates zero sources (requires_life
            // ordering handles it downstream).
            ShardRequirement::Single(color) | ShardRequirement::Phyrexian(color) => {
                spend_for_required_type(
                    &mut scratch,
                    color,
                    spell,
                    mana_spend_permission,
                    &[],
                    quality_demand,
                )
                .is_some()
            }
            // CR 107.4e/f: Hybrid pays either half.
            ShardRequirement::Hybrid(a, b) | ShardRequirement::HybridPhyrexian(a, b) => {
                if any_color {
                    spend_any_for_required_colors(
                        &mut scratch,
                        &[a, b],
                        spell,
                        mana_spend_permission.unwrap_or_default(),
                        None,
                        &[],
                        quality_demand,
                        ManaCostComponent::Typed,
                    )
                    .is_some()
                } else {
                    let color = remaining_payment.hybrid_color(&scratch, a, b, spell, &[]);
                    spend_eligible(
                        &mut scratch,
                        color,
                        spell,
                        &[],
                        quality_demand,
                        ManaCostComponent::Typed,
                    )
                    .is_some()
                        || spend_eligible(
                            &mut scratch,
                            if color == a { b } else { a },
                            spell,
                            &[],
                            quality_demand,
                            ManaCostComponent::Typed,
                        )
                        .is_some()
                }
            }
            // CR 107.4e: {C/color} — prefer colorless, else the colored half.
            ShardRequirement::ColorlessHybrid(color) => {
                if any_color {
                    spend_any_for_required_colors(
                        &mut scratch,
                        &[ManaType::Colorless, color],
                        spell,
                        mana_spend_permission.unwrap_or_default(),
                        None,
                        &[],
                        quality_demand,
                        ManaCostComponent::Typed,
                    )
                    .is_some()
                } else {
                    let selected = remaining_payment.hybrid_color(
                        &scratch,
                        ManaType::Colorless,
                        color,
                        spell,
                        &[],
                    );
                    spend_eligible(
                        &mut scratch,
                        selected,
                        spell,
                        &[],
                        quality_demand,
                        ManaCostComponent::Typed,
                    )
                    .is_some()
                        || spend_eligible(
                            &mut scratch,
                            if selected == color {
                                ManaType::Colorless
                            } else {
                                color
                            },
                            spell,
                            &[],
                            quality_demand,
                            ManaCostComponent::Typed,
                        )
                        .is_some()
                }
            }
            // CR 107.4e: {2/color} — 1 colored is cheaper than 2 generic; try colored first.
            // The 2-generic fallback is atomic: we restore the scratch pool if we can't
            // afford both halves, rather than half-draining it.
            ShardRequirement::TwoGenericHybrid(color) => {
                if spend_for_required_type(
                    &mut scratch,
                    color,
                    spell,
                    mana_spend_permission,
                    &[],
                    quality_demand,
                )
                .is_some()
                {
                    true
                } else {
                    let mut backup = scratch.clone();
                    if spend_generic_non_demanded(&mut backup, spell, demand, &[]).is_some()
                        && spend_generic_non_demanded(&mut backup, spell, demand, &[]).is_some()
                    {
                        scratch = backup;
                        true
                    } else {
                        false
                    }
                }
            }
            // CR 107.4h: Snow mana only from snow sources.
            ShardRequirement::Snow => {
                quality_demand.snow -= 1;
                let future_demand =
                    remaining_payment_color_demand(shards, &order[position + 1..], None, None);
                spend_snow_unit(&mut scratch, spell, &[], Some(&future_demand.preferred)).is_some()
            }
            ShardRequirement::TwoOrMoreColorSource => {
                quality_demand.multicolor -= 1;
                let future_demand =
                    remaining_payment_color_demand(shards, &order[position + 1..], None, None);
                let suffix = PaymentContinuation {
                    next_position: position + 1,
                    quality_demand,
                    ..continuation
                };
                // Reduction and its proof both require mana, never life.
                let choices: Vec<_> = order[position + 1..]
                    .iter()
                    .filter(|&&i| is_phyrexian_requirement(&shard_to_mana_type(shards[i])))
                    .map(|_| ShardChoice::PayMana)
                    .collect();
                let minimum_life = suffix.minimum_life_after_z(
                    &scratch,
                    spell,
                    mana_spend_permission,
                    Some(&choices),
                    crate::types::mana::LifePaymentColors::EMPTY,
                );
                spend_two_or_more_color_source_eligible(
                    &mut scratch,
                    spell,
                    &[],
                    quality_demand,
                    &future_demand,
                    minimum_life,
                    |remaining| {
                        let suffix = PaymentContinuation {
                            next_position: position + 1,
                            quality_demand,
                            ..continuation
                        };
                        if reduce_cost_by_pool_from(
                            remaining,
                            suffix,
                            spell,
                            mana_spend_permission,
                            demand,
                            &[],
                            None,
                            &mut None,
                        ) != ManaCost::NoCost
                        {
                            return None;
                        }
                        // Reduction never spends life. Check the same mana-only
                        // suffix against actual dispatch, without reordering it.
                        #[cfg(test)]
                        let _work_attempt = HybridWorkRoot::payment("reducer Z proof", suffix);
                        pay_cost_with_demand_and_choices_from(
                            &mut remaining.clone(),
                            suffix,
                            demand,
                            spell,
                            mana_spend_permission,
                            Some(&choices),
                            crate::types::mana::LifePaymentColors::EMPTY,
                            &[],
                            0,
                            Vec::new(),
                            Some(0),
                            &mut FailedPaymentStates::default(),
                        )
                        .ok()
                        .and_then(|(_, life)| life.is_empty().then_some(0))
                    },
                )
                .is_some()
            }
            // CR 107.1b: `ManaCost::concretize_x` strips `X` shards into generic
            // before auto-tap runs, so this arm is defensive. Keep the shard in
            // the residual so auto-tap's legacy `deferred_generic += 1` path
            // still fires in the edge case where an unconverted X reaches here.
            ShardRequirement::X => false,
            // CR 107.4f: K'rrik-promoted {2/C} is synthesized only by
            // `effective_shard_requirement`; `shard_to_mana_type` never emits
            // it, so this arm is unreachable through `reduce_cost_by_pool`'s
            // direct dispatch path. Pay-mana semantics mirror `TwoGenericHybrid`.
            ShardRequirement::TwoGenericHybridPhyrexian(color) => {
                if spend_for_required_type(
                    &mut scratch,
                    color,
                    spell,
                    mana_spend_permission,
                    &[],
                    quality_demand,
                )
                .is_some()
                {
                    true
                } else {
                    let mut backup = scratch.clone();
                    if spend_generic_non_demanded(&mut backup, spell, demand, &[]).is_some()
                        && spend_generic_non_demanded(&mut backup, spell, demand, &[]).is_some()
                    {
                        scratch = backup;
                        true
                    } else {
                        false
                    }
                }
            }
        };
        if !paid {
            residual_shards[idx] = Some(shard);
        }
    }
    // Keep the residual's original symbol order despite the payment order.
    let residual_shards: Vec<_> = residual_shards.into_iter().flatten().collect();

    // CR 107.4b + CR 601.2b/h: Generic may be paid with any eligible mana, except
    // for generic pips constrained by a "Spend only [colors] mana on X" restriction.
    let (restricted_x_types, restricted_x_count) = match spell {
        Some(PaymentContext::Spell(meta)) => {
            if let Some(colors) = &meta.spend_only_on_x_colors {
                let types: Vec<ManaType> = colors.iter().copied().map(ManaType::from).collect();
                let count = generic.min(meta.spend_only_on_x_generic_count) as usize;
                (types, count)
            } else {
                (Vec::new(), 0)
            }
        }
        _ => (Vec::new(), 0),
    };

    let mut paid_restricted = 0;
    for _ in 0..restricted_x_count {
        if spend_restricted_x_generic_eligible(
            &mut scratch,
            &restricted_x_types,
            spell,
            mana_spend_permission,
            demand,
            &[],
        )
        .is_some()
        {
            residual_generic = residual_generic.saturating_sub(1);
            paid_restricted += 1;
        } else {
            break;
        }
    }
    if paid_restricted == restricted_x_count {
        for _ in restricted_x_count..generic as usize {
            if spend_generic_non_demanded(&mut scratch, spell, demand, &[]).is_some() {
                residual_generic = residual_generic.saturating_sub(1);
            } else {
                break;
            }
        }
    }

    let residual = if residual_shards.is_empty() && residual_generic == 0 {
        ManaCost::NoCost
    } else {
        ManaCost::Cost {
            shards: residual_shards,
            generic: residual_generic,
        }
    };
    if let Some((memo, key)) = memo.as_mut().zip(key) {
        memo.results.insert(key, residual.clone());
    }
    residual
}

/// Pay a mana cost with hand-demand-aware hybrid resolution (CR 601.2h).
///
/// CR 118.13a + CR 601.2b: If a cost includes hybrid mana symbols, the player announces
/// the nonhybrid equivalent cost they intend to pay. If it includes Phyrexian mana
/// symbols, the player announces whether to pay 2 life or the corresponding colored
/// mana for each.
///
/// CR 118.14 + CR 609.4b: the typed permission distinguishes any color from any type.
pub fn pay_cost_with_demand(
    pool: &mut ManaPool,
    cost: &ManaCost,
    hand_demand: Option<&ColorDemand>,
    spell: Option<&PaymentContext<'_>>,
    mana_spend_permission: Option<ManaSpendPolicy>,
) -> Result<(Vec<ManaUnit>, Vec<LifePayment>), PaymentError> {
    pay_cost_with_demand_and_choices(
        pool,
        cost,
        hand_demand,
        spell,
        mana_spend_permission,
        None,
        crate::types::mana::LifePaymentColors::EMPTY,
        &[],
    )
}

/// Pay a mana cost with an optional explicit Phyrexian choice vector.
///
/// CR 107.4f + CR 118.13a + CR 601.2b: When `phyrexian_choices` is `Some`, the caller has
/// pre-resolved the per-shard mana-vs-2-life decision (see
/// `WaitingFor::PhyrexianPayment`). Each Phyrexian shard consumes one choice from the
/// vector in order; `PayLife` produces a `LifePayment`, `PayMana` spends one mana of the
/// shard's color (hybrid-Phyrexian picks via `auto_pay_hybrid`). A `None` choice vector
/// preserves the existing auto-decision behavior: prefer mana when available, fall back
/// to 2 life.
#[allow(clippy::too_many_arguments)]
pub fn pay_cost_with_demand_and_choices(
    pool: &mut ManaPool,
    cost: &ManaCost,
    hand_demand: Option<&ColorDemand>,
    spell: Option<&PaymentContext<'_>>,
    mana_spend_permission: Option<ManaSpendPolicy>,
    phyrexian_choices: Option<&[ShardChoice]>,
    life_colors: crate::types::mana::LifePaymentColors,
    // CR 118.3a: player-directed pin hints. At the real finalize spend this is
    // `pending_cast.pinned_pool_units`; every dry-run/test caller passes `&[]`,
    // which makes the spend byte-identical to the pre-feature ordering.
    pins: &[ManaPipId],
) -> Result<(Vec<ManaUnit>, Vec<LifePayment>), PaymentError> {
    let payment = select_mana_payment(
        pool,
        cost,
        hand_demand,
        spell,
        mana_spend_permission,
        phyrexian_choices,
        life_colors,
        pins,
    )?;
    remove_exact_mana_units(pool, &payment.0).map_err(|_| PaymentError::InsufficientMana)?;
    Ok(payment)
}

/// Resolve which exact units pay a mana cost without mutating the real pool.
///
/// The scratch solver remains the authority for all payment choices. Live
/// `GameState` callers pass its result to the resolved-command applier, while
/// detached preview pools may use [`pay_cost_with_demand_and_choices`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn select_mana_payment(
    pool: &ManaPool,
    cost: &ManaCost,
    hand_demand: Option<&ColorDemand>,
    spell: Option<&PaymentContext<'_>>,
    mana_spend_permission: Option<ManaSpendPolicy>,
    phyrexian_choices: Option<&[ShardChoice]>,
    life_colors: crate::types::mana::LifePaymentColors,
    pins: &[ManaPipId],
) -> Result<(Vec<ManaUnit>, Vec<LifePayment>), PaymentError> {
    select_mana_payment_with_life_budget(
        pool,
        cost,
        hand_demand,
        spell,
        mana_spend_permission,
        phyrexian_choices,
        life_colors,
        pins,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn select_mana_payment_with_life_budget(
    pool: &ManaPool,
    cost: &ManaCost,
    hand_demand: Option<&ColorDemand>,
    spell: Option<&PaymentContext<'_>>,
    mana_spend_permission: Option<ManaSpendPolicy>,
    phyrexian_choices: Option<&[ShardChoice]>,
    life_colors: crate::types::mana::LifePaymentColors,
    pins: &[ManaPipId],
    max_life_payments: Option<usize>,
) -> Result<(Vec<ManaUnit>, Vec<LifePayment>), PaymentError> {
    // CR 107.4f + CR 118.3 + CR 119.8: affordability limits each candidate
    // continuation before a color choice is committed.
    // CR 601.2h: Partial payments are not allowed. Spend from scratch pools so a
    // failed attempt never leaks a partial payment into the caller's real pool.
    let pay = |demand, pins: &[ManaPipId]| {
        pay_cost_with_demand_and_choices_once(
            &mut pool.clone(),
            cost,
            demand,
            spell,
            mana_spend_permission,
            phyrexian_choices,
            life_colors,
            pins,
            max_life_payments,
        )
    };
    let pay_with_pins = |pins: &[ManaPipId]| match pay(hand_demand, pins) {
        Err(PaymentError::InsufficientMana) if hand_demand.is_some() => pay(None, pins),
        result => result,
    };
    let preferred = pay_with_pins(pins);
    if pins.is_empty() {
        return preferred;
    }
    // CR 601.2h: a preference for pinned mana can leave a payable cost unpaid.
    let ordinary = match preferred {
        Err(PaymentError::InsufficientMana) => pay_with_pins(&[]),
        result => result,
    };

    // CR 118.3a: the player pins physical units, so a pin is given up only when no
    // complete payment uses it. The pins the ordinary payment spends come first and
    // are never given up.
    let (honored, unspent): (Vec<_>, Vec<_>) = pins
        .iter()
        .enumerate()
        .filter(|&(index, pip)| {
            !pins[..index].contains(pip)
                && pool
                    .shape_of_pip(*pip)
                    .is_some_and(|unit| spell_permits_unit(spell, unit))
        })
        .map(|(_, &pip)| pip)
        .partition(|pip| {
            ordinary
                .as_ref()
                .is_ok_and(|(spent, _)| spent.iter().any(|unit| unit.pip_id == *pip))
        });
    let ManaCost::Cost { shards, generic } = cost else {
        return ordinary;
    };
    if unspent.is_empty() {
        return ordinary;
    }
    // CR 107.4f: a pin never makes the player pay more life.
    let life_limit = ordinary
        .as_ref()
        .map_or(max_life_payments, |(_, life)| Some(life.len()));
    let order = payment_shard_order(shards, Some(life_colors), mana_spend_permission);
    PinnedPayment::new(
        PaymentContinuation {
            shards,
            generic: *generic,
            order: &order,
            next_position: 0,
            quality_demand: SourceQualityDemand::from_shards(shards),
        },
        spell,
        mana_spend_permission,
        phyrexian_choices,
        life_colors,
    )
    .pay(
        pool,
        ordinary.is_ok().then_some(&honored[..]),
        &unspent,
        life_limit,
        hand_demand,
    )
    .map_or(ordinary, Ok)
}

#[allow(clippy::too_many_arguments)]
fn pay_cost_with_demand_and_choices_once(
    pool: &mut ManaPool,
    cost: &ManaCost,
    hand_demand: Option<&ColorDemand>,
    spell: Option<&PaymentContext<'_>>,
    mana_spend_permission: Option<ManaSpendPolicy>,
    phyrexian_choices: Option<&[ShardChoice]>,
    life_colors: crate::types::mana::LifePaymentColors,
    pins: &[ManaPipId],
    max_life_payments: Option<usize>,
) -> Result<(Vec<ManaUnit>, Vec<LifePayment>), PaymentError> {
    match cost {
        ManaCost::NoCost
        | ManaCost::SelfManaCost
        | ManaCost::SelfManaValue
        | ManaCost::SelfManaCostReduced { .. } => Ok((Vec::new(), Vec::new())),
        ManaCost::Cost { shards, generic } => {
            let order = payment_shard_order(shards, Some(life_colors), mana_spend_permission);
            #[cfg(test)]
            let _work_attempt = HybridWorkRoot::payment(
                if hand_demand.is_some() {
                    "selector with demand"
                } else {
                    "selector"
                },
                PaymentContinuation {
                    shards,
                    generic: *generic,
                    order: &order,
                    next_position: 0,
                    quality_demand: SourceQualityDemand::from_shards(shards),
                },
            );
            pay_cost_with_demand_and_choices_from(
                pool,
                PaymentContinuation {
                    shards,
                    generic: *generic,
                    order: &order,
                    next_position: 0,
                    quality_demand: SourceQualityDemand::from_shards(shards),
                },
                hand_demand,
                spell,
                mana_spend_permission,
                phyrexian_choices,
                life_colors,
                pins,
                0,
                Vec::new(),
                max_life_payments,
                &mut FailedPaymentStates::default(),
            )
        }
    }
}

/// One mana of a cost, and with it the mana that may pay for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CostSlot {
    /// CR 107.4a + CR 107.4c + CR 107.4e: Mana of either type. A symbol that isn't
    /// a hybrid of two types repeats its one type.
    Typed(ManaType, ManaType),
    Snow,
    MultiColorSource,
    /// CR 107.3: Generic mana under a "Spend only [colors] mana on X" restriction.
    RestrictedGeneric,
    Generic,
}

/// CR 107.4e + CR 107.4f: The ways to pay a symbol, in the order the payer
/// prefers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SymbolPayment {
    OneMana,
    TwoGeneric,
    Life,
}

/// How each symbol of a cost is paid, in payment order. `None` is {X}, which its
/// announced value has replaced (CR 107.3).
type SymbolPlan = Vec<Option<SymbolPayment>>;

/// How well a plan serves the pins: how many it spends, which ones (the earliest
/// first), and then the least life.
type PlanRank = (usize, Vec<bool>, std::cmp::Reverse<usize>);

/// CR 118.3a + CR 601.2h: Pays a cost with as many pinned units as one complete
/// payment can use.
///
/// Once it is settled how each symbol is paid, a payment matches mana to slots. In
/// a bipartite graph, a matching that fills every slot and one that uses every
/// pinned unit imply a matching that does both (Mendelsohn and Dulmage), and the
/// units such matchings can use form a matroid, so taking pins one at a time finds
/// a largest usable set. No allocation is ever enumerated: the work grows with the
/// ways to pay the distinct symbols, not with the pool or the pins.
struct PinnedPayment<'a> {
    cost: PaymentContinuation<'a>,
    /// The ways each symbol can be paid, in payment order.
    options: Vec<&'static [SymbolPayment]>,
    /// The distinct slots any plan can need. Their indices are the bits of a mask.
    slots: Vec<CostSlot>,
    restricted_x_types: Vec<ManaType>,
    restricted_x_count: usize,
    spell: Option<&'a PaymentContext<'a>>,
    permission: Option<ManaSpendPolicy>,
    life_colors: crate::types::mana::LifePaymentColors,
}

impl<'a> PinnedPayment<'a> {
    fn new(
        cost: PaymentContinuation<'a>,
        spell: Option<&'a PaymentContext<'a>>,
        permission: Option<ManaSpendPolicy>,
        phyrexian_choices: Option<&[ShardChoice]>,
        life_colors: crate::types::mana::LifePaymentColors,
    ) -> Self {
        let (restricted_x_types, restricted_x_count) = restricted_x_generic(spell, cost.generic);
        let mut payment = Self {
            cost,
            options: Vec::with_capacity(cost.order.len()),
            slots: vec![CostSlot::Generic, CostSlot::RestrictedGeneric],
            restricted_x_types,
            restricted_x_count,
            spell,
            permission,
            life_colors,
        };
        let mut choices = phyrexian_choices.unwrap_or_default().iter().copied();
        for position in 0..cost.order.len() {
            let requirement = payment.requirement(position);
            let choice = is_phyrexian_requirement(&requirement)
                .then(|| choices.next())
                .flatten();
            payment.options.push(symbol_payments(&requirement, choice));
            if let Some(slot) = one_mana_slot(&requirement) {
                if !payment.slots.contains(&slot) {
                    payment.slots.push(slot);
                }
            }
        }
        payment
    }

    fn requirement(&self, position: usize) -> ShardRequirement {
        let shard = self.cost.shards[self.cost.order[position]];
        effective_shard_requirement(shard_to_mana_type(shard), self.life_colors)
    }

    /// The payment within `life_limit` that spends every pin the ordinary payment
    /// `honored`, and the most `unspent` ones, the earliest first. `None` when it
    /// would spend no more than that. `honored` is `None` when there is no ordinary
    /// payment, so any complete one is better.
    fn pay(
        &self,
        pool: &ManaPool,
        honored: Option<&[ManaPipId]>,
        unspent: &[ManaPipId],
        life_limit: Option<usize>,
        hand_demand: Option<&ColorDemand>,
    ) -> Option<(Vec<ManaUnit>, Vec<LifePayment>)> {
        let kept = honored.map_or(0, <[ManaPipId]>::len);
        let pins = [honored.unwrap_or_default(), unspent].concat();
        let offers = self.offers(pool, &pins);
        let mut best: Option<(PlanRank, SymbolPlan)> = None;
        for plan in self.plans(life_limit) {
            let Some(used) = fill_slots(&self.demand(&plan), &offers) else {
                continue;
            };
            let used_pins: Vec<_> = used[..pins.len()].iter().map(|&count| count > 0).collect();
            let used_count = used_pins.iter().filter(|used| **used).count();
            if !used_pins[..kept].iter().all(|used| *used)
                || (honored.is_some() && used_count == kept)
            {
                continue;
            }
            let life = plan
                .iter()
                .filter(|way| **way == Some(SymbolPayment::Life))
                .count();
            let rank = (used_count, used_pins, std::cmp::Reverse(life));
            if best.as_ref().is_none_or(|(best, _)| rank > *best) {
                best = Some((rank, plan));
            }
        }
        let ((_, used_pins, _), plan) = best?;
        let spent_pins: Vec<_> = pins
            .iter()
            .zip(used_pins)
            .filter_map(|(&pip, used)| used.then_some(pip))
            .collect();
        self.pay_plan(pool.clone(), &plan, &spent_pins, hand_demand)
    }

    /// Every way to pay the symbols within `life_limit`, preferred ones first. Equal
    /// symbols are interchangeable, so among them only the order of preference counts.
    fn plans(&self, life_limit: Option<usize>) -> Vec<SymbolPlan> {
        let mut plans: Vec<SymbolPlan> = vec![Vec::with_capacity(self.options.len())];
        for (position, options) in self.options.iter().enumerate() {
            if options.is_empty() {
                plans.iter_mut().for_each(|plan| plan.push(None));
                continue;
            }
            let symbol = |position: usize| self.cost.shards[self.cost.order[position]];
            let previous = (0..position).rev().find(|&earlier| {
                symbol(earlier) == symbol(position) && self.options[earlier] == *options
            });
            plans = plans
                .into_iter()
                .flat_map(|plan| {
                    let least = previous.and_then(|earlier| plan[earlier]);
                    let life_paid = plan
                        .iter()
                        .filter(|way| **way == Some(SymbolPayment::Life))
                        .count();
                    options
                        .iter()
                        .copied()
                        .map(Some)
                        .filter(move |&way| {
                            way >= least
                                && (way != Some(SymbolPayment::Life)
                                    || life_limit.is_none_or(|limit| life_paid < limit))
                        })
                        .map(move |way| {
                            let mut plan = plan.clone();
                            plan.push(way);
                            plan
                        })
                })
                .collect();
        }
        plans
    }

    fn slot_index(&self, slot: CostSlot) -> usize {
        self.slots
            .iter()
            .position(|known| *known == slot)
            .expect("every slot a plan needs is collected up front")
    }

    /// How many units each of `slots` needs under `plan`.
    fn demand(&self, plan: &SymbolPlan) -> Vec<usize> {
        let mut demand = vec![0; self.slots.len()];
        demand[self.slot_index(CostSlot::RestrictedGeneric)] = self.restricted_x_count;
        demand[self.slot_index(CostSlot::Generic)] =
            self.cost.generic as usize - self.restricted_x_count;
        for (position, way) in plan.iter().enumerate() {
            match way {
                Some(SymbolPayment::OneMana) => {
                    if let Some(slot) = one_mana_slot(&self.requirement(position)) {
                        demand[self.slot_index(slot)] += 1;
                    }
                }
                Some(SymbolPayment::TwoGeneric) => {
                    demand[self.slot_index(CostSlot::Generic)] += 2;
                }
                Some(SymbolPayment::Life) | None => {}
            }
        }
        demand
    }

    /// CR 106.6 + CR 609.4b: Whether `unit` may pay for `slot`.
    fn pays(&self, slot: CostSlot, unit: &ManaShape) -> bool {
        // CR 702.51a: a convoke stand-in has a color but isn't mana, so a permission
        // to spend mana as though it were another type doesn't reach it.
        let pays_type = |required| {
            is_eligible_color_unit(unit, required, self.spell)
                || (!unit.is_convoke_payment()
                    && spell_permits_unit(self.spell, unit)
                    && self
                        .permission
                        .is_some_and(|policy| policy.accepts(unit.color, required)))
        };
        match slot {
            CostSlot::Typed(a, b) => pays_type(a) || pays_type(b),
            CostSlot::Snow => pays_snow(unit) && spell_permits_unit(self.spell, unit),
            CostSlot::MultiColorSource => {
                pays_multicolor_source(unit) && spell_permits_unit(self.spell, unit)
            }
            CostSlot::RestrictedGeneric => {
                permits_generic(self.spell, unit)
                    && self.restricted_x_types.iter().copied().any(pays_type)
            }
            CostSlot::Generic => permits_generic(self.spell, unit),
        }
    }

    fn slot_mask(&self, unit: &ManaShape) -> u64 {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| self.pays(**slot, unit))
            .fold(0, |mask, (index, _)| mask | 1 << index)
    }

    /// `pool` as `fill_slots` takes it: each of `pins`, then the other units
    /// grouped by the slots they can pay for.
    fn offers(&self, pool: &ManaPool, pins: &[ManaPipId]) -> Vec<(u64, usize)> {
        let mut others: std::collections::BTreeMap<u64, usize> = std::collections::BTreeMap::new();
        for (shape, count) in pool.shapes() {
            *others.entry(self.slot_mask(shape)).or_default() += count;
        }
        let mut offers: Vec<_> = pins
            .iter()
            .filter_map(|&pip| pool.shape_of_pip(pip))
            .map(|shape| (self.slot_mask(shape), 1))
            .collect();
        for (mask, _) in &offers {
            *others.get_mut(mask).expect("a pin is one of the units") -= 1;
        }
        offers.extend(others);
        offers
    }

    /// CR 601.2h: Whether `pool` can meet `demand` and spend all of `pins`.
    fn completes(&self, pool: &ManaPool, pins: &[ManaPipId], demand: &[usize]) -> bool {
        let pins: Vec<_> = pins
            .iter()
            .copied()
            .filter(|&pip| pool.contains_pip(pip))
            .collect();
        fill_slots(demand, &self.offers(pool, &pins))
            .is_some_and(|used| used[..pins.len()].iter().all(|&count| count > 0))
    }

    /// Spends one unit on `slot`, leaving a pool that still completes the payment.
    /// The payer's own choices are tried first.
    fn take(
        &self,
        pool: &mut ManaPool,
        slot: CostSlot,
        pins: &[ManaPipId],
        demand: &mut [usize],
        choices: impl IntoIterator<Item = (ManaPool, ManaUnit)>,
    ) -> Option<ManaUnit> {
        demand[self.slot_index(slot)] -= 1;
        let (rest, unit) = choices
            .into_iter()
            .chain(payment_unit_branches(pool, pins, None, |unit| {
                self.pays(slot, unit)
            }))
            .find(|(rest, _)| self.completes(rest, pins, demand))?;
        *pool = rest;
        Some(unit)
    }

    /// Pays the symbols as `plan` says and spends all of `pins`, choosing the other
    /// mana as the ordinary payment does where that leaves the rest payable.
    fn pay_plan(
        &self,
        mut pool: ManaPool,
        plan: &SymbolPlan,
        pins: &[ManaPipId],
        hand_demand: Option<&ColorDemand>,
    ) -> Option<(Vec<ManaUnit>, Vec<LifePayment>)> {
        let PaymentContinuation {
            shards,
            order,
            mut quality_demand,
            ..
        } = self.cost;
        let (spell, permission) = (self.spell, self.permission);
        let mut demand = self.demand(plan);
        let mut spent = Vec::new();
        let mut life = Vec::new();
        let mut preferred_hybrid_colors = Vec::new();
        let choices: Vec<_> = (0..plan.len())
            .filter(|&position| is_phyrexian_requirement(&self.requirement(position)))
            .map(|position| match plan[position] {
                Some(SymbolPayment::Life) => ShardChoice::PayLife,
                Some(SymbolPayment::OneMana | SymbolPayment::TwoGeneric) | None => {
                    ShardChoice::PayMana
                }
            })
            .collect();
        let mut choice_cursor = 0;
        for (position, way) in plan.iter().enumerate() {
            let requirement = self.requirement(position);
            choice_cursor += usize::from(is_phyrexian_requirement(&requirement));
            match way {
                None => continue,
                Some(SymbolPayment::Life) => {
                    life.push(LifePayment { amount: 2 });
                    continue;
                }
                Some(SymbolPayment::TwoGeneric) => {
                    for _ in 0..2 {
                        let choice = spend_from_copy(&pool, |pool| {
                            spend_generic_eligible(pool, spell, None, pins)
                        });
                        let slot = CostSlot::Generic;
                        spent.push(self.take(&mut pool, slot, pins, &mut demand, choice)?);
                    }
                    continue;
                }
                Some(SymbolPayment::OneMana) => {}
            }
            let slot = one_mana_slot(&requirement)?;
            let future_demand = || {
                remaining_payment_color_demand(
                    shards,
                    &order[position + 1..],
                    Some(self.life_colors),
                    Some(&choices[choice_cursor..]),
                )
            };
            let ordinary: Vec<(ManaPool, ManaUnit)> = match requirement {
                ShardRequirement::Single(color)
                | ShardRequirement::Phyrexian(color)
                | ShardRequirement::TwoGenericHybrid(color)
                | ShardRequirement::TwoGenericHybridPhyrexian(color) => {
                    spend_from_copy(&pool, |pool| {
                        spend_for_required_type(
                            pool,
                            color,
                            spell,
                            permission,
                            pins,
                            quality_demand,
                        )
                    })
                    .into_iter()
                    .collect()
                }
                ShardRequirement::Hybrid(a, b) | ShardRequirement::HybridPhyrexian(a, b) => {
                    let color = select_hybrid_payment_color(
                        &pool,
                        a,
                        b,
                        hand_demand,
                        count_remaining_hybrid_shards(shards, order[position], a, b),
                        &mut preferred_hybrid_colors,
                        quality_demand,
                        spell,
                        pins,
                    );
                    let colors = (color, if color == a { b } else { a });
                    self.hybrid_choices(&pool, colors, pins, quality_demand)
                }
                ShardRequirement::ColorlessHybrid(color) => {
                    let colorless = ManaType::Colorless;
                    let first = quality_demand.hybrid_color(&pool, colorless, color, spell, pins);
                    let colors = (first, if first == color { colorless } else { color });
                    self.hybrid_choices(&pool, colors, pins, quality_demand)
                }
                ShardRequirement::Snow => {
                    quality_demand.snow -= 1;
                    spend_from_copy(&pool, |pool| {
                        spend_snow_unit(pool, spell, pins, Some(&future_demand().preferred))
                    })
                    .into_iter()
                    .collect()
                }
                ShardRequirement::TwoOrMoreColorSource => {
                    quality_demand.multicolor -= 1;
                    spend_from_copy(&pool, |pool| {
                        spend_two_or_more_color_source_eligible(
                            pool,
                            spell,
                            pins,
                            quality_demand,
                            &future_demand(),
                            None,
                            |_| None,
                        )
                    })
                    .into_iter()
                    .collect()
                }
                ShardRequirement::X => Vec::new(),
            };
            let unit = self.take(&mut pool, slot, pins, &mut demand, ordinary)?;
            if let ShardRequirement::Hybrid(a, b) | ShardRequirement::HybridPhyrexian(a, b) =
                requirement
            {
                if unit.color == a || unit.color == b {
                    remember_hybrid_payment_color(&mut preferred_hybrid_colors, a, b, unit.color);
                }
            }
            spent.push(unit);
        }
        for _ in 0..self.restricted_x_count {
            let choice = spend_from_copy(&pool, |pool| {
                spend_restricted_x_generic_eligible(
                    pool,
                    &self.restricted_x_types,
                    spell,
                    permission,
                    hand_demand,
                    pins,
                )
            });
            let slot = CostSlot::RestrictedGeneric;
            spent.push(self.take(&mut pool, slot, pins, &mut demand, choice)?);
        }
        // Only generic mana is left, which every remaining pin can pay, and pins
        // are spent first.
        for _ in 0..demand[self.slot_index(CostSlot::Generic)] {
            spent.push(spend_generic_eligible(&mut pool, spell, hand_demand, pins)?);
        }
        Some((spent, life))
    }

    /// CR 107.4e: The ordinary unit of each half, `colors.0` first, and of each
    /// permitted substitute.
    fn hybrid_choices(
        &self,
        pool: &ManaPool,
        colors: (ManaType, ManaType),
        pins: &[ManaPipId],
        quality_demand: SourceQualityDemand,
    ) -> Vec<(ManaPool, ManaUnit)> {
        hybrid_payment_colors(colors, self.permission)
            .filter_map(|color| {
                spend_from_copy(pool, |pool| {
                    spend_hybrid_color(pool, color, colors, self.spell, pins, quality_demand)
                })
            })
            .collect()
    }
}

/// The unit `spend` takes from a copy of `pool`, and that copy.
fn spend_from_copy(
    pool: &ManaPool,
    spend: impl FnOnce(&mut ManaPool) -> Option<ManaUnit>,
) -> Option<(ManaPool, ManaUnit)> {
    let mut rest = pool.clone();
    let unit = spend(&mut rest)?;
    Some((rest, unit))
}

/// CR 107.4e + CR 107.4f: The ways to pay `requirement`, given the player's choice
/// for a Phyrexian symbol.
fn symbol_payments(
    requirement: &ShardRequirement,
    choice: Option<ShardChoice>,
) -> &'static [SymbolPayment] {
    use SymbolPayment::{Life, OneMana, TwoGeneric};
    match (requirement, choice) {
        (ShardRequirement::X, _) => &[],
        (
            ShardRequirement::Single(_)
            | ShardRequirement::Hybrid(_, _)
            | ShardRequirement::ColorlessHybrid(_)
            | ShardRequirement::Snow
            | ShardRequirement::TwoOrMoreColorSource,
            _,
        ) => &[OneMana],
        (ShardRequirement::TwoGenericHybrid(_), _) => &[OneMana, TwoGeneric],
        (
            ShardRequirement::Phyrexian(_)
            | ShardRequirement::HybridPhyrexian(_, _)
            | ShardRequirement::TwoGenericHybridPhyrexian(_),
            Some(ShardChoice::PayLife),
        ) => &[Life],
        (
            ShardRequirement::Phyrexian(_) | ShardRequirement::HybridPhyrexian(_, _),
            Some(ShardChoice::PayMana),
        ) => &[OneMana],
        (ShardRequirement::Phyrexian(_) | ShardRequirement::HybridPhyrexian(_, _), None) => {
            &[OneMana, Life]
        }
        (ShardRequirement::TwoGenericHybridPhyrexian(_), Some(ShardChoice::PayMana)) => {
            &[OneMana, TwoGeneric]
        }
        (ShardRequirement::TwoGenericHybridPhyrexian(_), None) => &[OneMana, TwoGeneric, Life],
    }
}

/// The slot of a symbol paid with one mana.
fn one_mana_slot(requirement: &ShardRequirement) -> Option<CostSlot> {
    match *requirement {
        ShardRequirement::Single(color)
        | ShardRequirement::Phyrexian(color)
        | ShardRequirement::TwoGenericHybrid(color)
        | ShardRequirement::TwoGenericHybridPhyrexian(color) => Some(CostSlot::Typed(color, color)),
        ShardRequirement::Hybrid(a, b) | ShardRequirement::HybridPhyrexian(a, b) => {
            Some(CostSlot::Typed(a, b))
        }
        ShardRequirement::ColorlessHybrid(color) => {
            Some(CostSlot::Typed(ManaType::Colorless, color))
        }
        ShardRequirement::Snow => Some(CostSlot::Snow),
        ShardRequirement::TwoOrMoreColorSource => Some(CostSlot::MultiColorSource),
        ShardRequirement::X => None,
    }
}

/// Fills `demand`, the units each slot needs, from `offers`: how many units there
/// are of a kind, and the slots (as a mask) they can pay for. Returns how many
/// units of each offer are used, or `None` when some slot can't be filled.
///
/// This is a maximum flow by augmenting paths. A later offer moves the units of
/// earlier ones between slots but never displaces them, so earlier offers have
/// priority.
fn fill_slots(demand: &[usize], offers: &[(u64, usize)]) -> Option<Vec<usize>> {
    #[cfg(test)]
    record_payment_step();
    let mut open = demand.to_vec();
    let mut assigned = vec![vec![0usize; demand.len()]; offers.len()];
    let mut used = vec![0; offers.len()];
    for (offer, &(mask, count)) in offers.iter().enumerate() {
        if open.iter().all(|&open| open == 0) {
            break;
        }
        while used[offer] < count {
            // The slots reachable from this offer, each with the slot and the offer
            // whose units would move to it.
            let mut reached: Vec<Option<Option<(usize, usize)>>> = (0..demand.len())
                .map(|slot| (mask >> slot & 1 == 1).then_some(None))
                .collect();
            let mut queue: std::collections::VecDeque<_> = (0..demand.len())
                .filter(|&slot| reached[slot].is_some())
                .collect();
            let target = loop {
                let Some(slot) = queue.pop_front() else {
                    break None;
                };
                if open[slot] > 0 {
                    break Some(slot);
                }
                for (mover, units) in assigned.iter().enumerate().take(offer + 1) {
                    if units[slot] == 0 {
                        continue;
                    }
                    for (next, entry) in reached.iter_mut().enumerate() {
                        if entry.is_none() && offers[mover].0 >> next & 1 == 1 {
                            *entry = Some(Some((slot, mover)));
                            queue.push_back(next);
                        }
                    }
                }
            };
            let Some(target) = target else { break };
            let path: Vec<(usize, usize, usize)> = std::iter::successors(
                reached[target]
                    .flatten()
                    .map(|(from, mover)| (from, target, mover)),
                |&(slot, _, _)| {
                    reached[slot]
                        .flatten()
                        .map(|(from, mover)| (from, slot, mover))
                },
            )
            .collect();
            let amount = path
                .iter()
                .map(|&(from, _, mover)| assigned[mover][from])
                .fold(open[target].min(count - used[offer]), usize::min);
            for &(from, to, mover) in &path {
                assigned[mover][from] -= amount;
                assigned[mover][to] += amount;
            }
            let first = path.last().map_or(target, |&(from, _, _)| from);
            assigned[offer][first] += amount;
            open[target] -= amount;
            used[offer] += amount;
        }
    }
    open.iter().all(|&open| open == 0).then_some(used)
}

/// CR 106.6 + CR 609.4b: Whether only some mana may substitute for a color while
/// the pool holds mana that can't pay generic costs.
fn substitution_strands_typed_only(pool: &ManaPool, permission: Option<ManaSpendPolicy>) -> bool {
    permission.is_some_and(ManaSpendPolicy::has_filtered_inputs) && holds_typed_only(pool)
}

/// A symbol whose payer is chosen together with the rest of the cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchedSymbol {
    /// Paid with one unit of this type, or a permitted substitute.
    Typed(ManaType),
    /// CR 107.4e: {2/C}, paid as `Typed` or with two generic mana.
    TypedOrTwoGeneric(ManaType),
}

/// CR 106.6 + CR 609.4b: The search `requirement` takes part in, if any. When only
/// some mana may substitute while the pool holds mana that can't pay generic costs,
/// either order of preference between the two can strand a cost. A Phyrexian symbol
/// takes part once the player has chosen to pay it with mana (CR 107.4f).
fn searched_symbol(
    requirement: &ShardRequirement,
    choice: Option<ShardChoice>,
    pool: &ManaPool,
    permission: Option<ManaSpendPolicy>,
) -> Option<SearchedSymbol> {
    if !substitution_strands_typed_only(pool, permission) {
        return None;
    }
    let pays_mana = choice == Some(ShardChoice::PayMana);
    match *requirement {
        ShardRequirement::Single(color) => permission
            .is_some_and(|policy| !policy.substitution_types(color).is_empty())
            .then_some(SearchedSymbol::Typed(color)),
        ShardRequirement::Phyrexian(color) => pays_mana.then_some(SearchedSymbol::Typed(color)),
        ShardRequirement::TwoGenericHybrid(color) => Some(SearchedSymbol::TypedOrTwoGeneric(color)),
        // K'rrik's {2/B}.
        ShardRequirement::TwoGenericHybridPhyrexian(color) => {
            pays_mana.then_some(SearchedSymbol::TypedOrTwoGeneric(color))
        }
        // Both halves of these are searched by `pay_hybrid_and_suffix`.
        ShardRequirement::Hybrid(_, _)
        | ShardRequirement::ColorlessHybrid(_)
        | ShardRequirement::HybridPhyrexian(_, _)
        | ShardRequirement::Snow
        | ShardRequirement::TwoOrMoreColorSource
        | ShardRequirement::X => None,
    }
}

/// CR 107.4f + CR 118.3: The mana that may pay a Phyrexian symbol without
/// starving the generic portion of the cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhyrexianManaSource {
    AnyEligible,
    /// Every unit that can pay generic is needed for it.
    TypedOnly,
    Unavailable,
}

fn phyrexian_mana_source(
    pool: &ManaPool,
    generic: u32,
    colors: &[ManaType],
    spell: Option<&PaymentContext<'_>>,
    permission: Option<ManaSpendPolicy>,
) -> PhyrexianManaSource {
    let generic_payers = pool.count_where(|unit| !is_typed_only(unit));
    match generic_payers.cmp(&(generic as usize)) {
        std::cmp::Ordering::Greater => PhyrexianManaSource::AnyEligible,
        std::cmp::Ordering::Equal
            if spend_typed_only(&mut pool.clone(), colors, spell, permission, &[]).is_some() =>
        {
            PhyrexianManaSource::TypedOnly
        }
        std::cmp::Ordering::Equal | std::cmp::Ordering::Less => PhyrexianManaSource::Unavailable,
    }
}

/// CR 106.6 + CR 107.4f: Pays a symbol of one of `colors` with mana that can't
/// pay generic costs. Selecting among those units alone keeps an exact-color
/// preference from taking one the generic portion needs.
fn spend_typed_only(
    pool: &mut ManaPool,
    colors: &[ManaType],
    spell: Option<&PaymentContext<'_>>,
    permission: Option<ManaSpendPolicy>,
    pins: &[ManaPipId],
) -> Option<ManaUnit> {
    if !holds_typed_only(pool) {
        return None;
    }
    let mut typed_only = pool.clone();
    typed_only.retain_shapes(is_typed_only);
    let unit = colors.iter().find_map(|&color| {
        spend_for_required_type(
            &mut typed_only,
            color,
            spell,
            permission,
            pins,
            SourceQualityDemand::default(),
        )
    })?;
    pool.remove_exact(std::slice::from_ref(&unit)).ok()?;
    Some(unit)
}

#[allow(clippy::too_many_arguments)]
fn pay_cost_with_demand_and_choices_from(
    pool: &mut ManaPool,
    continuation: PaymentContinuation<'_>,
    hand_demand: Option<&ColorDemand>,
    spell: Option<&PaymentContext<'_>>,
    mana_spend_permission: Option<ManaSpendPolicy>,
    phyrexian_choices: Option<&[ShardChoice]>,
    life_colors: crate::types::mana::LifePaymentColors,
    pins: &[ManaPipId],
    mut choice_cursor: usize,
    mut preferred_hybrid_colors: Vec<(ManaType, ManaType, ManaType)>,
    max_life_payments: Option<usize>,
    failed_states: &mut FailedPaymentStates,
) -> Result<(Vec<ManaUnit>, Vec<LifePayment>), PaymentError> {
    let PaymentContinuation {
        shards,
        generic,
        order,
        next_position,
        mut quality_demand,
    } = continuation;
    let any_color = mana_spend_permission.is_some();
    let uniform_concession =
        any_color && !mana_spend_permission.is_some_and(ManaSpendPolicy::has_filtered_inputs);
    let mut spent = Vec::new();
    let mut life_payments = Vec::new();
    for (position, &idx) in order.iter().enumerate().skip(next_position) {
        let requirement = effective_shard_requirement(shard_to_mana_type(shards[idx]), life_colors);
        let choice = is_phyrexian_requirement(&requirement)
            .then(|| phyrexian_choices.and_then(|choices| choices.get(choice_cursor).copied()))
            .flatten();
        if let Some(symbol) = searched_symbol(&requirement, choice, pool, mana_spend_permission) {
            let (suffix_spent, suffix_life) = PaymentContinuation {
                next_position: position + 1,
                quality_demand,
                ..continuation
            }
            .pay_symbol_and_suffix(
                pool,
                symbol,
                hand_demand,
                spell,
                mana_spend_permission,
                phyrexian_choices,
                life_colors,
                pins,
                choice_cursor + usize::from(choice.is_some()),
                &preferred_hybrid_colors,
                max_life_payments.map(|limit| limit.saturating_sub(life_payments.len())),
                failed_states,
            )?;
            spent.extend(suffix_spent);
            life_payments.extend(suffix_life);
            // CR 107.4f + CR 118.3: the suffix budget cannot forgive
            // life already committed by the prefix. Check the whole payment.
            if max_life_payments.is_some_and(|limit| life_payments.len() > limit) {
                return Err(PaymentError::InsufficientMana);
            }
            return Ok((spent, life_payments));
        }
        match requirement {
            ShardRequirement::Single(mt) => {
                let unit = spend_for_required_type(
                    pool,
                    mt,
                    spell,
                    mana_spend_permission,
                    pins,
                    quality_demand,
                )
                .ok_or(PaymentError::InsufficientMana)?;
                spent.push(unit);
            }
            // CR 107.4e: Hybrid mana — pay with either half.
            ShardRequirement::Hybrid(a, b) => {
                if uniform_concession {
                    let unit = spend_any_for_required_colors(
                        pool,
                        &[a, b],
                        spell,
                        mana_spend_permission.unwrap_or_default(),
                        None,
                        pins,
                        quality_demand,
                        ManaCostComponent::Typed,
                    )
                    .ok_or(PaymentError::InsufficientMana)?;
                    spent.push(unit);
                } else {
                    let remaining_pair_shards = count_remaining_hybrid_shards(shards, idx, a, b);
                    let color = select_hybrid_payment_color(
                        pool,
                        a,
                        b,
                        hand_demand,
                        remaining_pair_shards,
                        &mut preferred_hybrid_colors,
                        quality_demand,
                        spell,
                        pins,
                    );
                    let (suffix_spent, suffix_life) = PaymentContinuation {
                        next_position: position + 1,
                        quality_demand,
                        ..continuation
                    }
                    .pay_hybrid_and_suffix(
                        pool,
                        (color, if color == a { b } else { a }),
                        hand_demand,
                        spell,
                        mana_spend_permission,
                        phyrexian_choices,
                        life_colors,
                        pins,
                        choice_cursor,
                        &preferred_hybrid_colors,
                        max_life_payments.map(|limit| limit.saturating_sub(life_payments.len())),
                        failed_states,
                    )?;
                    spent.extend(suffix_spent);
                    life_payments.extend(suffix_life);
                    // CR 107.4f + CR 118.3: the suffix budget cannot forgive
                    // life already committed by the prefix. Check the whole payment.
                    if max_life_payments.is_some_and(|limit| life_payments.len() > limit) {
                        return Err(PaymentError::InsufficientMana);
                    }
                    return Ok((spent, life_payments));
                }
            }
            // CR 107.4f: Phyrexian mana — pay color or 2 life.
            ShardRequirement::Phyrexian(color) => {
                let explicit_choice =
                    phyrexian_choices.and_then(|choices| choices.get(choice_cursor).copied());
                if explicit_choice.is_some() {
                    choice_cursor += 1;
                }
                match explicit_choice {
                    Some(ShardChoice::PayLife) => {
                        life_payments.push(LifePayment { amount: 2 });
                    }
                    Some(ShardChoice::PayMana) => {
                        let unit = spend_for_required_type(
                            pool,
                            color,
                            spell,
                            mana_spend_permission,
                            pins,
                            quality_demand,
                        )
                        .ok_or(PaymentError::InsufficientMana)?;
                        spent.push(unit);
                    }
                    None => {
                        // CR 107.4f + CR 118.3: Auto-decide — prefer mana only
                        // when spending it won't starve the generic portion.
                        let mana_ok = match phyrexian_mana_source(
                            pool,
                            generic,
                            &[color],
                            spell,
                            mana_spend_permission,
                        ) {
                            PhyrexianManaSource::AnyEligible => spend_for_required_type(
                                pool,
                                color,
                                spell,
                                mana_spend_permission,
                                pins,
                                quality_demand,
                            ),
                            PhyrexianManaSource::TypedOnly => {
                                spend_typed_only(pool, &[color], spell, mana_spend_permission, pins)
                            }
                            PhyrexianManaSource::Unavailable => None,
                        };
                        if let Some(unit) = mana_ok {
                            spent.push(unit);
                        } else {
                            life_payments.push(LifePayment { amount: 2 });
                        }
                    }
                }
            }
            // CR 107.4e: Monocolored hybrid {2/C} — pay 1 colored or 2 generic.
            ShardRequirement::TwoGenericHybrid(color) => {
                if let Some(unit) = spend_for_required_type(
                    pool,
                    color,
                    spell,
                    mana_spend_permission,
                    pins,
                    quality_demand,
                ) {
                    spent.push(unit);
                } else {
                    for _ in 0..2 {
                        let unit = spend_generic_eligible(pool, spell, None, pins)
                            .ok_or(PaymentError::InsufficientMana)?;
                        spent.push(unit);
                    }
                }
            }
            // CR 107.4h: Snow mana {S} — paid with mana from a snow source.
            ShardRequirement::Snow => {
                quality_demand.snow -= 1;
                let future_demand = remaining_payment_color_demand(
                    shards,
                    &order[position + 1..],
                    Some(life_colors),
                    phyrexian_choices.map(|choices| &choices[choice_cursor..]),
                );
                let unit = spend_snow_unit(pool, spell, pins, Some(&future_demand.preferred))
                    .ok_or(PaymentError::InsufficientMana)?;
                spent.push(unit);
            }
            ShardRequirement::TwoOrMoreColorSource => {
                quality_demand.multicolor -= 1;
                let future_demand = remaining_payment_color_demand(
                    shards,
                    &order[position + 1..],
                    Some(life_colors),
                    phyrexian_choices.map(|choices| &choices[choice_cursor..]),
                );
                let suffix = PaymentContinuation {
                    next_position: position + 1,
                    quality_demand,
                    ..continuation
                };
                let minimum_life = suffix.minimum_life_after_z(
                    pool,
                    spell,
                    mana_spend_permission,
                    phyrexian_choices.map(|choices| &choices[choice_cursor..]),
                    life_colors,
                );
                // CR 118.3 + CR 119.8: no allocation of the remaining Z
                // units can pay an unavoidable life cost beyond this budget.
                // Reject before enumerating equivalent Z permutations.
                if minimum_life.is_some_and(|minimum| {
                    max_life_payments
                        .is_some_and(|limit| minimum > limit.saturating_sub(life_payments.len()))
                }) {
                    return Err(PaymentError::InsufficientMana);
                }
                let unit = spend_two_or_more_color_source_eligible(
                    pool,
                    spell,
                    pins,
                    quality_demand,
                    &future_demand,
                    minimum_life,
                    |remaining| {
                        #[cfg(test)]
                        let _work_attempt = HybridWorkRoot::payment("payment Z proof", suffix);
                        pay_cost_with_demand_and_choices_from(
                            &mut remaining.clone(),
                            PaymentContinuation {
                                next_position: position + 1,
                                quality_demand,
                                ..continuation
                            },
                            hand_demand,
                            spell,
                            mana_spend_permission,
                            phyrexian_choices,
                            life_colors,
                            pins,
                            choice_cursor,
                            preferred_hybrid_colors.clone(),
                            max_life_payments
                                .map(|limit| limit.saturating_sub(life_payments.len())),
                            &mut FailedPaymentStates::default(),
                        )
                        .ok()
                        .map(|(_, life)| life.len())
                    },
                )
                .ok_or(PaymentError::InsufficientMana)?;
                spent.push(unit);
            }
            // CR 107.3: {X} defaults to 0; caller specifies X value separately.
            ShardRequirement::X => {}
            // CR 107.4e + CR 601.2h: prefer colorless only when that half
            // leaves a complete payment of the remaining cost.
            ShardRequirement::ColorlessHybrid(color) => {
                if uniform_concession {
                    let unit = spend_any_for_required_colors(
                        pool,
                        &[ManaType::Colorless, color],
                        spell,
                        mana_spend_permission.unwrap_or_default(),
                        None,
                        pins,
                        quality_demand,
                        ManaCostComponent::Typed,
                    )
                    .ok_or(PaymentError::InsufficientMana)?;
                    spent.push(unit);
                } else {
                    let selected =
                        quality_demand.hybrid_color(pool, ManaType::Colorless, color, spell, pins);
                    let (suffix_spent, suffix_life) = PaymentContinuation {
                        next_position: position + 1,
                        quality_demand,
                        ..continuation
                    }
                    .pay_hybrid_and_suffix(
                        pool,
                        (
                            selected,
                            if selected == color {
                                ManaType::Colorless
                            } else {
                                color
                            },
                        ),
                        hand_demand,
                        spell,
                        mana_spend_permission,
                        phyrexian_choices,
                        life_colors,
                        pins,
                        choice_cursor,
                        &preferred_hybrid_colors,
                        max_life_payments.map(|limit| limit.saturating_sub(life_payments.len())),
                        failed_states,
                    )?;
                    spent.extend(suffix_spent);
                    life_payments.extend(suffix_life);
                    // CR 107.4f + CR 118.3: the suffix budget cannot forgive
                    // life already committed by the prefix. Check the whole payment.
                    if max_life_payments.is_some_and(|limit| life_payments.len() > limit) {
                        return Err(PaymentError::InsufficientMana);
                    }
                    return Ok((spent, life_payments));
                }
            }
            // CR 107.4f: Hybrid Phyrexian — pay either color or 2 life.
            ShardRequirement::HybridPhyrexian(a, b) => {
                let explicit_choice =
                    phyrexian_choices.and_then(|choices| choices.get(choice_cursor).copied());
                if explicit_choice.is_some() {
                    choice_cursor += 1;
                }
                match explicit_choice {
                    Some(ShardChoice::PayLife) => {
                        life_payments.push(LifePayment { amount: 2 });
                    }
                    Some(ShardChoice::PayMana) => {
                        let unit = if uniform_concession {
                            spend_any_for_required_colors(
                                pool,
                                &[a, b],
                                spell,
                                mana_spend_permission.unwrap_or_default(),
                                None,
                                pins,
                                quality_demand,
                                ManaCostComponent::Typed,
                            )
                        } else {
                            let remaining_pair_shards =
                                count_remaining_hybrid_shards(shards, idx, a, b);
                            let color = select_hybrid_payment_color(
                                pool,
                                a,
                                b,
                                hand_demand,
                                remaining_pair_shards,
                                &mut preferred_hybrid_colors,
                                quality_demand,
                                spell,
                                pins,
                            );
                            let (suffix_spent, suffix_life) = PaymentContinuation {
                                next_position: position + 1,
                                quality_demand,
                                ..continuation
                            }
                            .pay_hybrid_and_suffix(
                                pool,
                                (color, if color == a { b } else { a }),
                                hand_demand,
                                spell,
                                mana_spend_permission,
                                phyrexian_choices,
                                life_colors,
                                pins,
                                choice_cursor,
                                &preferred_hybrid_colors,
                                max_life_payments
                                    .map(|limit| limit.saturating_sub(life_payments.len())),
                                failed_states,
                            )?;
                            spent.extend(suffix_spent);
                            life_payments.extend(suffix_life);
                            // CR 107.4f + CR 118.3: the suffix budget cannot forgive
                            // life already committed by the prefix. Check the whole payment.
                            if max_life_payments.is_some_and(|limit| life_payments.len() > limit) {
                                return Err(PaymentError::InsufficientMana);
                            }
                            return Ok((spent, life_payments));
                        }
                        .ok_or(PaymentError::InsufficientMana)?;
                        spent.push(unit);
                    }
                    None => {
                        // CR 107.4f + CR 118.3: Auto-decide — prefer mana only
                        // when spending it won't starve the generic portion.
                        let source = phyrexian_mana_source(
                            pool,
                            generic,
                            &[a, b],
                            spell,
                            mana_spend_permission,
                        );
                        let mana_ok = if source != PhyrexianManaSource::Unavailable {
                            if uniform_concession && source == PhyrexianManaSource::TypedOnly {
                                spend_typed_only(pool, &[a, b], spell, mana_spend_permission, pins)
                            } else if uniform_concession {
                                spend_any_for_required_colors(
                                    pool,
                                    &[a, b],
                                    spell,
                                    mana_spend_permission.unwrap_or_default(),
                                    None,
                                    pins,
                                    quality_demand,
                                    ManaCostComponent::Typed,
                                )
                            } else {
                                let remaining_pair_shards =
                                    count_remaining_hybrid_shards(shards, idx, a, b);
                                let color = select_hybrid_payment_color(
                                    pool,
                                    a,
                                    b,
                                    hand_demand,
                                    remaining_pair_shards,
                                    &mut preferred_hybrid_colors,
                                    quality_demand,
                                    spell,
                                    pins,
                                );
                                if let Ok((suffix_spent, suffix_life)) = (PaymentContinuation {
                                    next_position: position + 1,
                                    quality_demand,
                                    ..continuation
                                })
                                .pay_hybrid_and_suffix(
                                    pool,
                                    (color, if color == a { b } else { a }),
                                    hand_demand,
                                    spell,
                                    mana_spend_permission,
                                    phyrexian_choices,
                                    life_colors,
                                    pins,
                                    choice_cursor,
                                    &preferred_hybrid_colors,
                                    max_life_payments
                                        .map(|limit| limit.saturating_sub(life_payments.len())),
                                    failed_states,
                                ) {
                                    spent.extend(suffix_spent);
                                    life_payments.extend(suffix_life);
                                    // CR 107.4f + CR 118.3: the suffix budget cannot forgive
                                    // life already committed by the prefix. Check the whole payment.
                                    if max_life_payments
                                        .is_some_and(|limit| life_payments.len() > limit)
                                    {
                                        return Err(PaymentError::InsufficientMana);
                                    }
                                    return Ok((spent, life_payments));
                                }
                                None
                            }
                        } else {
                            None
                        };
                        if let Some(unit) = mana_ok {
                            spent.push(unit);
                        } else {
                            life_payments.push(LifePayment { amount: 2 });
                        }
                    }
                }
            }
            // CR 107.4f + CR 107.4e: K'rrik-promoted {2/C} — pay 1
            // colored mana, 2 generic mana, or 2 life. Honors explicit
            // ShardChoice when supplied; otherwise auto-decides via the
            // same generic-starvation heuristic as plain Phyrexian.
            ShardRequirement::TwoGenericHybridPhyrexian(color) => {
                let explicit_choice =
                    phyrexian_choices.and_then(|choices| choices.get(choice_cursor).copied());
                if explicit_choice.is_some() {
                    choice_cursor += 1;
                }
                match explicit_choice {
                    Some(ShardChoice::PayLife) => {
                        life_payments.push(LifePayment { amount: 2 });
                    }
                    Some(ShardChoice::PayMana) => {
                        // Mirror auto-pay preference: 1 colored, then 2 generic.
                        if let Some(unit) = spend_for_required_type(
                            pool,
                            color,
                            spell,
                            mana_spend_permission,
                            pins,
                            quality_demand,
                        ) {
                            spent.push(unit);
                        } else {
                            for _ in 0..2 {
                                let unit = spend_generic_eligible(pool, spell, None, pins)
                                    .ok_or(PaymentError::InsufficientMana)?;
                                spent.push(unit);
                            }
                        }
                    }
                    None => {
                        // CR 107.4f + CR 118.3: prefer mana only when
                        // spending it won't starve generic.
                        let mana_paid = match phyrexian_mana_source(
                            pool,
                            generic,
                            &[color],
                            spell,
                            mana_spend_permission,
                        ) {
                            PhyrexianManaSource::AnyEligible => {
                                if let Some(u) = spend_for_required_type(
                                    pool,
                                    color,
                                    spell,
                                    mana_spend_permission,
                                    pins,
                                    quality_demand,
                                ) {
                                    spent.push(u);
                                    true
                                } else {
                                    // 2-generic fallback (atomic).
                                    let mut backup = pool.clone();
                                    let mut tmp_spent: Vec<ManaUnit> = Vec::new();
                                    let ok = (0..2).all(|_| {
                                        if let Some(u) =
                                            spend_generic_eligible(&mut backup, spell, None, pins)
                                        {
                                            tmp_spent.push(u);
                                            true
                                        } else {
                                            false
                                        }
                                    });
                                    if ok {
                                        *pool = backup;
                                        spent.append(&mut tmp_spent);
                                        true
                                    } else {
                                        false
                                    }
                                }
                            }
                            PhyrexianManaSource::TypedOnly => {
                                let unit = spend_typed_only(
                                    pool,
                                    &[color],
                                    spell,
                                    mana_spend_permission,
                                    pins,
                                );
                                let paid = unit.is_some();
                                spent.extend(unit);
                                paid
                            }
                            PhyrexianManaSource::Unavailable => false,
                        };
                        if !mana_paid {
                            life_payments.push(LifePayment { amount: 2 });
                        }
                    }
                }
            }
        }
    }

    // CR 107.4b + CR 601.2b/h: Generic mana can be paid with any type of mana,
    // except for generic pips constrained by a "Spend only [colors] mana on X" restriction.
    let (restricted_x_types, restricted_x_count) = restricted_x_generic(spell, generic);

    for _ in 0..restricted_x_count {
        let unit = spend_restricted_x_generic_eligible(
            pool,
            &restricted_x_types,
            spell,
            mana_spend_permission,
            hand_demand,
            pins,
        )
        .ok_or(PaymentError::InsufficientMana)?;
        spent.push(unit);
    }
    for _ in restricted_x_count..(generic as usize) {
        let unit = spend_generic_eligible(pool, spell, hand_demand, pins)
            .ok_or(PaymentError::InsufficientMana)?;
        spent.push(unit);
    }

    if max_life_payments.is_some_and(|limit| life_payments.len() > limit) {
        return Err(PaymentError::InsufficientMana);
    }
    Ok((spent, life_payments))
}

/// CR 107.3 + CR 601.2b: The mana types a "Spend only [colors] mana on X"
/// restriction allows, and how many of the `generic` pips it covers.
fn restricted_x_generic(
    spell: Option<&PaymentContext<'_>>,
    generic: u32,
) -> (Vec<ManaType>, usize) {
    match spell {
        Some(PaymentContext::Spell(meta)) => {
            meta.spend_only_on_x_colors
                .as_ref()
                .map_or_else(Default::default, |colors| {
                    (
                        colors.iter().copied().map(ManaType::from).collect(),
                        generic.min(meta.spend_only_on_x_generic_count) as usize,
                    )
                })
        }
        Some(_) | None => (Vec::new(), 0),
    }
}

/// CR 107.4f + CR 118.13a + CR 601.2b: Compute the per-shard `ShardOptions` for each
/// Phyrexian shard in `cost`, given the caster's post-auto-tap pool, spell context, and
/// life budget.
///
/// Returns `Vec<PhyrexianShard>` aligned with the order of Phyrexian shards in `cost`.
/// Each shard records the colored mana availability (`ManaOnly`, `LifeOnly`, or `ManaOrLife`)
/// so the UI can render only legal choices and the engine can decide whether to pause at
/// `WaitingFor::PhyrexianPayment` before life would be deducted.
///
/// The computation is a simulated dry-run: we spend mana from a cloned pool in order,
/// checking each Phyrexian shard's mana option against the pool state *after* previous
/// non-Phyrexian shards have consumed their mana. This matches the ordering used by
/// `pay_cost_with_demand_and_choices`.
pub fn compute_phyrexian_shards(
    pool: &ManaPool,
    cost: &ManaCost,
    spell: Option<&PaymentContext<'_>>,
    permissions: crate::types::mana::CostPermissionContext,
) -> Vec<crate::types::game_state::PhyrexianShard> {
    use crate::types::game_state::{PhyrexianShard, ShardOptions};

    let mana_spend_permission = permissions.mana_spend_permission;
    let any_color = mana_spend_permission.is_some();
    let uniform_concession =
        any_color && !mana_spend_permission.is_some_and(ManaSpendPolicy::has_filtered_inputs);
    let max_life_payments = permissions.max_life;
    let life_colors = permissions.life_colors;
    let (shards, generic) = match cost {
        ManaCost::Cost { shards, generic } => (shards, *generic),
        _ => return Vec::new(),
    };
    // CR 106.6 + CR 609.4b: the simulated prefix below commits one unit to each
    // symbol. The payer searches those choices here, so ask it instead.
    if substitution_strands_typed_only(pool, mana_spend_permission) {
        return phyrexian_shards_the_payer_accepts(pool, cost, shards, spell, permissions);
    }

    let mut sim = pool.clone();
    let mut quality_demand = SourceQualityDemand::from_shards(shards);
    let mut results = Vec::new();
    let mut preferred_hybrid_colors: Vec<(ManaType, ManaType, ManaType)> = Vec::new();
    // CR 107.4f + CR 118.3 + CR 119.8: Strict shards and forced Phyrexian
    // payments consume the simulated resources. A ManaOrLife shard must leave
    // both resources uncommitted: another identical shard may legally take the
    // contested mana while this one pays life. Aggregate route feasibility is
    // checked when the complete choice vector is generated and submitted.
    let mut life_budget = max_life_payments;

    // CR 107.4f + CR 118.3: Resolve non-Phyrexian shards first (consuming their
    // mana from `sim`), then the deferred Phyrexian shards — so each shard's
    // `ShardOptions` reflects the pool after every strict requirement is met
    // (see `payment_shard_order`). K'rrik promotion is applied per shard.
    let order = payment_shard_order(shards, Some(life_colors), mana_spend_permission);
    for (position, &idx) in order.iter().enumerate() {
        match effective_shard_requirement(shard_to_mana_type(shards[idx]), life_colors) {
            ShardRequirement::Single(mt) => {
                let _ = spend_for_required_type(
                    &mut sim,
                    mt,
                    spell,
                    mana_spend_permission,
                    &[],
                    quality_demand,
                );
            }
            ShardRequirement::Hybrid(a, b) => {
                if uniform_concession {
                    let _ = spend_any_for_required_colors(
                        &mut sim,
                        &[a, b],
                        spell,
                        mana_spend_permission.unwrap_or_default(),
                        None,
                        &[],
                        quality_demand,
                        ManaCostComponent::Typed,
                    );
                } else {
                    let remaining_pair_shards = count_remaining_hybrid_shards(shards, idx, a, b);
                    let color = select_hybrid_payment_color(
                        &sim,
                        a,
                        b,
                        None,
                        remaining_pair_shards,
                        &mut preferred_hybrid_colors,
                        quality_demand,
                        spell,
                        &[],
                    );
                    let color = PaymentContinuation {
                        shards,
                        generic,
                        order: &order,
                        next_position: position + 1,
                        quality_demand,
                    }
                    .hybrid_color_for_preview(
                        &sim,
                        (color, if color == a { b } else { a }),
                        spell,
                        mana_spend_permission,
                        life_colors,
                        life_budget,
                        &mut preferred_hybrid_colors,
                    );
                    let _ = spend_hybrid_color(&mut sim, color, (a, b), spell, &[], quality_demand);
                }
            }
            ShardRequirement::Phyrexian(color) => {
                // CR 107.4f + CR 118.3: Only offer mana when spending it
                // wouldn't starve the generic portion of the cost.
                let source =
                    phyrexian_mana_source(&sim, generic, &[color], spell, mana_spend_permission);
                let effective_mana = match source {
                    PhyrexianManaSource::AnyEligible => {
                        sim_phyrexian_mana_available(&sim, spell, mana_spend_permission, color)
                    }
                    PhyrexianManaSource::TypedOnly => true,
                    PhyrexianManaSource::Unavailable => false,
                };
                let life_available = life_budget > 0;
                let options = match (effective_mana, life_available) {
                    (true, true) => ShardOptions::ManaOrLife,
                    (true, false) => ShardOptions::ManaOnly,
                    (false, true) => ShardOptions::LifeOnly,
                    // Unpayable: this should be gated by `can_pay_for_spell` upstream.
                    // If we reach here, treat as ManaOnly — payment will error, surfaced
                    // to the caller as ActionNotAllowed.
                    (false, false) => ShardOptions::ManaOnly,
                };
                results.push(PhyrexianShard {
                    shard_index: idx,
                    color: mana_type_to_color_fallback(color),
                    options,
                });
                if matches!(options, ShardOptions::ManaOnly)
                    && source == PhyrexianManaSource::TypedOnly
                {
                    let _ = spend_typed_only(&mut sim, &[color], spell, mana_spend_permission, &[]);
                } else if matches!(options, ShardOptions::ManaOnly) {
                    let _ = spend_for_required_type(
                        &mut sim,
                        color,
                        spell,
                        mana_spend_permission,
                        &[],
                        quality_demand,
                    );
                } else if matches!(options, ShardOptions::LifeOnly) {
                    life_budget = life_budget.saturating_sub(1);
                }
            }
            ShardRequirement::TwoGenericHybrid(color) => {
                if spend_for_required_type(
                    &mut sim,
                    color,
                    spell,
                    mana_spend_permission,
                    &[],
                    quality_demand,
                )
                .is_none()
                {
                    for _ in 0..2 {
                        let _ = spend_generic_eligible(&mut sim, spell, None, &[]);
                    }
                }
            }
            ShardRequirement::Snow => {
                quality_demand.snow -= 1;
                let future_demand = remaining_payment_color_demand(
                    shards,
                    &order[position + 1..],
                    Some(life_colors),
                    None,
                );
                let _ = spend_snow_unit(&mut sim, spell, &[], Some(&future_demand.preferred));
            }
            ShardRequirement::TwoOrMoreColorSource => {
                quality_demand.multicolor -= 1;
                let future_demand = remaining_payment_color_demand(
                    shards,
                    &order[position + 1..],
                    Some(life_colors),
                    None,
                );
                let suffix = PaymentContinuation {
                    shards,
                    generic,
                    order: &order,
                    next_position: position + 1,
                    quality_demand,
                };
                let minimum_life = suffix.minimum_life_after_z(
                    &sim,
                    spell,
                    mana_spend_permission,
                    None,
                    life_colors,
                );
                let _ = spend_two_or_more_color_source_eligible(
                    &mut sim,
                    spell,
                    &[],
                    quality_demand,
                    &future_demand,
                    minimum_life,
                    |remaining| {
                        #[cfg(test)]
                        let _work_attempt = HybridWorkRoot::payment("preview Z proof", suffix);
                        pay_cost_with_demand_and_choices_from(
                            &mut remaining.clone(),
                            PaymentContinuation {
                                shards,
                                generic,
                                order: &order,
                                next_position: position + 1,
                                quality_demand,
                            },
                            None,
                            spell,
                            mana_spend_permission,
                            None,
                            life_colors,
                            &[],
                            0,
                            preferred_hybrid_colors.clone(),
                            Some(usize::try_from(life_budget).unwrap_or(usize::MAX)),
                            &mut FailedPaymentStates::default(),
                        )
                        .ok()
                        .map(|(_, life)| life.len())
                    },
                );
            }
            ShardRequirement::X => {}
            ShardRequirement::ColorlessHybrid(color) => {
                if uniform_concession {
                    let _ = spend_any_for_required_colors(
                        &mut sim,
                        &[ManaType::Colorless, color],
                        spell,
                        mana_spend_permission.unwrap_or_default(),
                        None,
                        &[],
                        quality_demand,
                        ManaCostComponent::Typed,
                    );
                } else {
                    let selected =
                        quality_demand.hybrid_color(&sim, ManaType::Colorless, color, spell, &[]);
                    let selected = PaymentContinuation {
                        shards,
                        generic,
                        order: &order,
                        next_position: position + 1,
                        quality_demand,
                    }
                    .hybrid_color_for_preview(
                        &sim,
                        (
                            selected,
                            if selected == color {
                                ManaType::Colorless
                            } else {
                                color
                            },
                        ),
                        spell,
                        mana_spend_permission,
                        life_colors,
                        life_budget,
                        &mut preferred_hybrid_colors,
                    );
                    let _ = spend_hybrid_color(
                        &mut sim,
                        selected,
                        (ManaType::Colorless, color),
                        spell,
                        &[],
                        quality_demand,
                    );
                }
            }
            ShardRequirement::HybridPhyrexian(a, b) => {
                let mana_available = if any_color {
                    sim_any_for_required_colors_available(
                        &sim,
                        spell,
                        mana_spend_permission.unwrap_or_default(),
                        &[a, b],
                    )
                } else {
                    sim_color_available(&sim, spell, a) || sim_color_available(&sim, spell, b)
                };
                // CR 107.4f + CR 118.3: Only offer mana when spending it
                // wouldn't starve the generic portion of the cost.
                let source =
                    phyrexian_mana_source(&sim, generic, &[a, b], spell, mana_spend_permission);
                let effective_mana = match source {
                    PhyrexianManaSource::AnyEligible => mana_available,
                    PhyrexianManaSource::TypedOnly => true,
                    PhyrexianManaSource::Unavailable => false,
                };
                let life_available = life_budget > 0;
                let options = match (effective_mana, life_available) {
                    (true, true) => ShardOptions::ManaOrLife,
                    (true, false) => ShardOptions::ManaOnly,
                    (false, true) => ShardOptions::LifeOnly,
                    (false, false) => ShardOptions::ManaOnly,
                };
                // CR 107.4f: The printed hybrid-Phyrexian shard shows two colors; surface the
                // first component in `PhyrexianShard.color` for UI display. The payment path
                // chooses the actual spend color via `auto_pay_hybrid`.
                results.push(PhyrexianShard {
                    shard_index: idx,
                    color: mana_type_to_color_fallback(a),
                    options,
                });
                if matches!(options, ShardOptions::ManaOnly)
                    && source == PhyrexianManaSource::TypedOnly
                {
                    let _ = spend_typed_only(&mut sim, &[a, b], spell, mana_spend_permission, &[]);
                } else if matches!(options, ShardOptions::ManaOnly) {
                    let _ = if any_color {
                        spend_any_for_required_colors(
                            &mut sim,
                            &[a, b],
                            spell,
                            mana_spend_permission.unwrap_or_default(),
                            None,
                            &[],
                            quality_demand,
                            ManaCostComponent::Typed,
                        )
                    } else {
                        let remaining_pair_shards =
                            count_remaining_hybrid_shards(shards, idx, a, b);
                        let color = select_hybrid_payment_color(
                            &sim,
                            a,
                            b,
                            None,
                            remaining_pair_shards,
                            &mut preferred_hybrid_colors,
                            quality_demand,
                            spell,
                            &[],
                        );
                        let color = PaymentContinuation {
                            shards,
                            generic,
                            order: &order,
                            next_position: position + 1,
                            quality_demand,
                        }
                        .hybrid_color_for_preview(
                            &sim,
                            (color, if color == a { b } else { a }),
                            spell,
                            mana_spend_permission,
                            life_colors,
                            life_budget,
                            &mut preferred_hybrid_colors,
                        );
                        spend_eligible(
                            &mut sim,
                            color,
                            spell,
                            &[],
                            quality_demand,
                            ManaCostComponent::Typed,
                        )
                    };
                } else if matches!(options, ShardOptions::LifeOnly) {
                    life_budget = life_budget.saturating_sub(1);
                }
            }
            // CR 107.4f + CR 107.4e: K'rrik-promoted {2/C} — payable as 1
            // colored mana, 2 generic mana, OR 2 life. Surface the
            // mana-vs-life choice when both are viable.
            ShardRequirement::TwoGenericHybridPhyrexian(color) => {
                // Mana is "available" if either the 1-colored or 2-generic
                // route is satisfiable from the simulated pool.
                let mana_available = {
                    let colored_ok = if any_color {
                        sim_any_for_required_colors_available(
                            &sim,
                            spell,
                            mana_spend_permission.unwrap_or_default(),
                            &[color],
                        )
                    } else {
                        sim_color_available(&sim, spell, color)
                    };
                    if colored_ok {
                        true
                    } else {
                        let mut probe = sim.clone();
                        spend_generic_eligible(&mut probe, spell, None, &[]).is_some()
                            && spend_generic_eligible(&mut probe, spell, None, &[]).is_some()
                    }
                };
                // CR 107.4f + CR 118.3: Only offer mana when spending it
                // wouldn't starve the generic portion of the cost.
                let source =
                    phyrexian_mana_source(&sim, generic, &[color], spell, mana_spend_permission);
                let effective_mana = match source {
                    PhyrexianManaSource::AnyEligible => mana_available,
                    PhyrexianManaSource::TypedOnly => true,
                    PhyrexianManaSource::Unavailable => false,
                };
                let life_available = life_budget > 0;
                let options = match (effective_mana, life_available) {
                    (true, true) => ShardOptions::ManaOrLife,
                    (true, false) => ShardOptions::ManaOnly,
                    (false, true) => ShardOptions::LifeOnly,
                    (false, false) => ShardOptions::ManaOnly,
                };
                results.push(PhyrexianShard {
                    shard_index: idx,
                    color: mana_type_to_color_fallback(color),
                    options,
                });
                if matches!(options, ShardOptions::ManaOnly)
                    && source == PhyrexianManaSource::TypedOnly
                {
                    let _ = spend_typed_only(&mut sim, &[color], spell, mana_spend_permission, &[]);
                } else if matches!(options, ShardOptions::ManaOnly) {
                    // Mirror `pay_cost_with_demand_and_choices`'s preference:
                    // prefer 1 colored, then atomic 2-generic fallback.
                    if spend_for_required_type(
                        &mut sim,
                        color,
                        spell,
                        mana_spend_permission,
                        &[],
                        quality_demand,
                    )
                    .is_none()
                    {
                        let mut backup = sim.clone();
                        if spend_generic_eligible(&mut backup, spell, None, &[]).is_some()
                            && spend_generic_eligible(&mut backup, spell, None, &[]).is_some()
                        {
                            sim = backup;
                        }
                    }
                } else if matches!(options, ShardOptions::LifeOnly) {
                    life_budget = life_budget.saturating_sub(1);
                }
            }
        }
    }

    results
}

fn sim_phyrexian_mana_available(
    pool: &ManaPool,
    spell: Option<&PaymentContext<'_>>,
    permission: Option<ManaSpendPolicy>,
    color: ManaType,
) -> bool {
    if let Some(policy) = permission {
        sim_any_for_required_colors_available(pool, spell, policy, &[color])
    } else {
        sim_color_available(pool, spell, color)
    }
}

fn sim_any_for_required_colors_available(
    pool: &ManaPool,
    spell: Option<&PaymentContext<'_>>,
    policy: ManaSpendPolicy,
    required_colors: &[ManaType],
) -> bool {
    let mut clone = pool.clone();
    spend_any_for_required_colors(
        &mut clone,
        required_colors,
        spell,
        policy,
        None,
        &[],
        SourceQualityDemand::default(),
        ManaCostComponent::Typed,
    )
    .is_some()
}

fn sim_color_available(
    pool: &ManaPool,
    spell: Option<&PaymentContext<'_>>,
    color: ManaType,
) -> bool {
    let mut clone = pool.clone();
    spend_eligible(
        &mut clone,
        color,
        spell,
        &[],
        SourceQualityDemand::default(),
        ManaCostComponent::Typed,
    )
    .is_some()
}

/// CR 107.4f + CR 601.2h: the options of each Phyrexian symbol in payment order.
/// One is offered when some complete set of choices that includes it pays `cost`
/// from `pool` within the life budget.
fn phyrexian_shards_the_payer_accepts(
    pool: &ManaPool,
    cost: &ManaCost,
    shards: &[ManaCostShard],
    spell: Option<&PaymentContext<'_>>,
    permissions: crate::types::mana::CostPermissionContext,
) -> Vec<crate::types::game_state::PhyrexianShard> {
    use crate::types::game_state::{PhyrexianShard, ShardOptions};

    let life_colors = permissions.life_colors;
    let phyrexian: Vec<(usize, ManaType)> =
        payment_shard_order(shards, Some(life_colors), permissions.mana_spend_permission)
            .into_iter()
            .filter_map(|idx| {
                match effective_shard_requirement(shard_to_mana_type(shards[idx]), life_colors) {
                    ShardRequirement::Phyrexian(color)
                    | ShardRequirement::HybridPhyrexian(color, _)
                    | ShardRequirement::TwoGenericHybridPhyrexian(color) => Some((idx, color)),
                    ShardRequirement::Single(_)
                    | ShardRequirement::Hybrid(_, _)
                    | ShardRequirement::TwoGenericHybrid(_)
                    | ShardRequirement::ColorlessHybrid(_)
                    | ShardRequirement::Snow
                    | ShardRequirement::TwoOrMoreColorSource
                    | ShardRequirement::X => None,
                }
            })
            .collect();
    // Each set is a mask of the symbols paid with life. Paying one more of them
    // with life never makes the mana harder to find, so only the largest sets
    // the budget and `choice` allow need asking.
    let accepts = |position: usize, choice: ShardChoice| {
        let pays_life = choice == ShardChoice::PayLife;
        let most_life = (phyrexian.len() as u32 - u32::from(!pays_life)).min(permissions.max_life);
        (0u64..1 << phyrexian.len())
            .filter(|mask| {
                mask.count_ones() == most_life && (mask >> position & 1 == 1) == pays_life
            })
            .any(|mask| {
                let choices: Vec<_> = (0..phyrexian.len())
                    .map(|symbol| match mask >> symbol & 1 {
                        1 => ShardChoice::PayLife,
                        _ => ShardChoice::PayMana,
                    })
                    .collect();
                select_mana_payment(
                    pool,
                    cost,
                    None,
                    spell,
                    permissions.mana_spend_permission,
                    Some(&choices),
                    life_colors,
                    &[],
                )
                .is_ok()
            })
    };
    phyrexian
        .iter()
        .enumerate()
        .map(|(position, &(shard_index, color))| PhyrexianShard {
            shard_index,
            color: mana_type_to_color_fallback(color),
            options: match (
                accepts(position, ShardChoice::PayMana),
                accepts(position, ShardChoice::PayLife),
            ) {
                (true, true) => ShardOptions::ManaOrLife,
                (false, true) => ShardOptions::LifeOnly,
                // Neither: the cost is unpayable, and payment reports the error.
                (true, false) | (false, false) => ShardOptions::ManaOnly,
            },
        })
        .collect()
}

/// CR 107.4a: Phyrexian shards always reference one of the five colors; `Colorless`
/// cannot appear in a `Phyrexian` shard requirement. Default to `White` if we somehow
/// encounter a colorless mapping (defensive fallback; unreachable via `shard_to_mana_type`).
fn mana_type_to_color_fallback(mt: ManaType) -> crate::types::mana::ManaColor {
    use crate::types::mana::ManaColor;
    match mt {
        ManaType::White => ManaColor::White,
        ManaType::Blue => ManaColor::Blue,
        ManaType::Black => ManaColor::Black,
        ManaType::Red => ManaColor::Red,
        ManaType::Green => ManaColor::Green,
        ManaType::Colorless => ManaColor::White,
    }
}

fn canonical_hybrid_key(a: ManaType, b: ManaType) -> (ManaType, ManaType) {
    let a_idx = mana_type_to_demand_index(a).unwrap_or(0);
    let b_idx = mana_type_to_demand_index(b).unwrap_or(0);
    if a_idx <= b_idx {
        (a, b)
    } else {
        (b, a)
    }
}

#[allow(clippy::too_many_arguments)]
fn select_hybrid_payment_color(
    pool: &ManaPool,
    a: ManaType,
    b: ManaType,
    hand_demand: Option<&ColorDemand>,
    remaining_hybrid_shards: usize,
    preferred_hybrid_colors: &mut Vec<(ManaType, ManaType, ManaType)>,
    quality_demand: SourceQualityDemand,
    spell: Option<&PaymentContext<'_>>,
    pins: &[ManaPipId],
) -> ManaType {
    let key = canonical_hybrid_key(a, b);

    let preferred = preferred_hybrid_colors
        .iter()
        .find_map(|&(first, second, color)| {
            (first == key.0
                && second == key.1
                && pool.count_where(|unit| is_eligible_color_unit(unit, color, spell)) > 0)
                .then_some(color)
        })
        .unwrap_or_else(|| {
            auto_pay_hybrid(pool, a, b, hand_demand, remaining_hybrid_shards, spell)
        });
    let color = quality_demand.hybrid_color(
        pool,
        preferred,
        if preferred == a { b } else { a },
        spell,
        pins,
    );
    remember_hybrid_payment_color(preferred_hybrid_colors, a, b, color);
    color
}

fn remember_hybrid_payment_color(
    preferred_hybrid_colors: &mut Vec<(ManaType, ManaType, ManaType)>,
    a: ManaType,
    b: ManaType,
    color: ManaType,
) {
    let key = canonical_hybrid_key(a, b);
    if let Some(entry) = preferred_hybrid_colors
        .iter_mut()
        .find(|(first, second, _)| *first == key.0 && *second == key.1)
    {
        *entry = (key.0, key.1, color);
    } else {
        preferred_hybrid_colors.push((key.0, key.1, color));
    }
}

/// For a hybrid shard like W/U, returns the best color to spend.
/// When hand demand is available, spends the color *least needed* by other cards in hand.
/// Falls back to spending whichever color has more in the pool (preserving the scarcer color).
/// If one color can satisfy the remaining identical hybrid shards, use it so repeated
/// hybrid requirements stay on the same color when possible.
/// CR 106.6: only units eligible for this payment contribute to those counts.
fn auto_pay_hybrid(
    pool: &ManaPool,
    a: ManaType,
    b: ManaType,
    hand_demand: Option<&ColorDemand>,
    remaining_hybrid_shards: usize,
    spell: Option<&PaymentContext<'_>>,
) -> ManaType {
    let count_a = pool.count_where(|unit| is_eligible_color_unit(unit, a, spell));
    let count_b = pool.count_where(|unit| is_eligible_color_unit(unit, b, spell));

    if count_a == 0 {
        return b;
    }
    if count_b == 0 {
        return a;
    }

    // If hand demand info is available, spend the less-demanded color
    if let Some(demand) = hand_demand {
        let demand_a = mana_type_to_demand_index(a).map(|i| demand[i]).unwrap_or(0);
        let demand_b = mana_type_to_demand_index(b).map(|i| demand[i]).unwrap_or(0);
        if demand_a != demand_b {
            // Spend the color the hand needs LESS
            return if demand_a < demand_b { a } else { b };
        }
    }

    // If both colors can satisfy all remaining identical hybrid shards, keep shard
    // order preference on ties.
    if count_a >= remaining_hybrid_shards && count_b >= remaining_hybrid_shards {
        return if count_a >= count_b { a } else { b };
    }

    // Prefer a color that can still pay this specific hybrid chain.
    if count_a >= remaining_hybrid_shards {
        return a;
    }

    if count_b >= remaining_hybrid_shards {
        return b;
    }

    // Tiebreaker: spend whichever we have more of (preserve the scarcer color)
    if count_a >= count_b {
        a
    } else {
        b
    }
}

fn count_remaining_hybrid_shards(
    shards: &[ManaCostShard],
    start: usize,
    a: ManaType,
    b: ManaType,
) -> usize {
    if start >= shards.len() {
        return 0;
    }

    let mut total = 0;
    for shard in &shards[start..] {
        match shard_to_mana_type(*shard) {
            ShardRequirement::Hybrid(x, y) | ShardRequirement::HybridPhyrexian(x, y)
                if (x == a && y == b) || (x == b && y == a) =>
            {
                total += 1;
            }
            _ => {}
        }
    }
    total
}

/// Determine mana type for a basic land subtype (CR 305.6).
///
/// CR 305.6: The basic land types are Plains, Island, Swamp, Mountain, and Forest.
/// A land with a basic land type has the intrinsic ability "{T}: Add [mana]" — Plains
/// adds {W}, Islands {U}, Swamps {B}, Mountains {R}, Forests {G}.
pub fn land_subtype_to_mana_type(subtype: &str) -> Option<ManaType> {
    match subtype {
        "Plains" => Some(ManaType::White),
        "Island" => Some(ManaType::Blue),
        "Swamp" => Some(ManaType::Black),
        "Mountain" => Some(ManaType::Red),
        "Forest" => Some(ManaType::Green),
        _ => None,
    }
}

/// Spend one mana of the given color, respecting restrictions if a spell context is provided.
///
/// CR 106.6: Restricted mana can only be spent on spells/abilities that match the restriction.
/// Prefers non-`{Z}`-eligible mana for ordinary colored/colorless requirements
/// so later source-quality-constrained shards are not starved.
/// CR 601.2g / CR 118.3: "You can't spend mana to cast this spell" (Hogaak,
/// Arisen Necropolis). Under such a spell-payment context, real pool mana is
/// ineligible — only convoke/delve stand-in units may pay. Layered on top of the
/// unit's own spend restrictions so both gates apply.
/// CR 106.6: Shared eligibility predicate for a concrete mana unit in a typed
/// payment context. The ability rider checks the unit's actual mana type before
/// unit restrictions; cost permissions such as "spend as though" are applied
/// later and cannot make an off-color unit satisfy an activation rider.
pub(crate) fn mana_unit_permits_payment_context(
    unit: &ManaShape,
    ctx: &PaymentContext<'_>,
) -> bool {
    if !ctx.permits_actual_mana_type(unit.color) {
        return false;
    }
    if let PaymentContext::Spell(meta) = ctx {
        if meta.cant_spend_mana && !unit.is_convoke_payment() {
            return false;
        }
    }
    unit.restrictions.iter().all(|r| r.allows(ctx))
}

fn ctx_permits_unit(ctx: &PaymentContext<'_>, unit: &ManaShape) -> bool {
    mana_unit_permits_payment_context(unit, ctx)
}

/// `ctx_permits_unit` lifted over an optional context: no context means every
/// unit is eligible (CR 106.6 restrictions only bite when a context is supplied).
fn spell_permits_unit(spell: Option<&PaymentContext<'_>>, unit: &ManaShape) -> bool {
    spell.is_none_or(|ctx| ctx_permits_unit(ctx, unit))
}

/// CR 106.6 + CR 107.4b: Whether `unit` may pay `component` of the cost paid
/// under `spell`. The purpose of the spend decides the component, never the
/// unit's color: a generic pip paid with colorless mana is still generic.
fn permits_component(
    spell: Option<&PaymentContext<'_>>,
    unit: &ManaShape,
    component: ManaCostComponent,
) -> bool {
    unit.can_pay_component(component) && spell_permits_unit(spell, unit)
}

/// `permits_component` for a generic pip.
fn permits_generic(spell: Option<&PaymentContext<'_>>, unit: &ManaShape) -> bool {
    permits_component(spell, unit, ManaCostComponent::Generic)
}

/// CR 106.6 + CR 107.4b: Mana that can pay symbols but no generic cost.
fn is_typed_only(unit: &ManaShape) -> bool {
    !unit.can_pay_component(ManaCostComponent::Generic)
}

pub(super) fn holds_typed_only(pool: &ManaPool) -> bool {
    pool.shapes().any(|(unit, _)| is_typed_only(unit))
}

/// CR 107.4h: {S} is paid with one mana from a snow source. Its rulings
/// (Ascendant Spirit, 2021-02-05) call it a generic mana symbol, so under
/// CR 106.6 that mana must also be allowed to pay generic costs.
fn pays_snow(unit: &ManaShape) -> bool {
    unit.is_snow() && unit.can_pay_component(ManaCostComponent::Generic)
}

/// Experiment Five's {Z} is not {C} or a colored symbol, so by Jegantha's
/// 2020-04-17 ruling it is a generic cost with a source requirement. CR 106.6:
/// mana barred from generic costs can't pay it.
fn pays_multicolor_source(unit: &ManaShape) -> bool {
    unit.source_could_produce_two_or_more_colors
        && unit.can_pay_component(ManaCostComponent::Generic)
}

// CR 106.6 + CR 702.51a: match the color payer's eligibility, including
// colored convoke stand-ins but never a colorless stand-in for a C symbol.
fn is_eligible_color_unit(
    unit: &ManaShape,
    color: ManaType,
    spell: Option<&PaymentContext<'_>>,
) -> bool {
    unit.color == color
        && !(color == ManaType::Colorless && unit.is_convoke_payment())
        && spell_permits_unit(spell, unit)
}

/// Remaining source-quality requirements in one payment traversal.
/// CR 107.4h: Snow is a property of the producing source, not a mana color.
/// Experiment Five's {Z} similarly requires a source that could produce at
/// least two colors; one dual-quality unit cannot pay both requirements.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
struct SourceQualityDemand {
    snow: usize,
    multicolor: usize,
}

impl SourceQualityDemand {
    /// CR 107.4e + CR 107.4h + CR 106.6: prefer an eligible hybrid alternative
    /// to consuming mana reserved for Snow. Eligible pins and no-Snow choices
    /// retain their existing priority, including the legacy shortage fallback.
    fn hybrid_color(
        self,
        pool: &ManaPool,
        preferred: ManaType,
        alternative: ManaType,
        spell: Option<&PaymentContext<'_>>,
        pins: &[ManaPipId],
    ) -> ManaType {
        let eligible = |unit: &ManaShape, color| is_eligible_color_unit(unit, color, spell);
        if self.snow == 0
            || pool
                .first_pinned_where(pins, |unit| {
                    eligible(unit, preferred) && self.preserves_after(pool, unit, spell)
                })
                .is_some()
        {
            return preferred;
        }
        let preserves = |color| {
            pool.first_where(|unit| {
                eligible(unit, color) && self.preserves_after(pool, unit, spell)
            })
            .is_some()
        };
        if preserves(preferred) || !preserves(alternative) {
            preferred
        } else {
            alternative
        }
    }

    // CR 601.2h: retain the still-unpaid source-quality costs in this payment.
    fn from_shards(shards: &[ManaCostShard]) -> Self {
        Self {
            snow: shards.iter().filter(|&&s| s == ManaCostShard::Snow).count(),
            multicolor: shards
                .iter()
                .filter(|&&s| s == ManaCostShard::TwoOrMoreColorSource)
                .count(),
        }
    }

    // CR 106.6 + CR 601.2h: count only context-eligible units and reserve
    // distinct units for each pending cost. The union count prevents a unit
    // possessing both qualities from being counted once for S and again for Z.
    fn preserves_after(
        self,
        pool: &ManaPool,
        spent: &ManaShape,
        spell: Option<&PaymentContext<'_>>,
    ) -> bool {
        let snow = pool.count_where(|u| pays_snow(u) && spell_permits_unit(spell, u));
        let multicolor =
            pool.count_where(|u| pays_multicolor_source(u) && spell_permits_unit(spell, u));
        let either = pool.count_where(|u| {
            (pays_snow(u) || pays_multicolor_source(u)) && spell_permits_unit(spell, u)
        });
        snow.saturating_sub(usize::from(pays_snow(spent))) >= self.snow
            && multicolor.saturating_sub(usize::from(pays_multicolor_source(spent)))
                >= self.multicolor
            && either.saturating_sub(usize::from(
                pays_snow(spent) || pays_multicolor_source(spent),
            )) >= self.snow + self.multicolor
    }
}

fn spend_eligible(
    pool: &mut ManaPool,
    color: ManaType,
    spell: Option<&PaymentContext<'_>>,
    pins: &[ManaPipId],
    quality_demand: SourceQualityDemand,
    component: ManaCostComponent,
) -> Option<ManaUnit> {
    spend_color_prefer_non_z(pool, color, pins, quality_demand, spell, |unit| {
        !(color == ManaType::Colorless && unit.is_convoke_payment())
            && permits_component(spell, unit, component)
    })
}

/// Spends the unit at the slot `select` picks from `pool`.
fn spend_selected(
    pool: &mut ManaPool,
    select: impl FnOnce(&ManaPool) -> Option<(PoolSlot, &ManaShape)>,
) -> Option<ManaUnit> {
    let slot = select(pool).map(|(slot, _)| slot)?;
    Some(pool.swap_remove(slot))
}

fn spend_color_prefer_non_z(
    pool: &mut ManaPool,
    color: ManaType,
    pins: &[ManaPipId],
    quality_demand: SourceQualityDemand,
    spell: Option<&PaymentContext<'_>>,
    allows: impl Fn(&ManaShape) -> bool,
) -> Option<ManaUnit> {
    // CR 118.3a + CR 601.2h: prefer a pinned unit among choices that leave
    // pending source-quality costs payable. The pin can pay that later cost.
    // Without pending Snow, preserve the legacy pin/non-`Z`-then-any ordering.
    spend_selected(pool, |pool| {
        pool.first_pinned_where(pins, |unit| {
            unit.color == color
                && allows(unit)
                && (quality_demand.snow == 0 || quality_demand.preserves_after(pool, unit, spell))
        })
        // CR 106.6: mana that can't pay generic costs pays a strict subset of
        // what any other unit of its color can, so spending it first loses no
        // payment. A generic spend never allows it.
        .or_else(|| {
            pool.first_where(|unit| unit.color == color && is_typed_only(unit) && allows(unit))
        })
        .or_else(|| {
            // CR 107.4h + CR 106.6: prefer interchangeable eligible
            // non-snow mana while a snow cost remains. Preserve the
            // non-Z preference within that eligible non-snow set.
            if quality_demand.snow == 0 {
                return None;
            }
            // CR 601.2h: prefer a unit only when the remaining eligible
            // pool can still cover both kinds of source-quality costs.
            // In particular, the sole non-snow Z unit is not interchangeable
            // with snow U when another snow unit can pay the pending S.
            pool.first_where(|unit| {
                unit.color == color
                    && !unit.is_snow()
                    && !unit.source_could_produce_two_or_more_colors
                    && allows(unit)
                    && quality_demand.preserves_after(pool, unit, spell)
            })
            .or_else(|| {
                pool.first_where(|unit| {
                    unit.color == color
                        && !unit.is_snow()
                        && allows(unit)
                        && quality_demand.preserves_after(pool, unit, spell)
                })
            })
            .or_else(|| {
                pool.first_where(|unit| {
                    unit.color == color
                        && !unit.source_could_produce_two_or_more_colors
                        && allows(unit)
                        && quality_demand.preserves_after(pool, unit, spell)
                })
            })
            .or_else(|| {
                pool.first_where(|unit| {
                    unit.color == color
                        && allows(unit)
                        && quality_demand.preserves_after(pool, unit, spell)
                })
            })
        })
        .or_else(|| pool.first_pinned_where(pins, |unit| unit.color == color && allows(unit)))
        .or_else(|| {
            pool.first_where(|unit| {
                unit.color == color && !unit.source_could_produce_two_or_more_colors && allows(unit)
            })
        })
        .or_else(|| pool.first_where(|unit| unit.color == color && allows(unit)))
    })
}

// --- Internal helpers ---

/// Decomposed mana cost shard into its payment requirement (CR 107.4).
///
/// Maps each `ManaCostShard` to the type of payment it requires, per
/// CR 107.4a (colored), CR 107.4b (generic/X), CR 107.4c (colorless),
/// CR 107.4e (hybrid), CR 107.4f (Phyrexian), CR 107.4h (snow).
pub(crate) enum ShardRequirement {
    Single(ManaType),
    Hybrid(ManaType, ManaType),
    Phyrexian(ManaType),
    TwoGenericHybrid(ManaType),
    Snow,
    TwoOrMoreColorSource,
    X,
    ColorlessHybrid(ManaType),
    HybridPhyrexian(ManaType, ManaType),
    /// CR 107.4f: Synthetic fusion of `TwoGenericHybrid({color})` and the
    /// K'rrik-style life-for-color grant — represents a `{2/C}` shard whose
    /// `C` color is in the paying player's `LifePaymentColors`. Payment may
    /// be: 1 mana of the indicated color, 2 generic mana, OR 2 life.
    ///
    /// **Synthesis-only.** This variant is produced exclusively by
    /// `effective_shard_requirement` when promoting a `TwoGenericHybrid` shard
    /// under an active grant. `shard_to_mana_type` does NOT synthesize it
    /// because no printed mana cost symbol corresponds directly to `{2/B/P}`.
    TwoGenericHybridPhyrexian(ManaType),
}

/// CR 107.4e + CR 107.4f: the two single-mana halves searched by the
/// residual reducer. Two-generic hybrids retain their separate generic route.
fn hybrid_halves(requirement: ShardRequirement) -> Option<(ManaType, ManaType)> {
    match requirement {
        ShardRequirement::Hybrid(a, b) | ShardRequirement::HybridPhyrexian(a, b) => Some((a, b)),
        ShardRequirement::ColorlessHybrid(color) => Some((ManaType::Colorless, color)),
        ShardRequirement::Single(_)
        | ShardRequirement::Phyrexian(_)
        | ShardRequirement::TwoGenericHybrid(_)
        | ShardRequirement::Snow
        | ShardRequirement::TwoOrMoreColorSource
        | ShardRequirement::X
        | ShardRequirement::TwoGenericHybridPhyrexian(_) => None,
    }
}

/// CR 107.4f: Promote a `ShardRequirement` to the Phyrexian-shape fusion if
/// the paying player has a `PayLifeAsColoredMana` grant for the shard's color.
/// Returns the input unchanged when no grant applies (or when the shard has
/// no color axis to promote: `Snow`, `X`, `TwoOrMoreColorSource`, etc.).
///
/// Promotion table:
/// - `Single(c)` + grant(c) → `Phyrexian(c)`
/// - `Hybrid(c1, c2)` + grant(c1 or c2) → `HybridPhyrexian(c1, c2)`
/// - `TwoGenericHybrid(c)` + grant(c) → `TwoGenericHybridPhyrexian(c)`
/// - `Phyrexian(_)` / `HybridPhyrexian(_, _)` → unchanged (life already available)
/// - `ColorlessHybrid(_)` / `Snow` / `X` / `TwoOrMoreColorSource` → unchanged
pub(crate) fn effective_shard_requirement(
    req: ShardRequirement,
    life_colors: crate::types::mana::LifePaymentColors,
) -> ShardRequirement {
    if life_colors.is_empty() {
        return req;
    }
    match req {
        ShardRequirement::Single(mt) => {
            if let Some(color) = mana_type_to_color(mt) {
                if life_colors.contains(color) {
                    return ShardRequirement::Phyrexian(mt);
                }
            }
            req
        }
        ShardRequirement::Hybrid(a, b) => {
            let a_in = mana_type_to_color(a).is_some_and(|c| life_colors.contains(c));
            let b_in = mana_type_to_color(b).is_some_and(|c| life_colors.contains(c));
            if a_in || b_in {
                ShardRequirement::HybridPhyrexian(a, b)
            } else {
                req
            }
        }
        ShardRequirement::TwoGenericHybrid(mt) => {
            if let Some(color) = mana_type_to_color(mt) {
                if life_colors.contains(color) {
                    return ShardRequirement::TwoGenericHybridPhyrexian(mt);
                }
            }
            req
        }
        // Already Phyrexian-shape; nothing to promote.
        ShardRequirement::Phyrexian(_)
        | ShardRequirement::HybridPhyrexian(_, _)
        | ShardRequirement::ColorlessHybrid(_)
        | ShardRequirement::Snow
        | ShardRequirement::X
        | ShardRequirement::TwoOrMoreColorSource
        | ShardRequirement::TwoGenericHybridPhyrexian(_) => req,
    }
}

/// Inverse of `From<ManaColor> for ManaType` — `Colorless` has no `ManaColor`
/// counterpart so this returns `None` for it.
fn mana_type_to_color(mt: ManaType) -> Option<crate::types::mana::ManaColor> {
    use crate::types::mana::ManaColor;
    match mt {
        ManaType::White => Some(ManaColor::White),
        ManaType::Blue => Some(ManaColor::Blue),
        ManaType::Black => Some(ManaColor::Black),
        ManaType::Red => Some(ManaColor::Red),
        ManaType::Green => Some(ManaColor::Green),
        ManaType::Colorless => None,
    }
}

/// Map a `ManaCostShard` to its payment requirement (CR 107.4).
pub(crate) fn shard_to_mana_type(shard: ManaCostShard) -> ShardRequirement {
    match shard {
        ManaCostShard::White => ShardRequirement::Single(ManaType::White),
        ManaCostShard::Blue => ShardRequirement::Single(ManaType::Blue),
        ManaCostShard::Black => ShardRequirement::Single(ManaType::Black),
        ManaCostShard::Red => ShardRequirement::Single(ManaType::Red),
        ManaCostShard::Green => ShardRequirement::Single(ManaType::Green),
        ManaCostShard::Colorless => ShardRequirement::Single(ManaType::Colorless),
        ManaCostShard::Snow => ShardRequirement::Snow,
        ManaCostShard::TwoOrMoreColorSource => ShardRequirement::TwoOrMoreColorSource,
        ManaCostShard::X => ShardRequirement::X,
        ManaCostShard::WhiteBlue => ShardRequirement::Hybrid(ManaType::White, ManaType::Blue),
        ManaCostShard::WhiteBlack => ShardRequirement::Hybrid(ManaType::White, ManaType::Black),
        ManaCostShard::BlueBlack => ShardRequirement::Hybrid(ManaType::Blue, ManaType::Black),
        ManaCostShard::BlueRed => ShardRequirement::Hybrid(ManaType::Blue, ManaType::Red),
        ManaCostShard::BlackRed => ShardRequirement::Hybrid(ManaType::Black, ManaType::Red),
        ManaCostShard::BlackGreen => ShardRequirement::Hybrid(ManaType::Black, ManaType::Green),
        ManaCostShard::RedWhite => ShardRequirement::Hybrid(ManaType::Red, ManaType::White),
        ManaCostShard::RedGreen => ShardRequirement::Hybrid(ManaType::Red, ManaType::Green),
        ManaCostShard::GreenWhite => ShardRequirement::Hybrid(ManaType::Green, ManaType::White),
        ManaCostShard::GreenBlue => ShardRequirement::Hybrid(ManaType::Green, ManaType::Blue),
        ManaCostShard::TwoWhite => ShardRequirement::TwoGenericHybrid(ManaType::White),
        ManaCostShard::TwoBlue => ShardRequirement::TwoGenericHybrid(ManaType::Blue),
        ManaCostShard::TwoBlack => ShardRequirement::TwoGenericHybrid(ManaType::Black),
        ManaCostShard::TwoRed => ShardRequirement::TwoGenericHybrid(ManaType::Red),
        ManaCostShard::TwoGreen => ShardRequirement::TwoGenericHybrid(ManaType::Green),
        ManaCostShard::PhyrexianWhite => ShardRequirement::Phyrexian(ManaType::White),
        ManaCostShard::PhyrexianBlue => ShardRequirement::Phyrexian(ManaType::Blue),
        ManaCostShard::PhyrexianBlack => ShardRequirement::Phyrexian(ManaType::Black),
        ManaCostShard::PhyrexianRed => ShardRequirement::Phyrexian(ManaType::Red),
        ManaCostShard::PhyrexianGreen => ShardRequirement::Phyrexian(ManaType::Green),
        ManaCostShard::PhyrexianWhiteBlue => {
            ShardRequirement::HybridPhyrexian(ManaType::White, ManaType::Blue)
        }
        ManaCostShard::PhyrexianWhiteBlack => {
            ShardRequirement::HybridPhyrexian(ManaType::White, ManaType::Black)
        }
        ManaCostShard::PhyrexianBlueBlack => {
            ShardRequirement::HybridPhyrexian(ManaType::Blue, ManaType::Black)
        }
        ManaCostShard::PhyrexianBlueRed => {
            ShardRequirement::HybridPhyrexian(ManaType::Blue, ManaType::Red)
        }
        ManaCostShard::PhyrexianBlackRed => {
            ShardRequirement::HybridPhyrexian(ManaType::Black, ManaType::Red)
        }
        ManaCostShard::PhyrexianBlackGreen => {
            ShardRequirement::HybridPhyrexian(ManaType::Black, ManaType::Green)
        }
        ManaCostShard::PhyrexianRedWhite => {
            ShardRequirement::HybridPhyrexian(ManaType::Red, ManaType::White)
        }
        ManaCostShard::PhyrexianRedGreen => {
            ShardRequirement::HybridPhyrexian(ManaType::Red, ManaType::Green)
        }
        ManaCostShard::PhyrexianGreenWhite => {
            ShardRequirement::HybridPhyrexian(ManaType::Green, ManaType::White)
        }
        ManaCostShard::PhyrexianGreenBlue => {
            ShardRequirement::HybridPhyrexian(ManaType::Green, ManaType::Blue)
        }
        ManaCostShard::ColorlessWhite => ShardRequirement::ColorlessHybrid(ManaType::White),
        ManaCostShard::ColorlessBlue => ShardRequirement::ColorlessHybrid(ManaType::Blue),
        ManaCostShard::ColorlessBlack => ShardRequirement::ColorlessHybrid(ManaType::Black),
        ManaCostShard::ColorlessRed => ShardRequirement::ColorlessHybrid(ManaType::Red),
        ManaCostShard::ColorlessGreen => ShardRequirement::ColorlessHybrid(ManaType::Green),
    }
}

/// Count the units of `color` in `pool` that are eligible to pay a generic pip
/// under the spell `spell` context: never a convoke-payment stand-in, and (when
/// a context is supplied) every restriction must allow it. This is the LIVE
/// eligible count — recomputed per call as the pool shrinks across generic pips,
/// never snapshotted — so a multiplicity-aware "would dip into reserve" check
/// (`count <= demand[i]`) reflects the units actually still spendable.
///
/// Used by both `spend_any_eligible` (real spend) and `spend_generic_non_demanded`
/// (planner dry-run) so the two rank colors identically (CR 118.10: a unit
/// reserved for the outer cost's colored shard can't also fund a sub-cost pip).
fn eligible_color_count(
    pool: &ManaPool,
    color: ManaType,
    spell: Option<&PaymentContext<'_>>,
) -> usize {
    pool.count_where(|m| {
        m.color == color && !m.is_convoke_payment() && spell_permits_unit(spell, m)
    })
}

/// CR 106.6 + CR 107.4b: Whether a generic pip can take a unit of `color`.
/// `eligible_color_count` stays the ordering and reservation key, because mana
/// that can't pay generic costs still satisfies the reserved colored demand.
fn color_can_pay_generic(
    pool: &ManaPool,
    color: ManaType,
    spell: Option<&PaymentContext<'_>>,
) -> bool {
    pool.shapes().any(|(unit, _)| {
        unit.color == color && !unit.is_convoke_payment() && permits_generic(spell, unit)
    })
}

// A colorless, undemanded, or surplus unit leaves the colored reserve intact.
// CR 118.10: the same unit cannot fund both this payment and a reserved pip.
fn color_is_unreserved(
    pool: &ManaPool,
    color: ManaType,
    spell: Option<&PaymentContext<'_>>,
    demand: &ColorDemand,
) -> bool {
    mana_type_to_demand_index(color).is_none_or(|i| {
        demand[i] == 0 || eligible_color_count(pool, color, spell) > demand[i] as usize
    })
}

fn spend_any_eligible(
    pool: &mut ManaPool,
    spell: Option<&PaymentContext<'_>>,
    demand: Option<&ColorDemand>,
    pins: &[ManaPipId],
) -> Option<ManaUnit> {
    // CR 118.3a: GENERIC-cost pin placement. A generic pip is payable with mana
    // of ANY color, so the pin scan must span every color before color-selection
    // chooses one — installing the scan only inside the per-color terminal
    // (`spend_color_prefer_non_z`) would silently ignore a pin on a color the
    // demand/least-available logic didn't pick. The scan accepts any unit that
    // could legally pay a generic pip (non-convoke; restrictions allow a
    // generic pip under `spell`). Empty `pins` => skipped => byte-identical legacy ordering below.
    if let Some(unit) = spend_selected(pool, |pool| {
        pool.first_pinned_where(pins, |unit| {
            !unit.is_convoke_payment() && permits_generic(spell, unit)
        })
    }) {
        return Some(unit);
    }
    match spell {
        Some(ctx) => {
            if let Some(unit) = spend_eligible(
                pool,
                ManaType::Colorless,
                Some(ctx),
                pins,
                SourceQualityDemand::default(),
                ManaCostComponent::Generic,
            ) {
                return Some(unit);
            }

            let colors = [
                ManaType::White,
                ManaType::Blue,
                ManaType::Black,
                ManaType::Red,
                ManaType::Green,
            ];
            // CR 601.2h + CR 118.10: When a `demand` is supplied, deprioritize
            // colors whose every available unit the outer cost / hand still needs
            // — but only SOFTLY. The check is multiplicity-aware: spending one unit
            // of color `i` would dip into the outer cost's reserve iff the live
            // eligible count is no greater than the demanded count
            // (`count <= demand[i]`); a surplus unit (`count > demand[i]`) is free
            // to spend (CR 118.10: a reserved unit can't also fund this pip, but a
            // surplus one isn't reserved). Colorless / unmapped colors are never
            // reserved. Sort key is `(would_dip_into_reserve, count)`: surplus-safe
            // colors sort first, then least-available within each tier. When EVERY
            // eligible color would dip (no surplus anywhere) all share `(true, count)`
            // and `best` still selects the least-available demanded unit — never
            // returns `None` while payable mana exists (CR 601.2h forbids leaving a
            // payable cost unpaid). `demand == None` => predicate false for all =>
            // byte-identical to the pre-demand least-available ordering.
            let mut best: Option<(ManaType, bool, usize)> = None;
            for &color in &colors {
                let count = eligible_color_count(pool, color, Some(ctx));
                if count > 0 && color_can_pay_generic(pool, color, Some(ctx)) {
                    let would_dip_into_reserve = demand
                        .and_then(|d| {
                            mana_type_to_demand_index(color).map(|i| count <= d[i] as usize)
                        })
                        .unwrap_or(false);
                    let better = match best {
                        None => true,
                        Some((_, best_dip, best_count)) => {
                            (would_dip_into_reserve, count) < (best_dip, best_count)
                        }
                    };
                    if better {
                        best = Some((color, would_dip_into_reserve, count));
                    }
                }
            }
            best.and_then(|(color, _, _)| {
                spend_color_prefer_non_z(
                    pool,
                    color,
                    pins,
                    SourceQualityDemand::default(),
                    None,
                    |unit| !unit.is_convoke_payment() && permits_generic(Some(ctx), unit),
                )
            })
        }
        None => spend_any_unit(pool, pins),
    }
}

fn spend_for_required_type(
    pool: &mut ManaPool,
    required: ManaType,
    spell: Option<&PaymentContext<'_>>,
    permission: Option<ManaSpendPolicy>,
    pins: &[ManaPipId],
    quality_demand: SourceQualityDemand,
) -> Option<ManaUnit> {
    match permission.filter(|policy| !policy.substitution_types(required).is_empty()) {
        Some(policy) => spend_any_for_required_colors(
            pool,
            &[required],
            spell,
            policy,
            None,
            pins,
            quality_demand,
            ManaCostComponent::Typed,
        ),
        None => spend_eligible(
            pool,
            required,
            spell,
            pins,
            quality_demand,
            ManaCostComponent::Typed,
        ),
    }
}

/// CR 609.4b: The symbol and permission of a requirement whose residual is
/// searched because only some mana may substitute for its type.
pub(super) fn residual_searched_symbol(
    requirement: &ShardRequirement,
    permission: Option<ManaSpendPolicy>,
    pool: &ManaPool,
) -> Option<(SearchedSymbol, ManaSpendPolicy)> {
    let policy = permission.filter(|policy| policy.has_filtered_inputs())?;
    let symbol = match *requirement {
        ShardRequirement::Single(color) => {
            (!policy.substitution_types(color).is_empty()).then_some(SearchedSymbol::Typed(color))
        }
        // CR 106.6 + CR 107.4e + CR 107.4f: paid with mana, these compete with
        // the generic portion for the mana that can pay both, as they do in
        // `searched_symbol`.
        ShardRequirement::Phyrexian(color) => {
            holds_typed_only(pool).then_some(SearchedSymbol::Typed(color))
        }
        ShardRequirement::TwoGenericHybrid(color)
        | ShardRequirement::TwoGenericHybridPhyrexian(color) => {
            holds_typed_only(pool).then_some(SearchedSymbol::TypedOrTwoGeneric(color))
        }
        ShardRequirement::Hybrid(_, _)
        | ShardRequirement::Snow
        | ShardRequirement::TwoOrMoreColorSource
        | ShardRequirement::X
        | ShardRequirement::ColorlessHybrid(_)
        | ShardRequirement::HybridPhyrexian(_, _) => None,
    }?;
    Some((symbol, policy))
}

/// CR 107.4e + CR 118.3a + CR 609.4b: The first result `finish` returns among
/// the ways `pool` can pay `symbol`. One unit is tried first, then, for {2/C},
/// two generic mana. `finish` gets the pool left and the units spent.
fn find_symbol_payment<T>(
    pool: &ManaPool,
    symbol: SearchedSymbol,
    policy: ManaSpendPolicy,
    spell: Option<&PaymentContext<'_>>,
    pins: &[ManaPipId],
    quality: SourceQualityDemand,
    mut finish: impl FnMut(ManaPool, ManaUnit, Option<ManaUnit>) -> Option<T>,
) -> Option<T> {
    let (SearchedSymbol::Typed(color) | SearchedSymbol::TypedOrTwoGeneric(color)) = symbol;
    let typed = filtered_single_payments(pool, color, policy, spell, pins, quality)
        .find_map(|(branch, unit)| finish(branch, unit, None));
    typed.or_else(|| match symbol {
        SearchedSymbol::Typed(_) => None,
        SearchedSymbol::TypedOrTwoGeneric(_) => generic_unit_payment_branches(pool, spell, pins)
            .find_map(|(branch, first)| {
                generic_unit_payment_branches(&branch, spell, pins)
                    .find_map(|(branch, second)| finish(branch, first.clone(), Some(second)))
            }),
    })
}

/// CR 118.3a + CR 609.4b: try the normal physical unit first. Other eligible
/// units are interchangeable for this search when their payment class and pin
/// status agree. The continuation checks the remaining costs, including any
/// source-quality requirements the auto-tap planner still needs to fund.
fn filtered_single_payments<'a>(
    pool: &'a ManaPool,
    required: ManaType,
    policy: ManaSpendPolicy,
    spell: Option<&'a PaymentContext<'a>>,
    pins: &'a [ManaPipId],
    quality: SourceQualityDemand,
) -> impl Iterator<Item = (ManaPool, ManaUnit)> + 'a {
    let mut branch = pool.clone();
    let preferred =
        spend_for_required_type(&mut branch, required, spell, Some(policy), pins, quality)
            .map(|unit| (branch, unit));
    payment_unit_branches(pool, pins, preferred, move |shape| {
        policy.accepts(shape.color, required)
            && !shape.is_convoke_payment()
            && spell_permits_unit(spell, shape)
    })
}

fn generic_unit_payment_branches<'a>(
    pool: &'a ManaPool,
    spell: Option<&'a PaymentContext<'a>>,
    pins: &'a [ManaPipId],
) -> impl Iterator<Item = (ManaPool, ManaUnit)> + 'a {
    let mut branch = pool.clone();
    let preferred =
        spend_generic_eligible(&mut branch, spell, None, pins).map(|unit| (branch, unit));
    payment_unit_branches(pool, pins, preferred, move |shape| {
        permits_generic(spell, shape)
    })
}

fn payment_unit_branches<'a>(
    pool: &'a ManaPool,
    pins: &'a [ManaPipId],
    preferred: Option<(ManaPool, ManaUnit)>,
    eligible: impl Fn(&ManaShape) -> bool + 'a,
) -> impl Iterator<Item = (ManaPool, ManaUnit)> + 'a {
    let mut tried = preferred
        .as_ref()
        .map(|(_, unit)| {
            let (shape, pip) = unit.clone().into_shape_and_pip();
            (PaymentClass::from(&shape), pins.contains(&pip))
        })
        .into_iter()
        .collect::<Vec<_>>();
    preferred
        .into_iter()
        .chain(pool.slotted_units().filter_map(move |(slot, unit)| {
            let (shape, pip) = unit.into_shape_and_pip();
            if !eligible(&shape) {
                return None;
            }
            let class = (PaymentClass::from(&shape), pins.contains(&pip));
            if tried.contains(&class) {
                return None;
            }
            tried.push(class);
            #[cfg(test)]
            record_payment_step();
            let mut branch = pool.clone();
            let spent = branch.swap_remove(slot);
            Some((branch, spent))
        }))
}

fn hybrid_payment_colors(
    colors: (ManaType, ManaType),
    permission: Option<ManaSpendPolicy>,
) -> impl Iterator<Item = ManaType> {
    let substitutions = permission
        .map(|policy| policy.substitutions_for(&[colors.0, colors.1]))
        .unwrap_or_default();
    [colors.0, colors.1].into_iter().chain(
        substitutions
            .iter()
            .filter(move |&color| color != colors.0 && color != colors.1),
    )
}

fn spend_hybrid_color(
    pool: &mut ManaPool,
    actual: ManaType,
    requirements: (ManaType, ManaType),
    spell: Option<&PaymentContext<'_>>,
    pins: &[ManaPipId],
    quality_demand: SourceQualityDemand,
) -> Option<ManaUnit> {
    if actual == requirements.0 || actual == requirements.1 {
        spend_eligible(
            pool,
            actual,
            spell,
            pins,
            quality_demand,
            ManaCostComponent::Typed,
        )
    } else {
        spend_color_prefer_non_z(pool, actual, pins, quality_demand, spell, |unit| {
            !unit.is_convoke_payment() && spell_permits_unit(spell, unit)
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn spend_any_for_required_colors(
    pool: &mut ManaPool,
    required_colors: &[ManaType],
    spell: Option<&PaymentContext<'_>>,
    policy: ManaSpendPolicy,
    demand: Option<&ColorDemand>,
    pins: &[ManaPipId],
    quality_demand: SourceQualityDemand,
    component: ManaCostComponent,
) -> Option<ManaUnit> {
    let substitutions = policy.substitutions_for(required_colors);
    if substitutions != ManaType::ALL.into_iter().collect() {
        let accepts = |pool: &ManaPool, unit: &ManaShape| {
            (required_colors.contains(&unit.color) || substitutions.contains(unit.color))
                && !unit.is_convoke_payment()
                && permits_component(spell, unit, component)
                && quality_demand.preserves_after(pool, unit, spell)
        };
        if let Some(unit) = spend_selected(pool, |pool| {
            pool.first_pinned_where(pins, |unit| accepts(pool, unit))
        }) {
            return Some(unit);
        }
        // Spend an exact unit outside the substitution set first. A flexible
        // unit with the printed color may still be needed by a later shard.
        for color in required_colors
            .iter()
            .copied()
            .filter(|&color| !substitutions.contains(color))
        {
            if let Some(unit) = spend_eligible(pool, color, spell, pins, quality_demand, component)
            {
                return Some(unit);
            }
        }
        for color in substitutions.iter() {
            if let Some(unit) =
                spend_color_prefer_non_z(pool, color, pins, quality_demand, spell, |unit| {
                    !unit.is_convoke_payment() && permits_component(spell, unit, component)
                })
            {
                return Some(unit);
            }
        }
        return None;
    }
    // CR 118.3a: this path pays a colored/hybrid requirement that any of
    // `required_colors` can satisfy. Scan a pinned unit across the eligible colors
    // first so a pin on (say) the white half of a W/U hybrid is honored before the
    // positional per-color fallback. Empty `pins` => unchanged ordering.
    if let Some(unit) = spend_selected(pool, |pool| {
        pool.first_pinned_where(pins, |unit| {
            required_colors.contains(&unit.color)
                && !unit.is_convoke_payment()
                && permits_component(spell, unit, component)
                && (quality_demand.snow == 0 || quality_demand.preserves_after(pool, unit, spell))
        })
    }) {
        return Some(unit);
    }
    // CR 106.6 + CR 609.4b: every type pays this symbol, so spend mana that
    // can't pay generic costs first. Colorless goes last: a {C} symbol may need
    // it. Once none is left, every eligible unit can pay generic, which is what
    // the `spend_any_eligible` fallback below requires.
    if component == ManaCostComponent::Typed {
        let typed_only = |unit: &ManaShape| is_typed_only(unit) && spell_permits_unit(spell, unit);
        if let Some(unit) = spend_selected(pool, |pool| {
            let last_choice = pool.first_where(typed_only)?;
            pool.first_pinned_where(pins, |unit| {
                !unit.is_convoke_payment()
                    && spell_permits_unit(spell, unit)
                    && (quality_demand.snow == 0
                        || quality_demand.preserves_after(pool, unit, spell))
            })
            .or_else(|| {
                pool.first_where(|unit| required_colors.contains(&unit.color) && typed_only(unit))
            })
            .or_else(|| {
                pool.first_where(|unit| unit.color != ManaType::Colorless && typed_only(unit))
            })
            .or(Some(last_choice))
        }) {
            return Some(unit);
        }
    }
    if quality_demand.snow > 0 {
        // CR 609.4b + CR 107.4h: a permitted off-color unit can pay this
        // requirement without changing its actual type or Snow provenance.
        // Scan pins over the same eligible substitution set as the fallback.
        if let Some(unit) = spend_selected(pool, |pool| {
            pool.first_pinned_where(pins, |unit| {
                !unit.is_convoke_payment()
                    && permits_component(spell, unit, component)
                    && quality_demand.preserves_after(pool, unit, spell)
            })
            .or_else(|| {
                required_colors.iter().find_map(|color| {
                    pool.first_where(|unit| {
                        unit.color == *color
                            && !unit.is_convoke_payment()
                            && permits_component(spell, unit, component)
                            && quality_demand.preserves_after(pool, unit, spell)
                    })
                })
            })
            .or_else(|| {
                pool.first_where(|unit| {
                    !unit.is_convoke_payment()
                        && permits_component(spell, unit, component)
                        && quality_demand.preserves_after(pool, unit, spell)
                })
            })
        }) {
            return Some(unit);
        }
    }
    for color in required_colors {
        if let Some(unit) = spend_eligible(pool, *color, spell, pins, quality_demand, component) {
            return Some(unit);
        }
    }

    spend_any_eligible(pool, spell, demand, pins)
}

/// CR 601.2b / CR 601.2h: Spend mana for a generic pip that is restricted to specific colors
/// by a "Spend only [colors] mana on X" casting restriction (e.g. Consume Spirit, Soul Burn, Emblazoned Golem).
fn spend_restricted_x_generic_eligible(
    pool: &mut ManaPool,
    allowed_colors: &[ManaType],
    spell: Option<&PaymentContext<'_>>,
    mana_spend_permission: Option<ManaSpendPolicy>,
    demand: Option<&ColorDemand>,
    pins: &[ManaPipId],
) -> Option<ManaUnit> {
    if let Some(policy) = mana_spend_permission {
        return spend_any_for_required_colors(
            pool,
            allowed_colors,
            spell,
            policy,
            demand,
            pins,
            SourceQualityDemand::default(),
            ManaCostComponent::Generic,
        );
    }
    if let Some(unit) = spend_selected(pool, |pool| {
        pool.first_pinned_where(pins, |unit| {
            allowed_colors.contains(&unit.color)
                && !unit.is_convoke_payment()
                && permits_generic(spell, unit)
        })
    }) {
        return Some(unit);
    }
    if allowed_colors.len() == 1 {
        return spend_eligible(
            pool,
            allowed_colors[0],
            spell,
            pins,
            SourceQualityDemand::default(),
            ManaCostComponent::Generic,
        );
    }
    let mut best: Option<(ManaType, bool, usize)> = None;
    for &color in allowed_colors {
        let count = eligible_color_count(pool, color, spell);
        if count > 0 && color_can_pay_generic(pool, color, spell) {
            let would_dip_into_reserve = demand
                .and_then(|d| mana_type_to_demand_index(color).map(|i| count <= d[i] as usize))
                .unwrap_or(false);
            let better = match best {
                None => true,
                Some((_, best_dip, best_count)) => {
                    (would_dip_into_reserve, count) < (best_dip, best_count)
                }
            };
            if better {
                best = Some((color, would_dip_into_reserve, count));
            }
        }
    }
    best.and_then(|(color, _, _)| {
        spend_eligible(
            pool,
            color,
            spell,
            pins,
            SourceQualityDemand::default(),
            ManaCostComponent::Generic,
        )
    })
}

/// Planner-layer generic spend that respects an outer cost's colored `demand`.
///
/// CR 107.4b + CR 118.10: A generic pip can be paid with any mana, but when an
/// outer cost (still being paid on the call stack) demands specific colors, a
/// nested sub-cost must not consume those colored units — each cost payment
/// applies to only one ability, so a unit reserved for the outer colored shard
/// can't also fund the sub-cost's generic pip. With `demand == Some`, this spends
/// only a SPENDABLE eligible unit: colorless / convoke, an undemanded color
/// (`demand[i] == 0`), or a color held in SURPLUS — its live eligible count
/// exceeds the demanded count (`count > demand[i]`), so consuming one still leaves
/// the outer cost whole. If only reserved (demanded, non-surplus) units remain it
/// returns `None` and the pip is left in the residual so auto-tap taps a different
/// source. The count is multiplicity-aware and shares `eligible_color_count` with
/// the real-spend twin `spend_any_eligible`, so the planner dry-run and real spend
/// rank colors identically. With `demand == None` it is byte-identical to
/// `spend_generic_eligible` — it never falls through to the least-available
/// ordering when reserved units are all that is left (WATCH-ITEM #1: the planner
/// must leave the residual, not coincidentally pay from a reserved unit).
fn spend_generic_non_demanded(
    pool: &mut ManaPool,
    spell: Option<&PaymentContext<'_>>,
    demand: Option<&ColorDemand>,
    pins: &[ManaPipId],
) -> Option<ManaUnit> {
    let Some(demand) = demand else {
        return spend_generic_eligible(pool, spell, None, pins);
    };

    // Convoke payment units are creature-tap stand-ins, not floated colored mana;
    // they are never reserved for an outer colored shard, so prefer them first
    // (mirrors `spend_generic_eligible`'s convoke-first ordering).
    if let Some(unit) = spend_selected(pool, |pool| {
        pool.first_where(|unit| unit.is_convoke_payment() && permits_generic(spell, unit))
    }) {
        return Some(unit);
    }

    // Among non-convoke units eligible under the spell context, pick one whose
    // color is SPENDABLE without dipping into the outer cost's colored reserve:
    // colorless (never demanded), an undemanded color (`demand[i] == 0`), or a
    // color held in SURPLUS — its live eligible count exceeds the demanded count
    // (`count > demand[i]`), so spending one still leaves enough for the outer
    // cost (CR 118.10). The count is multiplicity-aware and computed LIVE per
    // invocation (the pool shrinks as generic pips are spent), and is independent
    // of the two-tier `Z`-source preference below — it gates spendability, not
    // tier. Prefer non-`Z` units within the spendable set (mirrors
    // `spend_color_prefer_non_z`); if only demanded units remain, return `None`
    // and the pip stays in the residual so auto-tap taps a different source.
    let is_spendable = |pool: &ManaPool, unit: &ManaShape| -> bool {
        !unit.is_convoke_payment()
            && permits_generic(spell, unit)
            && color_is_unreserved(pool, unit.color, spell, demand)
    };

    spend_selected(pool, |pool| {
        pool.first_where(|unit| {
            !unit.source_could_produce_two_or_more_colors && is_spendable(pool, unit)
        })
        .or_else(|| pool.first_where(|unit| is_spendable(pool, unit)))
    })
}

fn spend_generic_eligible(
    pool: &mut ManaPool,
    spell: Option<&PaymentContext<'_>>,
    demand: Option<&ColorDemand>,
    pins: &[ManaPipId],
) -> Option<ManaUnit> {
    // CR 118.3a: a player-pinned real unit takes precedence over the convoke-first
    // ordering — the player explicitly directed which floated mana pays this
    // generic pip. Convoke markers are unstamped (`ManaPipId(0)`), so they can
    // never match a pin; the convoke-first fallback below is unchanged when no pin
    // applies. Empty `pins` => skip => legacy convoke-first then color-select.
    if let Some(unit) = spend_selected(pool, |pool| {
        pool.first_pinned_where(pins, |unit| {
            !unit.is_convoke_payment() && permits_generic(spell, unit)
        })
    }) {
        return Some(unit);
    }

    if let Some(unit) = spend_selected(pool, |pool| {
        pool.first_where(|unit| unit.is_convoke_payment() && permits_generic(spell, unit))
    }) {
        return Some(unit);
    }

    // CR 601.2h + CR 118.10: Forward the soft color demand so the generic pip is
    // paid from a non-demanded color when one is eligible, still spending a
    // demanded color when it is the only payable mana (CR 601.2h: a payable cost
    // can't be left unpaid — never false-unpayable).
    spend_any_eligible(pool, spell, demand, pins)
}

fn spend_any_unit(pool: &mut ManaPool, pins: &[ManaPipId]) -> Option<ManaUnit> {
    if pool.is_empty() {
        return None;
    }

    // CR 118.3a: honor a pin (any non-convoke unit) before the colorless-first /
    // least-available ordering. Empty `pins` => unchanged.
    if let Some(unit) = spend_selected(pool, |pool| {
        pool.first_pinned_where(pins, |unit| {
            !unit.is_convoke_payment() && permits_generic(None, unit)
        })
    }) {
        return Some(unit);
    }

    // Prefer colorless first, then least-available color
    if let Some(unit) = spend_eligible(
        pool,
        ManaType::Colorless,
        None,
        pins,
        SourceQualityDemand::default(),
        ManaCostComponent::Generic,
    ) {
        return Some(unit);
    }

    // Find the color with least available mana and spend it
    let colors = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ];

    let mut best: Option<(ManaType, usize)> = None;
    for &color in &colors {
        let count = pool.count_where(|unit| unit.color == color && !unit.is_convoke_payment());
        if count > 0 && color_can_pay_generic(pool, color, None) {
            match best {
                None => best = Some((color, count)),
                Some((_, best_count)) if count < best_count => best = Some((color, count)),
                _ => {}
            }
        }
    }

    best.and_then(|(color, _)| {
        spend_color_prefer_non_z(
            pool,
            color,
            pins,
            SourceQualityDemand::default(),
            None,
            |unit| !unit.is_convoke_payment() && permits_generic(None, unit),
        )
    })
}

/// CR 107.4h: Snow mana {S} — paid with one mana of any type from a snow source.
/// CR 601.2g: honors the spell context so a "can't spend mana" spell (Hogaak)
/// cannot pay a {S} shard from real pool snow mana.
fn spend_snow_unit(
    pool: &mut ManaPool,
    spell: Option<&PaymentContext<'_>>,
    pins: &[ManaPipId],
    demand: Option<&ColorDemand>,
) -> Option<ManaUnit> {
    // CR 118.3a: prefer a pinned snow unit before the first available one.
    spend_selected(pool, |pool| {
        pool.first_pinned_where(pins, |unit| {
            pays_snow(unit) && spell_permits_unit(spell, unit)
        })
        .or_else(|| {
            demand.and_then(|demand| {
                pool.first_where(|unit| {
                    pays_snow(unit)
                        && spell_permits_unit(spell, unit)
                        && color_is_unreserved(pool, unit.color, spell, demand)
                })
            })
        })
        .or_else(|| pool.first_where(|unit| pays_snow(unit) && spell_permits_unit(spell, unit)))
    })
}

fn spend_two_or_more_color_source_eligible(
    pool: &mut ManaPool,
    spell: Option<&PaymentContext<'_>>,
    pins: &[ManaPipId],
    quality_demand: SourceQualityDemand,
    demand: &RemainingPaymentColorDemand,
    minimum_life: Option<usize>,
    suffix_life_payments: impl Fn(&ManaPool) -> Option<usize>,
) -> Option<ManaUnit> {
    // CR 118.3a + CR 601.2h: a pinned {Z} unit is the preferred baseline;
    // pending Snow still requires the executable-suffix check below.
    let select = |pool: &ManaPool| {
        // CR 107.4c + CR 118.10: a Z preference cannot consume the only
        // colorless mana for a later strict C, just as it reserves strict colors.
        let colorless_is_unreserved = |color: ManaType| {
            color != ManaType::Colorless
                || demand.required_colorless == 0
                || eligible_color_count(pool, ManaType::Colorless, spell)
                    > demand.required_colorless as usize
        };
        let baseline = pool
            .first_pinned_where(pins, |unit| {
                pays_multicolor_source(unit) && spell_permits_unit(spell, unit)
            })
            .or_else(|| {
                // Preserve Snow without consuming the sole color for a later pip.
                // With no pending Snow, retain the existing source preference.
                (quality_demand.snow > 0)
                    .then(|| {
                        pool.first_where(|unit| {
                            pays_multicolor_source(unit)
                                && !unit.is_snow()
                                && spell_permits_unit(spell, unit)
                                && color_is_unreserved(pool, unit.color, spell, &demand.preferred)
                                && colorless_is_unreserved(unit.color)
                        })
                    })
                    .flatten()
            })
            .or_else(|| {
                // Optional Phyrexian demand may use life, but strict colored
                // demand must keep its mana. An incomplete pool must still reduce
                // Z below: auto-tap can supply the remaining Snow from another source.
                (quality_demand.snow > 0)
                    .then(|| {
                        pool.first_where(|unit| {
                            pays_multicolor_source(unit)
                                && spell_permits_unit(spell, unit)
                                && quality_demand.preserves_after(pool, unit, spell)
                                && color_is_unreserved(pool, unit.color, spell, &demand.required)
                                && colorless_is_unreserved(unit.color)
                        })
                    })
                    .flatten()
            })
            .or_else(|| {
                pool.first_where(|unit| {
                    pays_multicolor_source(unit) && spell_permits_unit(spell, unit)
                })
            })?
            .0;
        if quality_demand.snow == 0 {
            return Some(baseline);
        }
        let Some(minimum_life) = minimum_life else {
            return Some(baseline);
        };

        // CR 107.4e + CR 107.4f + CR 107.4h: hybrid alternatives can leave
        // Snow available without requiring both halves at once. Prove only
        // executable continuations, retaining the existing greedy authority.
        let score = |slot| {
            let mut remaining = pool.clone();
            remaining.swap_remove(slot);
            suffix_life_payments(&remaining)
        };
        let mut best = score(baseline).map(|life| (baseline, life));
        if best.is_some_and(|(_, life)| life == minimum_life) {
            return Some(baseline);
        }
        for (slot, unit) in pool.slotted_units() {
            if slot == baseline {
                continue;
            }
            let (shape, _) = unit.into_shape_and_pip();
            if !pays_multicolor_source(&shape)
                || !spell_permits_unit(spell, &shape)
                || !quality_demand.preserves_after(pool, &shape, spell)
            {
                continue;
            }
            if let Some(life) = score(slot) {
                if best.is_none_or(|(_, best_life)| life < best_life) {
                    best = Some((slot, life));
                    if life == minimum_life {
                        break;
                    }
                }
            }
        }
        // Preserve the old partial-pool reduction when no suffix completes.
        // Each recursive proof starts after this Z, strictly decreasing the
        // number of unprocessed Z requirements; it cannot revisit this seam.
        Some(best.map_or(baseline, |(slot, _)| slot))
    };
    let slot = select(pool)?;
    Some(pool.swap_remove(slot))
}

#[cfg(test)]
mod tests {
    use crate::game::object_reads::Reader;
    use std::sync::Arc;

    use super::*;
    use crate::game::game_object::GameObject;
    use crate::types::ability::{
        Comparator, ContinuousModification, Duration, QuantityExpr, QuantityRef, StaticCondition,
        StaticDefinition, TargetFilter,
    };
    use crate::types::game_state::LayersDirty;
    use crate::types::identifiers::CardId;
    use crate::types::identifiers::ObjectId;
    use crate::types::mana::{CostXSymbol, KickerStatus, ManaColor, ManaRestriction, SpellMeta};
    use crate::types::zones::Zone;

    fn flexible_search(accepts: &dyn Fn(&ManaCost) -> bool) -> Option<ResidualSearch<'_>> {
        Some(ResidualSearch {
            accepts,
            defer: SymbolDeferral::FlexibleSymbols,
        })
    }

    /// The building-block predicate must classify each shape the parser can produce.
    /// Generic + colored + snow + free `X` (pre-concretization sentinel) are all
    /// resolvable by `pay_mana_cost` without player input; hybrid and Phyrexian
    /// require a rules-level choice per CR 107.4e / 107.4f.
    #[test]
    fn classify_payment_recognizes_each_shard_class() {
        let unambiguous = |shards: Vec<ManaCostShard>| ManaCost::Cost { shards, generic: 0 };

        assert_eq!(
            classify_payment(&ManaCost::NoCost),
            PaymentClassification::Unambiguous
        );
        assert_eq!(
            classify_payment(&unambiguous(vec![
                ManaCostShard::Red,
                ManaCostShard::Red,
                ManaCostShard::Colorless,
            ])),
            PaymentClassification::Unambiguous,
            "pure single-color + colorless is always auto-payable"
        );
        assert_eq!(
            classify_payment(&unambiguous(vec![ManaCostShard::Snow, ManaCostShard::Blue])),
            PaymentClassification::Unambiguous,
            "snow + single color is auto-payable (pay_mana_cost picks deterministically)"
        );
        assert_eq!(
            classify_payment(&unambiguous(vec![ManaCostShard::TwoOrMoreColorSource])),
            PaymentClassification::Unambiguous,
            "{{Z}} is source-quality constrained but does not require a player choice"
        );
        assert_eq!(
            classify_payment(&unambiguous(vec![ManaCostShard::WhiteBlue])),
            PaymentClassification::NeedsHybridChoice,
        );
        assert_eq!(
            classify_payment(&unambiguous(vec![ManaCostShard::TwoGreen])),
            PaymentClassification::NeedsHybridChoice,
            "{{2/G}} is a hybrid choice: pay 2 generic or 1 green"
        );
        assert_eq!(
            classify_payment(&unambiguous(vec![ManaCostShard::ColorlessRed])),
            PaymentClassification::NeedsHybridChoice,
        );
        assert_eq!(
            classify_payment(&unambiguous(vec![ManaCostShard::PhyrexianBlack])),
            PaymentClassification::NeedsPhyrexianChoice,
        );
        assert_eq!(
            classify_payment(&unambiguous(vec![ManaCostShard::PhyrexianWhiteBlue])),
            PaymentClassification::NeedsPhyrexianChoice,
            "hybrid-phyrexian requires a choice (reported as phyrexian since life is an option)"
        );
        // First ambiguity wins — we report phyrexian before hybrid if both appear
        // after a phyrexian shard, which is fine for the auto-pay gate (both paths
        // require input; the variant is informational for future UI improvements).
        assert_eq!(
            classify_payment(&unambiguous(vec![
                ManaCostShard::Red,
                ManaCostShard::WhiteBlue,
                ManaCostShard::PhyrexianBlack,
            ])),
            PaymentClassification::NeedsHybridChoice,
            "scans in order — hybrid is found first"
        );
    }

    fn make_unit(color: ManaType) -> ManaUnit {
        ManaUnit {
            color,
            source_id: ObjectId(1),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        }
    }

    fn pool_with(units: &[(ManaType, usize)]) -> ManaPool {
        let mut pool = ManaPool::default();
        for (color, count) in units {
            for _ in 0..*count {
                pool.add(make_unit(*color));
            }
        }
        pool
    }

    #[test]
    fn can_pay_for_spell_delegates_to_atomic_selector_across_payment_shapes() {
        let ordinary = spell_meta(false);
        let context = PaymentContext::Spell(&ordinary);
        let cases = [
            (
                pool_with(&[(ManaType::Black, 2), (ManaType::Blue, 1)]),
                ManaCost::Cost {
                    shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                    generic: 1,
                },
                crate::types::mana::CostPermissionContext::default(),
                true,
            ),
            (
                pool_with(&[(ManaType::Green, 2)]),
                ManaCost::Cost {
                    shards: vec![ManaCostShard::WhiteBlue],
                    generic: 1,
                },
                crate::types::mana::CostPermissionContext {
                    mana_spend_permission: Some(ManaSpendPermission::AnyColor.into()),
                    ..Default::default()
                },
                true,
            ),
            (
                ManaPool::default(),
                ManaCost::Cost {
                    shards: vec![ManaCostShard::PhyrexianBlue],
                    generic: 0,
                },
                crate::types::mana::CostPermissionContext::default(),
                false,
            ),
            (
                ManaPool::default(),
                ManaCost::Cost {
                    shards: vec![ManaCostShard::PhyrexianBlue],
                    generic: 0,
                },
                crate::types::mana::CostPermissionContext {
                    max_life: 1,
                    ..Default::default()
                },
                true,
            ),
        ];

        for (pool, cost, permissions, expected) in cases {
            let before = fingerprint(&pool.units().collect::<Vec<_>>());
            let selected = select_mana_payment(
                &pool,
                &cost,
                None,
                Some(&context),
                permissions.mana_spend_permission,
                None,
                permissions.life_colors,
                &[],
            )
            .is_ok_and(|(_, life)| life.len() <= permissions.max_life as usize);
            assert_eq!(selected, expected);
            assert_eq!(
                can_pay_for_spell(&pool, &cost, Some(&context), permissions),
                selected
            );
            assert_eq!(
                fingerprint(&pool.units().collect::<Vec<_>>()),
                before,
                "preview mutated the pool"
            );
        }

        let mut restricted = make_unit(ManaType::Black);
        restricted.restrictions = vec![ManaRestriction::OnlyForActivation];
        let pool = ManaPool::from_units(vec![restricted]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        };
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            Some(&context),
            crate::types::mana::CostPermissionContext::default(),
        ));

        let fallback_pool = pool_with(&[(ManaType::White, 1), (ManaType::Blue, 1)]);
        let fallback_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::WhiteBlue],
            generic: 1,
        };
        assert!(select_mana_payment(
            &fallback_pool,
            &fallback_cost,
            Some(&[10, 0, 0, 0, 0]),
            Some(&context),
            None,
            None,
            crate::types::mana::LifePaymentColors::EMPTY,
            &[],
        )
        .is_ok());
        assert!(can_pay_for_spell(
            &fallback_pool,
            &fallback_cost,
            Some(&context),
            crate::types::mana::CostPermissionContext::default(),
        ));
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct ManaUnitFingerprint {
        color: ManaType,
        source_id: ObjectId,
        pip_id: ManaPipId,
        supertype: Option<crate::types::mana::ManaSupertype>,
        source_color_capability: super::super::mana_sources::SourceColorCapability,
        restrictions: Vec<ManaRestriction>,
        grants: Vec<ManaSpellGrant>,
        expiry: Option<ManaExpiry>,
    }

    fn fingerprint(units: &[ManaUnit]) -> Vec<ManaUnitFingerprint> {
        units
            .iter()
            .map(|unit| ManaUnitFingerprint {
                color: unit.color,
                source_id: unit.source_id,
                pip_id: unit.pip_id,
                supertype: unit.supertype,
                source_color_capability: unit.source_could_produce_two_or_more_colors.into(),
                restrictions: unit.restrictions.clone(),
                grants: unit.grants.clone(),
                expiry: unit.expiry,
            })
            .collect()
    }

    fn rich_unit(color: ManaType, source: u64, pip: u64) -> ManaUnit {
        ManaUnit {
            color,
            source_id: ObjectId(source),
            pip_id: ManaPipId(pip),
            supertype: Some(crate::types::mana::ManaSupertype::Snow),
            source_could_produce_two_or_more_colors: true,
            restrictions: vec![ManaRestriction::OnlyForSpell],
            grants: vec![ManaSpellGrant::CantBeCountered {
                filter: TargetFilter::Any,
            }],
            expiry: Some(ManaExpiry::EndOfTurn),
        }
    }

    /// CR 118.3a: pinned mana that can't all be spent is told apart from mana that
    /// can without trying every allocation, across the pins, previews and payment of
    /// one cast. Each row lists the floating mana, the pins, the steps one action may
    /// take, and the pins spent.
    #[test]
    fn pinned_payments_take_bounded_steps() {
        use crate::game::scenario::P1;
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::ability::is_mana_ability;
        use crate::types::zones::Zone;

        const JEGANTHA: &str = "Jegantha, the Wellspring";
        const INTELLIGENCE: &str = "The Rebellious Intelligence";
        const ORRERY: &str = "Chromatic Orrery";
        const STEP_LIMIT: usize = 100;

        let db = crate::test_support::shared_card_db();
        // The spell, the permanents, how much of each color floats beside their mana,
        // the pins in WUBRG order, and how many of each color the payment spends.
        let rows: [(&str, &[&str], usize, usize, ColorDemand); 4] = [
            // Each {2/C} takes at most two mana. The ordinary payment's one of each
            // color come first, then the earliest pins.
            ("Reaper King", &[], 3, 11, [3, 3, 3, 1, 0]),
            ("Reaper King", &[], 3, 15, [3, 3, 2, 1, 1]),
            // CR 609.4b: any mana pays any of the ten symbols.
            ("Progenitus", &[ORRERY], 3, 11, [3, 3, 2, 2, 0]),
            // CR 106.6: only {2/W} takes a restricted {W}, and only one.
            (
                "Reaper King",
                &[JEGANTHA, INTELLIGENCE],
                2,
                2,
                [1, 0, 0, 0, 0],
            ),
        ];
        for (spell, permanents, per_color, pin_count, expected) in rows {
            let mut scenario = GameScenario::new();
            scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
            let object_id = scenario.add_real_card(P0, spell, Zone::Hand, db);
            let permanents: Vec<_> = permanents
                .iter()
                .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
                .collect();
            for player in [P0, P1] {
                scenario.add_real_card(player, "Wastes", Zone::Library, db);
            }
            let mut runner = scenario.build();
            for &id in &permanents {
                let name = runner.state().objects[&id].name.clone();
                if name == ORRERY {
                    continue;
                }
                runner.state_mut().objects.get_mut(&id).unwrap().tapped = false;
                let ability_index = runner.state().objects[&id]
                    .abilities
                    .iter()
                    .position(is_mana_ability)
                    .expect("printed mana ability");
                runner
                    .act(GameAction::ActivateAbility {
                        source_id: id,
                        ability_index,
                        payment_mode: CastPaymentMode::Auto,
                    })
                    .unwrap();
            }
            for color in ManaType::ALL
                .into_iter()
                .filter(|color| *color != ManaType::Colorless)
            {
                for _ in 0..per_color {
                    let _ = runner
                        .state_mut()
                        .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]));
                }
            }
            let card_id = runner.state().objects[&object_id].card_id;
            runner
                .act(GameAction::CastSpell {
                    object_id,
                    card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Manual,
                })
                .unwrap();
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ManaPayment { .. }
            ));

            // The restricted {W} where there is any, or else mana of every color.
            let pool = &runner.state().players[0].mana_pool;
            let mut units: Vec<_> = pool
                .units()
                .filter(|unit| {
                    !holds_typed_only(pool)
                        || (unit.color == ManaType::White
                            && is_typed_only(&unit.clone().into_shape_and_pip().0))
                })
                .collect();
            units.truncate(pin_count);
            assert_eq!(units.len(), pin_count, "{spell}");

            let mut act = |action| {
                PAYMENT_STEPS.set(Some(PaymentSteps {
                    taken: 0,
                    limit: STEP_LIMIT,
                }));
                runner.act(action).unwrap();
                crate::game::derived_views::derive_views(runner.state(), Some(P0));
                PAYMENT_STEPS.take().unwrap().taken
            };
            for unit in &units {
                act(GameAction::SpendPoolMana {
                    pip_id: unit.pip_id,
                });
            }
            assert!(act(GameAction::PassPriority) > 0, "{spell} must search");

            assert_eq!(runner.state().objects[&object_id].zone, Zone::Stack);
            let pool = &runner.state().players[0].mana_pool;
            let mut spent = ColorDemand::default();
            for unit in units.iter().filter(|unit| !pool.contains_pip(unit.pip_id)) {
                spent[mana_type_to_demand_index(unit.color).unwrap()] += 1;
            }
            assert_eq!(spent, expected, "{spell} with {pin_count} pins");
        }
    }

    /// CR 107.4e + CR 107.4f: symbols that can be paid in the same ways are
    /// interchangeable, so Beseech the Queen's three {2/B} under K'rrik, Son of
    /// Yawgmoth have ten payments to compare, not twenty-seven.
    #[test]
    fn equal_symbols_share_payment_plans() {
        let shards = [ManaCostShard::TwoBlack; 3];
        let order = [0, 1, 2];
        let payment = PinnedPayment::new(
            PaymentContinuation {
                shards: &shards,
                generic: 0,
                order: &order,
                next_position: 0,
                quality_demand: SourceQualityDemand::default(),
            },
            None,
            None,
            None,
            [ManaColor::Black].into_iter().collect(),
        );
        assert_eq!(payment.plans(None).len(), 10);
        assert_eq!(payment.plans(Some(0)).len(), 4);
    }

    /// CR 118.3a + CR 107.4f: a pinned unit takes part in the search when the cost
    /// has Phyrexian symbols, whether or not the player was asked how to pay them.
    #[test]
    fn pins_are_searched_with_phyrexian_symbols() {
        let pay = |shards: Vec<ManaCostShard>,
                   generic,
                   units: &[ManaUnit],
                   choices,
                   life_colors,
                   pins: &[u64]| {
            let pins: Vec<_> = pins.iter().copied().map(ManaPipId).collect();
            let (spent, life) = pay_cost_with_demand_and_choices(
                &mut ManaPool::from_units(units.to_vec()),
                &ManaCost::Cost { shards, generic },
                None,
                None,
                None,
                choices,
                life_colors,
                &pins,
            )
            .expect("payable");
            let mut spent: Vec<_> = spent.iter().map(|unit| unit.pip_id.0).collect();
            spent.sort();
            (spent, life.len())
        };
        let free = |color, pip| ManaUnit {
            restrictions: vec![],
            ..rich_unit(color, 1, pip)
        };
        let typed_only = |color, pip| ManaUnit {
            restrictions: vec![ManaRestriction::CannotPayGeneric],
            ..rich_unit(color, 1, pip)
        };

        // Vault Skirge {1}{B/P}: the restricted {B} pays {B/P} and the other pays {1}.
        assert_eq!(
            pay(
                vec![ManaCostShard::PhyrexianBlack],
                1,
                &[
                    free(ManaType::Black, 1),
                    typed_only(ManaType::Black, 2),
                    free(ManaType::Red, 3),
                ],
                None,
                crate::types::mana::LifePaymentColors::EMPTY,
                &[1, 2],
            ),
            (vec![1, 2], 0)
        );

        // Ajani, Sleeper Agent {1}{G}{G/W/P}{W}: the three {W} fit only when the
        // unrestricted one pays {1}, leaving a restricted one for {G/W/P}.
        assert_eq!(
            pay(
                vec![
                    ManaCostShard::Green,
                    ManaCostShard::PhyrexianGreenWhite,
                    ManaCostShard::White,
                ],
                1,
                &[
                    typed_only(ManaType::White, 1),
                    typed_only(ManaType::White, 2),
                    free(ManaType::Black, 3),
                    typed_only(ManaType::Green, 4),
                    free(ManaType::White, 5),
                ],
                None,
                crate::types::mana::LifePaymentColors::EMPTY,
                &[1, 2, 5],
            ),
            (vec![1, 2, 4, 5], 0)
        );

        // Beseech the Queen {2/B}{2/B}{2/B} under K'rrik, Son of Yawgmoth: the two
        // pinned {R} pay the symbol the player chose to pay with mana.
        assert_eq!(
            pay(
                vec![ManaCostShard::TwoBlack; 3],
                0,
                &[
                    free(ManaType::Black, 1),
                    free(ManaType::Red, 2),
                    free(ManaType::Red, 3),
                ],
                Some(&[
                    ShardChoice::PayMana,
                    ShardChoice::PayLife,
                    ShardChoice::PayLife,
                ]),
                [ManaColor::Black].into_iter().collect(),
                &[2, 3],
            ),
            (vec![2, 3], 2)
        );
    }

    #[test]
    fn hybrid_explicit_mana_early_return_enforces_prefix_life_budget() {
        assert_hybrid_prefix_life_budget(&[
            ShardChoice::PayLife,
            ShardChoice::PayLife,
            ShardChoice::PayMana,
        ]);
    }

    #[test]
    fn hybrid_automatic_mana_early_return_enforces_prefix_life_budget() {
        // A partial vector is an existing helper-domain input: the final
        // hybrid uses its automatic-mana arm, the fourth early-return site.
        assert_hybrid_prefix_life_budget(&[ShardChoice::PayLife, ShardChoice::PayLife]);
    }

    fn assert_hybrid_prefix_life_budget(choices: &[ShardChoice]) {
        // Ashenmoor Liege's printed cost under K'rrik's real black-life
        // permission supplies three hybrid-Phyrexian requirements. Its public
        // cast preservation test is in mana_any_one_color_quantity.rs. This
        // direct production payer API test bypasses the public vector-count
        // guard deliberately, to test the payer's own life-budget contract.
        let cost = crate::types::mana::parse_mtgjson_mana_cost("{1}{B/R}{B/R}{B/R}");
        let mut life_colors = crate::types::mana::LifePaymentColors::EMPTY;
        life_colors.insert(ManaColor::Black);
        let pool = ManaPool::from_units(
            [
                ManaType::Colorless,
                ManaType::Red,
                ManaType::Red,
                ManaType::Red,
            ]
            .into_iter()
            .enumerate()
            .map(|(index, color)| ManaUnit {
                pip_id: ManaPipId(index as u64 + 1),
                ..make_unit(color)
            }),
        );
        let before = fingerprint(&pool.units().collect::<Vec<_>>());
        let select = |choices: Option<&[ShardChoice]>, budget| {
            select_mana_payment_with_life_budget(
                &pool,
                &cost,
                None,
                None,
                None,
                choices,
                life_colors,
                &[],
                budget,
            )
        };
        for budget in [Some(2), None] {
            let (spent, life) = select(Some(choices), budget).unwrap();
            assert_eq!(spent.len(), 2);
            assert_eq!(life.len(), 2);
        }
        for choices in [
            vec![
                ShardChoice::PayLife,
                ShardChoice::PayMana,
                ShardChoice::PayMana,
            ],
            vec![
                ShardChoice::PayMana,
                ShardChoice::PayLife,
                ShardChoice::PayMana,
            ],
            vec![
                ShardChoice::PayMana,
                ShardChoice::PayMana,
                ShardChoice::PayLife,
            ],
        ] {
            let (spent, life) = select(Some(&choices), Some(1)).unwrap();
            assert_eq!(spent.len(), 3);
            assert_eq!(life.len(), 1);
        }
        let (spent, life) = select(None, Some(0)).unwrap();
        assert_eq!(spent.len(), 4);
        assert!(life.is_empty());
        assert_eq!(fingerprint(&pool.units().collect::<Vec<_>>()), before);
        // CR 107.4f + CR 118.3: saturating the suffix budget at zero
        // cannot authorize the prefix's two already selected life payments.
        assert_eq!(
            select(Some(choices), Some(1)),
            Err(PaymentError::InsufficientMana)
        );
        assert_eq!(fingerprint(&pool.units().collect::<Vec<_>>()), before);
    }

    const DJINN_ILLUMINATUS_ORACLE: &str = "({U/R} can be paid with either {U} or {R}.)\nFlying\nEach instant and sorcery spell you cast has replicate. The replicate cost is equal to its mana cost. (When you cast it, copy it for each time you paid its replicate cost. You may choose new targets for the copies.)";
    const MANAMORPHOSE_ORACLE: &str = "Add two mana in any combination of colors.\nDraw a card.";
    const FOOD_CHAIN_ORACLE: &str = "Exile a creature you control: Add X mana of any one color, where X is 1 plus the exiled creature's mana value. Spend this mana only to cast creature spells.";

    use crate::game::scenario::{GameRunner, GameScenario, P0};
    use crate::types::actions::GameAction;
    use crate::types::game_state::{CastPaymentMode, StackEntry, WaitingFor};

    struct DjinnManamorphoseFixture {
        runner: GameRunner,
        djinn: ObjectId,
        spell: ObjectId,
        food_chain: Option<(ObjectId, ObjectId)>,
        untapped_land: Option<ObjectId>,
    }

    fn djinn_manamorphose_board() -> (GameScenario, ObjectId, ObjectId) {
        use crate::types::mana::parse_mtgjson_mana_cost;
        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let djinn = scenario
            .add_creature_from_oracle(P0, "Djinn Illuminatus", 3, 5, DJINN_ILLUMINATUS_ORACLE)
            .with_mana_cost(parse_mtgjson_mana_cost("{5}{U/R}{U/R}"))
            .with_subtypes(vec!["Djinn"])
            .id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Manamorphose", true, MANAMORPHOSE_ORACLE)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{R/G}"))
            .id();
        (scenario, djinn, spell)
    }

    fn homogeneous_djinn_manamorphose(
        r: usize,
        g: usize,
        c: usize,
        food_chain: bool,
        extra_land: Option<ManaColor>,
    ) -> DjinnManamorphoseFixture {
        let (mut scenario, djinn, spell) = djinn_manamorphose_board();
        let untapped_land = extra_land.map(|color| scenario.add_basic_land(P0, color));
        let food_chain = food_chain.then(|| {
            let chain = scenario
                .add_enchantment_from_oracle(P0, "Food Chain", FOOD_CHAIN_ORACLE)
                .with_mana_cost(crate::types::mana::parse_mtgjson_mana_cost("{2}{G}"))
                .id();
            let bears = scenario
                .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, "")
                .with_mana_cost(crate::types::mana::parse_mtgjson_mana_cost("{1}{G}"))
                .with_subtypes(vec!["Bear"])
                .id();
            (chain, bears)
        });
        let units = [
            (ManaType::Red, r),
            (ManaType::Green, g),
            (ManaType::Colorless, c),
        ]
        .into_iter()
        .flat_map(|(color, count)| std::iter::repeat_with(move || make_unit(color)).take(count))
        .collect();
        // One call fixes the favorable R-then-G-then-C slot order. These are
        // fixture resources, not mana produced by the spell being paid for.
        scenario.with_mana_pool(P0, units);
        DjinnManamorphoseFixture {
            runner: scenario.build(),
            djinn,
            spell,
            food_chain,
            untapped_land,
        }
    }

    fn multi_producer_djinn_manamorphose(
        r: usize,
        g: usize,
        c: usize,
        extra_land: Option<ManaColor>,
    ) -> DjinnManamorphoseFixture {
        let order: Vec<_> = [
            (ManaType::Red, r),
            (ManaType::Green, g),
            (ManaType::Colorless, c),
        ]
        .into_iter()
        .flat_map(|(color, count)| std::iter::repeat_n(color, count))
        .collect();
        ordered_multi_producer_djinn_manamorphose(&order, extra_land)
    }

    fn ordered_multi_producer_djinn_manamorphose(
        order: &[ManaType],
        extra_land: Option<ManaColor>,
    ) -> DjinnManamorphoseFixture {
        let (mut scenario, djinn, spell) = djinn_manamorphose_board();
        let mut producers = Vec::new();
        for &color in order {
            let source = match color {
                ManaType::Red => scenario.add_basic_land(P0, ManaColor::Red),
                ManaType::Green => scenario.add_basic_land(P0, ManaColor::Green),
                ManaType::Colorless => scenario
                    .add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.")
                    .id(),
                ManaType::White | ManaType::Blue | ManaType::Black => {
                    panic!("this real-land fixture uses only Mountain, Forest and Wastes")
                }
            };
            producers.push((source, color));
        }
        let untapped_land = extra_land.map(|color| scenario.add_basic_land(P0, color));
        let mut runner = scenario.build();
        for &(source, color) in &producers {
            if color == ManaType::Colorless {
                let object = runner.state_mut().objects.get_mut(&source).unwrap();
                object
                    .card_types
                    .supertypes
                    .push(crate::types::Supertype::Basic);
                object.base_card_types = object.card_types.clone();
            }
        }
        crate::game::layers::evaluate_layers(runner.state_mut());
        assert!(runner.state().players[0].mana_pool.is_empty());
        // CR 305.6 + CR 106.3 + CR 113.7: activate each particular real land's
        // engine-authored action. Every pip keeps its actual producing object.
        for (index, &(source, color)) in producers.iter().enumerate() {
            let (_, _, grouped) = crate::ai_support::legal_actions_full(runner.state());
            let action = grouped[&source]
                .iter()
                .find(|action| {
                    matches!(action,
                GameAction::TapLandForMana { selection, .. }
                    if selection.source.object_id == source && selection.mana_type == color)
                })
                .expect("the particular printed land offers its own mana action")
                .clone();
            runner.act(action).unwrap();
            assert!(runner.state().objects[&source].tapped);
            assert_eq!(runner.state().players[0].mana_pool.total(), index + 1);
            assert_eq!(
                runner.state().players[0]
                    .mana_pool
                    .units()
                    .filter(|unit| unit.source_id == source && unit.color == color)
                    .count(),
                1
            );
        }
        let units: Vec<_> = runner.state().players[0].mana_pool.units().collect();
        assert_eq!(units.len(), producers.len());
        let mut pips = HashSet::new();
        for (unit, &(source, color)) in units.iter().zip(&producers) {
            assert_eq!(unit.source_id, source);
            assert_eq!(unit.color, color);
            assert!(unit.pip_id.0 != 0 && pips.insert(unit.pip_id));
            assert!(
                unit.restrictions.is_empty() && unit.grants.is_empty() && unit.expiry.is_none()
            );
            assert!(unit.supertype.is_none() && !unit.source_could_produce_two_or_more_colors);
        }
        assert!(producers
            .iter()
            .all(|&(source, _)| runner.state().objects[&source].tapped));
        let available: Vec<_> =
            crate::game::mana_sources::activatable_mana_source_selections(runner.state(), P0)
                .into_iter()
                .map(|selection| selection.source.object_id)
                .collect();
        assert_eq!(available, untapped_land.into_iter().collect::<Vec<_>>());
        DjinnManamorphoseFixture {
            runner,
            djinn,
            spell,
            food_chain: None,
            untapped_land,
        }
    }

    fn assert_uncommitted_manamorphose_announcement(fixture: &DjinnManamorphoseFixture) {
        use crate::types::game_state::{CastingVariant, StackEntryKind};
        let state = fixture.runner.state();
        // CR 601.2a + CR 601.2i: the proposed spell is already on the stack;
        // it becomes cast only after the casting steps, including payment, finish.
        assert_eq!(state.stack.len(), 1);
        assert_eq!(
            state.stack[0],
            StackEntry {
                id: fixture.spell,
                source_id: fixture.spell,
                controller: P0,
                kind: StackEntryKind::Spell {
                    card_id: state.objects[&fixture.spell].card_id,
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            }
        );
    }

    fn announce_manamorphose(fixture: &mut DjinnManamorphoseFixture, n: usize) -> ManaCost {
        use crate::types::ability::{
            AbilityCost, AdditionalCost, AdditionalCostOrigin, AdditionalCostRepeatability, Effect,
            ManaProduction,
        };
        let runner = &mut fixture.runner;
        let printed = crate::types::mana::parse_mtgjson_mana_cost("{1}{R/G}");
        // Guard the real production and chained draw, rather than letting a
        // strict-failure parse satisfy an unpayable-cost assertion.
        let ability = &runner.state().objects[&fixture.spell].abilities[0];
        assert!(matches!(
            &*ability.effect,
            Effect::Mana {
                produced: ManaProduction::AnyCombination {
                    count: QuantityExpr::Fixed { value: 2 },
                    ..
                },
                ..
            }
        ));
        let draw = ability
            .sub_ability
            .as_ref()
            .expect("Manamorphose must retain its draw");
        assert!(matches!(
            &*draw.effect,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                ..
            }
        ));
        assert!(draw.sub_ability.is_none());
        assert_eq!(runner.state().objects[&fixture.spell].mana_cost, printed);
        assert_eq!(
            runner.state().objects[&fixture.djinn].mana_cost,
            crate::types::mana::parse_mtgjson_mana_cost("{5}{U/R}{U/R}")
        );
        runner
            .act(GameAction::CastSpell {
                object_id: fixture.spell,
                card_id: runner.state().objects[&fixture.spell].card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Manual,
            })
            .expect("the payable printed base must enter the real announcement");
        // CR 702.56a + CR 702.56b + CR 601.2b + CR 601.2f: each declaration repeats the recipient's
        // full printed cost, then decline the next offer if another repetition fits.
        for paid in 0..n {
            let WaitingFor::OptionalCostChoice {
                player,
                cost,
                times_kicked,
                origin,
                pending_cast,
                ..
            } = &runner.state().waiting_for
            else {
                assert_eq!(
                    paid + 1,
                    n,
                    "expected P0 replicate offer before the final repetition, got {:?}",
                    runner.state().waiting_for,
                );
                break;
            };
            assert_eq!(*player, P0);
            assert_eq!(*times_kicked, paid as u32);
            assert_eq!(*origin, AdditionalCostOrigin::Replicate);
            let instance = pending_cast
                .additional_cost_queue
                .first()
                .expect("selected replicate instance");
            assert_eq!(instance.origin, AdditionalCostOrigin::Replicate);
            assert_eq!(instance.origin_ordinal, 0);
            let AdditionalCost::Optional {
                cost: AbilityCost::Mana { cost },
                repeatability,
                ..
            } = cost
            else {
                panic!("replicate must offer its mana cost");
            };
            assert_eq!(*repeatability, AdditionalCostRepeatability::Repeatable);
            assert_eq!(*cost, printed);
            runner
                .act(GameAction::DecideOptionalCost {
                    index: usize::from(paid + 1 >= n),
                })
                .unwrap();
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::RedGreen; n],
            generic: n as u32,
        };
        assert_eq!(runner.state().pending_cast.as_ref().unwrap().cost, cost);
        assert_eq!(runner.state().objects[&fixture.spell].zone, Zone::Hand);
        assert_eq!(
            runner.state().objects[&fixture.spell].mana_spent_to_cast_amount,
            0
        );
        assert!(!runner.state().objects[&fixture.spell].mana_spent_to_cast);
        assert_uncommitted_manamorphose_announcement(fixture);
        if let Some(land) = fixture.untapped_land {
            // Set up the same short-pool payment probe after a legal
            // announcement. The added source has produced no mana.
            let land = fixture.runner.state_mut().objects.get_mut(&land).unwrap();
            assert!(!land.tapped);
            land.tapped = true;
        }
        cost
    }

    fn activate_food_chain_for_manamorphose(
        fixture: &mut DjinnManamorphoseFixture,
    ) -> Vec<ManaUnitFingerprint> {
        use crate::types::game_state::{ManaChoice, ManaChoicePrompt, PayCostKind};
        let (chain, bears) = fixture.food_chain.unwrap();
        let runner = &mut fixture.runner;
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        runner
            .act(GameAction::ActivateAbility {
                source_id: chain,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        let WaitingFor::PayCost {
            player,
            kind: PayCostKind::ExileFromManaZone { zone },
            choices,
            count,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "Food Chain must ask for a real exile cost, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert_eq!(*zone, Zone::Battlefield);
        assert_eq!(*count, 1);
        assert_eq!(choices.len(), 2);
        assert!(choices.contains(&bears) && choices.contains(&fixture.djinn));
        runner
            .act(GameAction::SelectCards { cards: vec![bears] })
            .unwrap();
        let WaitingFor::ChooseManaColor {
            player,
            choice: ManaChoicePrompt::SingleColor { options },
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "Food Chain must ask its producer's color, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert_eq!(options.len(), 5);
        assert!(options.contains(&ManaType::Red));
        runner
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            })
            .unwrap();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        // CR 106.3 + CR 106.6: MV two Bears gives three creature-only units;
        // the instant cannot spend them, even though they increase raw total.
        assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
        assert_eq!(
            runner.state().objects[&fixture.djinn].zone,
            Zone::Battlefield
        );
        assert_eq!(
            runner.state().objects[&fixture.djinn].power(Reader::Outside),
            Some(3)
        );
        assert_eq!(
            runner.state().objects[&fixture.djinn].toughness(Reader::Outside),
            Some(5)
        );
        let meta =
            crate::game::casting::build_spell_meta(runner.state(), P0, fixture.spell).unwrap();
        let context = PaymentContext::Spell(&meta);
        let pool = &runner.state().players[0].mana_pool;
        assert_eq!(
            pool.count_where(|unit| spell_permits_unit(Some(&context), unit)),
            pool.total() - 3
        );
        let chain_units: Vec<_> = runner.state().players[0]
            .mana_pool
            .units()
            .filter(|unit| unit.source_id == chain)
            .collect();
        assert_eq!(chain_units.len(), 3);
        assert_eq!(
            chain_units
                .iter()
                .map(|unit| unit.pip_id)
                .collect::<HashSet<_>>()
                .len(),
            3
        );
        assert!(chain_units.iter().all(|unit| unit.pip_id.0 != 0
            && unit.color == ManaType::Red
            && !unit.restrictions.is_empty()
            && !spell_permits_unit(Some(&context), &unit.clone().into_shape_and_pip().0)));
        fingerprint(&chain_units)
    }

    fn begin_hybrid_work(
        label: &'static str,
        entry_clone_limit: usize,
        payment_clone_limit: usize,
    ) {
        HYBRID_PAYMENT_WORK.with_borrow_mut(|work| {
            assert!(work.is_none());
            *work = Some(HybridPaymentWork {
                label,
                entry_clone_limit,
                payment_clone_limit,
                reductions: Vec::new(),
                selectors: Vec::new(),
                current_reduction: None,
                current_selector: None,
            });
        });
    }

    fn take_hybrid_work() -> HybridPaymentWork {
        let work = HYBRID_PAYMENT_WORK.with_borrow_mut(|work| work.take().unwrap());
        assert!(work.current_reduction.is_none() && work.current_selector.is_none());
        eprintln!("hybrid WORK {}: {work:?}", work.label);
        work
    }

    fn finish_payable_manamorphose(
        fixture: &mut DjinnManamorphoseFixture,
        n: usize,
        cost: &ManaCost,
    ) {
        use crate::types::ability::AdditionalCostOrigin;
        let before = fingerprint(
            &fixture.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        begin_hybrid_work("public payable PassPriority", 0, n);
        fixture.runner.act(GameAction::PassPriority).unwrap();
        let work = take_hybrid_work();
        assert!(work.reductions.iter().any(|root| root.cost == *cost
            && root.funding == ReductionFunding::Unconstrained
            && root.residual == Some(ManaCost::NoCost)));
        assert!(work
            .reductions
            .iter()
            .all(|root| root.funding == ReductionFunding::Unconstrained
                && root.requests == 0
                && root.entry_clones == 0
                && root.alternative_entries == 0
                && root.alternative_clones == 0));
        assert!(!work.selectors.is_empty());
        for attempt in &work.selectors {
            assert_eq!(attempt.cost, *cost);
            assert_eq!(attempt.next_position, 0);
            assert!(attempt.label.starts_with("selector"));
            assert!(
                attempt.entries > 0
                    && attempt.alternative_clones > 0
                    && attempt.alternative_clones <= n
            );
        }
        let state = fixture.runner.state();
        // CR 118.3a + CR 601.2h: the cast spends exactly its locked total;
        // every remaining pip is an unchanged original actual unit.
        assert_eq!(state.objects[&fixture.spell].zone, Zone::Stack);
        assert!(state
            .stack
            .iter()
            .any(|entry| entry.source_id == fixture.spell));
        assert_eq!(
            state.objects[&fixture.spell].mana_spent_to_cast_amount,
            (2 * n) as u32
        );
        let records = &state.objects[&fixture.spell].additional_cost_payments;
        if n == 1 {
            assert!(records.is_empty());
        } else {
            // CR 702.56a + CR 702.56b: this instance has n - 1 paid repetitions.
            assert_eq!(records.len(), n - 1);
            for record in records {
                assert_eq!(record.origin, AdditionalCostOrigin::Replicate);
                assert_eq!(record.origin_ordinal, 0);
                assert_eq!(record.count, 1);
            }
            assert_eq!(
                records.iter().map(|record| record.count).sum::<u32>(),
                (n - 1) as u32
            );
        }
        let after = fingerprint(&state.players[0].mana_pool.units().collect::<Vec<_>>());
        assert_eq!(after.len(), before.len() - 2 * n);
        assert!(after.iter().all(|unit| before.contains(unit)));
        assert!(state.pending_cast.is_none() && state.active_payment_pins.is_empty());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    fn assert_refused_manamorphose(
        fixture: &DjinnManamorphoseFixture,
        cost: &ManaCost,
        before: &[ManaUnitFingerprint],
        stack_before: &im::Vector<StackEntry>,
    ) {
        let state = fixture.runner.state();
        // CR 601.2h: a refused final payment must not spend a partial cost.
        let land = fixture
            .untapped_land
            .expect("a mana source made declaration legal");
        assert!(
            state.objects[&land].tapped,
            "the payment probe has no spare source"
        );
        assert_eq!(
            fingerprint(&state.players[0].mana_pool.units().collect::<Vec<_>>()),
            before
        );
        assert_uncommitted_manamorphose_announcement(fixture);
        assert_eq!(&state.stack, stack_before);
        assert_eq!(state.objects[&fixture.spell].zone, Zone::Hand);
        assert_eq!(state.objects[&fixture.spell].mana_spent_to_cast_amount, 0);
        assert!(!state.objects[&fixture.spell].mana_spent_to_cast);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        assert_eq!(state.pending_cast.as_ref().unwrap().cost, *cost);
        assert!(state.active_payment_pins.is_empty());
    }

    fn assert_unpayable_reducer_work(
        work: &HybridPaymentWork,
        cost: &ManaCost,
        residual: ManaCost,
        b: usize,
        reuse: bool,
    ) {
        assert!(work
            .reductions
            .iter()
            .any(|root| root.funding == ReductionFunding::Unconstrained && root.cost == *cost));
        let roots: Vec<_> = work
            .reductions
            .iter()
            .filter(|root| root.funding == ReductionFunding::RequireFundable)
            .collect();
        assert!(
            !roots.is_empty(),
            "actual public action must reach the fundable reducer before any later selector"
        );
        for root in roots {
            assert_eq!(root.cost, *cost);
            assert_eq!(root.residual, Some(residual.clone()));
            assert!(root.requests > 0 && root.entry_clones > 0 && root.alternative_entries > 0);
            assert!(
                root.entry_clones <= b
                    && root.requests <= 1 + 3 * b
                    && root.alternative_clones <= 2 * b
            );
            if reuse {
                assert!(root.reuse > 0, "equivalent exact residuals must be reused");
            }
        }
        // Downstream attempts are recorded individually; their presence is not
        // required when an earlier public planner/payment stage refuses.
        for attempt in &work.selectors {
            assert_eq!(attempt.cost, *cost);
        }
    }

    fn supplement_manamorphose_selector(
        fixture: &DjinnManamorphoseFixture,
        cost: &ManaCost,
        clone_limit: usize,
        expect_reuse: bool,
    ) {
        let state = fixture.runner.state();
        let meta = crate::game::casting::build_spell_meta(state, P0, fixture.spell).unwrap();
        let context = PaymentContext::Spell(&meta);
        let permissions =
            crate::game::static_abilities::build_cost_permission_context(state, P0, None);
        assert!(permissions.mana_spend_permission.is_none() && permissions.life_colors.is_empty());
        begin_hybrid_work(
            "supplementary exact announced-cost selector",
            0,
            clone_limit,
        );
        assert_eq!(
            select_mana_payment_with_life_budget(
                &state.players[0].mana_pool,
                cost,
                None,
                Some(&context),
                permissions.mana_spend_permission,
                None,
                permissions.life_colors,
                &[],
                Some(permissions.max_life as usize)
            ),
            Err(PaymentError::InsufficientMana)
        );
        let work = take_hybrid_work();
        assert!(work.reductions.is_empty());
        assert_eq!(work.selectors.len(), 1);
        let attempt = &work.selectors[0];
        assert_eq!(attempt.cost, *cost);
        assert_eq!(attempt.next_position, 0);
        assert!(attempt.entries > 0);
        assert!(attempt.alternative_clones <= clone_limit);
        if expect_reuse {
            assert!(attempt.failed_key_hits > 0 && attempt.alternative_clones > 0);
            assert_eq!(attempt.count_rejections, 0);
        } else {
            assert!(attempt.count_rejections > 0);
            assert_eq!(attempt.alternative_clones, 0);
        }
    }

    fn cancel_manamorphose(fixture: &mut DjinnManamorphoseFixture) {
        fixture.runner.act(GameAction::CancelCast).unwrap();
        assert!(
            fixture.runner.state().stack.is_empty()
                && fixture.runner.state().pending_cast.is_none()
        );
        assert!(matches!(
            fixture.runner.state().waiting_for,
            WaitingFor::Priority { player: P0, .. }
        ));
    }

    #[test]
    fn djinn_manamorphose_payable_repeatable_hybrids_have_bounded_work_homogeneous_n4() {
        let mut ordinary = homogeneous_djinn_manamorphose(2, 2, 4, false, None);
        let cost = announce_manamorphose(&mut ordinary, 4);
        finish_payable_manamorphose(&mut ordinary, 4, &cost);

        let mut decline = homogeneous_djinn_manamorphose(1, 0, 1, false, None);
        let cost = announce_manamorphose(&mut decline, 1);
        finish_payable_manamorphose(&mut decline, 1, &cost);

        let mut restricted = homogeneous_djinn_manamorphose(2, 2, 4, true, None);
        let cost = announce_manamorphose(&mut restricted, 4);
        let chain = activate_food_chain_for_manamorphose(&mut restricted);
        finish_payable_manamorphose(&mut restricted, 4, &cost);
        let remainder = fingerprint(
            &restricted.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        assert_eq!(remainder.len(), 3);
        assert!(chain.iter().all(|unit| remainder.contains(unit)));

        let mut pinned = homogeneous_djinn_manamorphose(2, 2, 5, true, None);
        let cost = announce_manamorphose(&mut pinned, 4);
        let pin = pinned.runner.state().players[0]
            .mana_pool
            .units()
            .filter(|unit| unit.color == ManaType::Colorless)
            .last()
            .unwrap()
            .pip_id;
        let chain = activate_food_chain_for_manamorphose(&mut pinned);
        pinned
            .runner
            .act(GameAction::SpendPoolMana { pip_id: pin })
            .unwrap();
        assert_eq!(
            pinned
                .runner
                .state()
                .pending_cast
                .as_ref()
                .unwrap()
                .pinned_pool_units,
            vec![pin]
        );
        finish_payable_manamorphose(&mut pinned, 4, &cost);
        // CR 106.4a + CR 118.3a: retain excess and all ineligible units, while
        // honoring the exact public pin rather than ManaUnit's pip-blind Eq.
        let remainder = fingerprint(
            &pinned.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        assert!(!remainder.iter().any(|unit| unit.pip_id == pin));
        assert_eq!(
            remainder
                .iter()
                .filter(|unit| unit.color == ManaType::Colorless && unit.restrictions.is_empty())
                .count(),
            1
        );
        assert!(chain.iter().all(|unit| remainder.contains(unit)));
    }

    #[test]
    fn djinn_manamorphose_payable_repeatable_hybrids_have_bounded_work_homogeneous_n8() {
        let mut fixture = homogeneous_djinn_manamorphose(4, 4, 8, false, None);
        let cost = announce_manamorphose(&mut fixture, 8);
        finish_payable_manamorphose(&mut fixture, 8, &cost);
    }

    #[test]
    fn djinn_manamorphose_payable_repeatable_hybrids_have_bounded_work_multi_producer_n8() {
        let mut fixture = multi_producer_djinn_manamorphose(4, 4, 8, None);
        let cost = announce_manamorphose(&mut fixture, 8);
        finish_payable_manamorphose(&mut fixture, 8, &cost);
        assert!(fixture.runner.state().players[0].mana_pool.is_empty());
    }

    #[test]
    fn djinn_manamorphose_failing_generic_suffix_is_rejected_with_bounded_work_homogeneous_n4() {
        let mut payable = homogeneous_djinn_manamorphose(2, 2, 4, false, None);
        let cost = announce_manamorphose(&mut payable, 4);
        finish_payable_manamorphose(&mut payable, 4, &cost);

        let mut short = homogeneous_djinn_manamorphose(2, 2, 3, false, Some(ManaColor::Red));
        let cost = announce_manamorphose(&mut short, 4);
        let before = fingerprint(
            &short.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        let stack_before = short.runner.state().stack.clone();
        begin_hybrid_work("public generic-short homogeneous n4", 45, 0);
        assert!(short.runner.act(GameAction::PassPriority).is_err());
        let work = take_hybrid_work();
        assert_refused_manamorphose(&short, &cost, &before, &stack_before);
        assert_unpayable_reducer_work(
            &work,
            &cost,
            ManaCost::Cost {
                shards: vec![],
                generic: 1,
            },
            45,
            true,
        );
        supplement_manamorphose_selector(&short, &cost, 0, false);
        cancel_manamorphose(&mut short);

        // Keep all Food Chain operations after this body's designated public
        // B+1 discriminator and supplement, including on the bfd36 comparison.
        let mut chain_payable = homogeneous_djinn_manamorphose(2, 2, 4, true, None);
        let cost = announce_manamorphose(&mut chain_payable, 4);
        let produced = activate_food_chain_for_manamorphose(&mut chain_payable);
        finish_payable_manamorphose(&mut chain_payable, 4, &cost);
        let remainder = fingerprint(
            &chain_payable.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        assert!(produced.iter().all(|unit| remainder.contains(unit)));

        let mut chain_short = homogeneous_djinn_manamorphose(2, 2, 3, true, Some(ManaColor::Red));
        let cost = announce_manamorphose(&mut chain_short, 4);
        activate_food_chain_for_manamorphose(&mut chain_short);
        let before = fingerprint(
            &chain_short.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        assert!(before.len() >= 8);
        let stack_before = chain_short.runner.state().stack.clone();
        begin_hybrid_work("public Food Chain generic-short n4", 121, 0);
        assert!(chain_short.runner.act(GameAction::PassPriority).is_err());
        let work = take_hybrid_work();
        assert_refused_manamorphose(&chain_short, &cost, &before, &stack_before);
        assert_unpayable_reducer_work(
            &work,
            &cost,
            ManaCost::Cost {
                shards: vec![],
                generic: 1,
            },
            121,
            false,
        );
        assert!(work
            .reductions
            .iter()
            .filter(|root| root.funding == ReductionFunding::RequireFundable)
            .all(|root| root.requests <= 121
                && root.entry_clones <= 121
                && root.alternative_clones <= 80));
        supplement_manamorphose_selector(&chain_short, &cost, 0, false);
        cancel_manamorphose(&mut chain_short);
        let (chain, bears) = chain_short.food_chain.unwrap();
        assert_eq!(chain_short.runner.state().objects[&bears].zone, Zone::Exile);
        assert_eq!(
            chain_short.runner.state().players[0]
                .mana_pool
                .units()
                .filter(|unit| unit.source_id == chain)
                .count(),
            3
        );
    }

    #[test]
    fn djinn_manamorphose_failing_generic_suffix_is_rejected_with_bounded_work_homogeneous_n8() {
        let mut payable = homogeneous_djinn_manamorphose(4, 4, 8, false, None);
        let cost = announce_manamorphose(&mut payable, 8);
        finish_payable_manamorphose(&mut payable, 8, &cost);

        let mut short = homogeneous_djinn_manamorphose(4, 4, 7, false, Some(ManaColor::Red));
        let cost = announce_manamorphose(&mut short, 8);
        let before = fingerprint(
            &short.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        let stack_before = short.runner.state().stack.clone();
        begin_hybrid_work("public generic-short homogeneous n8", 225, 0);
        assert!(short.runner.act(GameAction::PassPriority).is_err());
        let work = take_hybrid_work();
        assert_refused_manamorphose(&short, &cost, &before, &stack_before);
        assert_unpayable_reducer_work(
            &work,
            &cost,
            ManaCost::Cost {
                shards: vec![],
                generic: 1,
            },
            225,
            true,
        );
        supplement_manamorphose_selector(&short, &cost, 0, false);
        cancel_manamorphose(&mut short);
    }

    #[test]
    fn djinn_manamorphose_failing_generic_suffix_is_rejected_with_bounded_work_multi_producer_n8() {
        let mut payable = multi_producer_djinn_manamorphose(4, 4, 8, None);
        let cost = announce_manamorphose(&mut payable, 8);
        finish_payable_manamorphose(&mut payable, 8, &cost);

        let mut short = multi_producer_djinn_manamorphose(4, 4, 7, Some(ManaColor::Red));
        let cost = announce_manamorphose(&mut short, 8);
        let before = fingerprint(
            &short.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        let stack_before = short.runner.state().stack.clone();
        begin_hybrid_work("public generic-short multi-producer n8", 225, 0);
        assert!(short.runner.act(GameAction::PassPriority).is_err());
        let work = take_hybrid_work();
        assert_refused_manamorphose(&short, &cost, &before, &stack_before);
        assert_unpayable_reducer_work(
            &work,
            &cost,
            ManaCost::Cost {
                shards: vec![],
                generic: 1,
            },
            225,
            true,
        );
        supplement_manamorphose_selector(&short, &cost, 0, false);
        cancel_manamorphose(&mut short);
    }

    #[test]
    fn djinn_manamorphose_equivalent_hybrid_failures_are_reused_homogeneous_n8() {
        let mut payable = homogeneous_djinn_manamorphose(4, 4, 8, false, None);
        let cost = announce_manamorphose(&mut payable, 8);
        finish_payable_manamorphose(&mut payable, 8, &cost);

        let mut short = homogeneous_djinn_manamorphose(4, 3, 9, false, Some(ManaColor::Red));
        let cost = announce_manamorphose(&mut short, 8);
        let before = fingerprint(
            &short.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        assert_eq!(before.len(), 16);
        let stack_before = short.runner.state().stack.clone();
        begin_hybrid_work("public hybrid-short homogeneous n8", 180, 80);
        assert!(short.runner.act(GameAction::PassPriority).is_err());
        let work = take_hybrid_work();
        assert_refused_manamorphose(&short, &cost, &before, &stack_before);
        assert_unpayable_reducer_work(
            &work,
            &cost,
            ManaCost::Cost {
                shards: vec![ManaCostShard::RedGreen],
                generic: 0,
            },
            180,
            true,
        );
        supplement_manamorphose_selector(&short, &cost, 80, true);
        cancel_manamorphose(&mut short);
    }

    #[test]
    fn djinn_manamorphose_equivalent_hybrid_failures_are_reused_multi_producer_n8() {
        let mut payable = multi_producer_djinn_manamorphose(4, 4, 8, None);
        let cost = announce_manamorphose(&mut payable, 8);
        finish_payable_manamorphose(&mut payable, 8, &cost);

        let mut short = multi_producer_djinn_manamorphose(4, 3, 9, Some(ManaColor::Red));
        let cost = announce_manamorphose(&mut short, 8);
        let before = fingerprint(
            &short.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        assert_eq!(before.len(), 16);
        let stack_before = short.runner.state().stack.clone();
        begin_hybrid_work("public hybrid-short multi-producer n8", 180, 80);
        assert!(short.runner.act(GameAction::PassPriority).is_err());
        let work = take_hybrid_work();
        assert_refused_manamorphose(&short, &cost, &before, &stack_before);
        assert_unpayable_reducer_work(
            &work,
            &cost,
            ManaCost::Cost {
                shards: vec![ManaCostShard::RedGreen],
                generic: 0,
            },
            180,
            true,
        );
        supplement_manamorphose_selector(&short, &cost, 80, true);
        cancel_manamorphose(&mut short);
    }

    const INTERLEAVED_GENERIC_SHORT: [ManaType; 15] = {
        use ManaType::{Colorless as C, Green as G, Red as R};
        [C, C, R, C, R, C, G, G, G, C, G, R, C, R, C]
    };
    const INTERLEAVED_HYBRID_SHORT: [ManaType; 16] = {
        use ManaType::{Colorless as C, Green as G, Red as R};
        [C, C, G, C, C, G, C, C, R, R, C, R, R, C, G, C]
    };

    fn interleaved_generic_payable_order() -> Vec<ManaType> {
        let mut order = INTERLEAVED_GENERIC_SHORT.to_vec();
        order.push(ManaType::Colorless);
        order
    }

    fn interleaved_hybrid_payable_order() -> Vec<ManaType> {
        let mut order = INTERLEAVED_HYBRID_SHORT.to_vec();
        *order.last_mut().unwrap() = ManaType::Green;
        order
    }

    fn assert_payable_manamorphose_selector(fixture: &DjinnManamorphoseFixture, cost: &ManaCost) {
        let state = fixture.runner.state();
        let meta = crate::game::casting::build_spell_meta(state, P0, fixture.spell).unwrap();
        let context = PaymentContext::Spell(&meta);
        let permissions =
            crate::game::static_abilities::build_cost_permission_context(state, P0, None);
        assert!(permissions.mana_spend_permission.is_none() && permissions.life_colors.is_empty());
        let before = fingerprint(&state.players[0].mana_pool.units().collect::<Vec<_>>());
        begin_hybrid_work("independent payable announced-cost selector", 0, 8);
        let (spent, life) = select_mana_payment_with_life_budget(
            &state.players[0].mana_pool,
            cost,
            None,
            Some(&context),
            permissions.mana_spend_permission,
            None,
            permissions.life_colors,
            &[],
            Some(permissions.max_life as usize),
        )
        .expect("the paired publicly announced cost is affordable");
        let work = take_hybrid_work();
        assert!(work.reductions.is_empty());
        assert_eq!(work.selectors.len(), 1);
        let attempt = &work.selectors[0];
        assert_eq!(attempt.cost, *cost);
        assert_eq!(attempt.next_position, 0);
        assert!(attempt.entries > 0 && attempt.alternative_clones > 0);
        assert!(attempt.alternative_clones <= 8);
        assert_eq!(attempt.count_rejections, 0);
        // CR 118.3a + CR 118.10: selection returns sixteen distinct actual
        // units without spending or transferring any unit's provenance.
        assert_eq!(spent.len(), 16);
        assert!(life.is_empty());
        let mut available = before.clone();
        for unit in fingerprint(&spent) {
            let index = available
                .iter()
                .position(|original| *original == unit)
                .unwrap();
            available.remove(index);
        }
        assert_eq!(
            fingerprint(&state.players[0].mana_pool.units().collect::<Vec<_>>()),
            before
        );
    }

    #[test]
    fn djinn_manamorphose_failing_generic_suffix_is_rejected_with_bounded_work_interleaved_n8() {
        let mut payable =
            ordered_multi_producer_djinn_manamorphose(&interleaved_generic_payable_order(), None);
        let cost = announce_manamorphose(&mut payable, 8);
        finish_payable_manamorphose(&mut payable, 8, &cost);

        let mut short = ordered_multi_producer_djinn_manamorphose(
            &INTERLEAVED_GENERIC_SHORT,
            Some(ManaColor::Red),
        );
        let cost = announce_manamorphose(&mut short, 8);
        let before = fingerprint(
            &short.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        assert_eq!(before.len(), 15);
        let stack_before = short.runner.state().stack.clone();
        begin_hybrid_work("public generic-short interleaved n8", 225, 0);
        assert!(short.runner.act(GameAction::PassPriority).is_err());
        let work = take_hybrid_work();
        assert_refused_manamorphose(&short, &cost, &before, &stack_before);
        assert_unpayable_reducer_work(
            &work,
            &cost,
            ManaCost::Cost {
                shards: vec![],
                generic: 1,
            },
            225,
            true,
        );
        cancel_manamorphose(&mut short);
    }

    #[test]
    fn djinn_manamorphose_equivalent_hybrid_failures_are_reused_interleaved_n8() {
        let mut payable =
            ordered_multi_producer_djinn_manamorphose(&interleaved_hybrid_payable_order(), None);
        let cost = announce_manamorphose(&mut payable, 8);
        finish_payable_manamorphose(&mut payable, 8, &cost);

        let mut short = ordered_multi_producer_djinn_manamorphose(
            &INTERLEAVED_HYBRID_SHORT,
            Some(ManaColor::Red),
        );
        let cost = announce_manamorphose(&mut short, 8);
        let before = fingerprint(
            &short.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        assert_eq!(before.len(), 16);
        let stack_before = short.runner.state().stack.clone();
        begin_hybrid_work("public hybrid-short interleaved n8", 180, 80);
        assert!(short.runner.act(GameAction::PassPriority).is_err());
        let work = take_hybrid_work();
        assert_refused_manamorphose(&short, &cost, &before, &stack_before);
        assert_unpayable_reducer_work(
            &work,
            &cost,
            ManaCost::Cost {
                shards: vec![ManaCostShard::RedGreen],
                generic: 0,
            },
            180,
            true,
        );
        cancel_manamorphose(&mut short);
    }

    #[test]
    fn djinn_manamorphose_payable_repeatable_hybrids_have_bounded_work_interleaved_n8() {
        for order in [
            interleaved_generic_payable_order(),
            interleaved_hybrid_payable_order(),
        ] {
            let mut payable = ordered_multi_producer_djinn_manamorphose(&order, None);
            let cost = announce_manamorphose(&mut payable, 8);
            finish_payable_manamorphose(&mut payable, 8, &cost);
            assert!(payable.runner.state().players[0].mana_pool.is_empty());
        }

        let mut order = interleaved_generic_payable_order();
        order.push(ManaType::Colorless);
        let mut pinned = ordered_multi_producer_djinn_manamorphose(&order, None);
        let cost = announce_manamorphose(&mut pinned, 8);
        let before = fingerprint(
            &pinned.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        let pin = before.last().unwrap().pip_id;
        assert_ne!(pin, ManaPipId(0));
        pinned
            .runner
            .act(GameAction::SpendPoolMana { pip_id: pin })
            .unwrap();
        assert_eq!(
            pinned
                .runner
                .state()
                .pending_cast
                .as_ref()
                .unwrap()
                .pinned_pool_units,
            vec![pin]
        );
        finish_payable_manamorphose(&mut pinned, 8, &cost);
        let remainder = fingerprint(
            &pinned.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        // CR 106.4a + CR 118.3a: the exact hinted pip pays; the one excess C
        // keeps its original source, pip, restrictions, qualities and grants.
        assert_eq!(remainder.len(), 1);
        assert_eq!(remainder[0].color, ManaType::Colorless);
        assert_ne!(remainder[0].pip_id, pin);
        assert!(before.contains(&remainder[0]));
    }

    #[test]
    fn djinn_manamorphose_selector_generic_short_interleaved_n8() {
        let mut payable =
            ordered_multi_producer_djinn_manamorphose(&interleaved_generic_payable_order(), None);
        let cost = announce_manamorphose(&mut payable, 8);
        assert_payable_manamorphose_selector(&payable, &cost);
        cancel_manamorphose(&mut payable);

        let mut short = ordered_multi_producer_djinn_manamorphose(
            &INTERLEAVED_GENERIC_SHORT,
            Some(ManaColor::Red),
        );
        let cost = announce_manamorphose(&mut short, 8);
        let before = fingerprint(
            &short.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        let stack_before = short.runner.state().stack.clone();
        // This attempt precedes any failing public PassPriority, so a baseline
        // reducer panic cannot hide the count guard's zero-clone witness.
        supplement_manamorphose_selector(&short, &cost, 0, false);
        assert_refused_manamorphose(&short, &cost, &before, &stack_before);
        cancel_manamorphose(&mut short);
    }

    #[test]
    fn djinn_manamorphose_selector_hybrid_short_interleaved_n8() {
        let mut payable =
            ordered_multi_producer_djinn_manamorphose(&interleaved_hybrid_payable_order(), None);
        let cost = announce_manamorphose(&mut payable, 8);
        assert_payable_manamorphose_selector(&payable, &cost);
        cancel_manamorphose(&mut payable);

        let mut short = ordered_multi_producer_djinn_manamorphose(
            &INTERLEAVED_HYBRID_SHORT,
            Some(ManaColor::Red),
        );
        let cost = announce_manamorphose(&mut short, 8);
        let before = fingerprint(
            &short.runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>(),
        );
        let stack_before = short.runner.state().stack.clone();
        // Supplementary pure selection of the actually announced cost, rather
        // than a claim that a prior public refusal reached the payer.
        supplement_manamorphose_selector(&short, &cost, 80, true);
        assert_refused_manamorphose(&short, &cost, &before, &stack_before);
        cancel_manamorphose(&mut short);
    }

    #[test]
    fn fundable_hybrid_memo_preserves_semantic_prefix_gaps() {
        // SHAPE: no printed card combines {S} with a hybrid symbol (the local
        // AtomicCards mana/activated-cost scan found none). These synthetic
        // combined costs use Manamorphose's {R/G}, Arcum's Astrolabe's {S}, and
        // Judge's Familiar's {W/U}; they supplement the real public regressions.
        let pool = ManaPool::default();
        let shards = [
            ManaCostShard::Snow,
            ManaCostShard::RedGreen,
            ManaCostShard::RedGreen,
        ];
        let order = [1, 2, 0];
        let continuation = PaymentContinuation {
            shards: &shards,
            generic: 0,
            order: &order,
            next_position: 2,
            quality_demand: SourceQualityDemand::from_shards(&shards),
        };
        let early = [None, Some(ManaCostShard::RedGreen), None];
        let late = [None, None, Some(ManaCostShard::RedGreen)];
        let mut memo = HybridResidualMemo::new(&pool, &order);
        assert_eq!(
            memo.key(&pool, continuation, &early, None, None, None),
            memo.key(&pool, continuation, &late, None, None, None)
        );
        let reject = |_: &ManaCost| false;
        let mut memo = Some(memo);
        let expected = ManaCost::Cost {
            shards: vec![ManaCostShard::Snow, ManaCostShard::RedGreen],
            generic: 0,
        };
        assert_eq!(
            reduce_cost_by_pool_from(
                &pool,
                continuation,
                None,
                None,
                None,
                &early,
                flexible_search(&reject),
                &mut memo
            ),
            expected
        );
        assert_eq!(
            reduce_cost_by_pool_from(
                &pool,
                continuation,
                None,
                None,
                None,
                &late,
                flexible_search(&reject),
                &mut memo
            ),
            expected
        );

        let shards = [
            ManaCostShard::RedGreen,
            ManaCostShard::Snow,
            ManaCostShard::RedGreen,
        ];
        let order = [0, 2, 1];
        let continuation = PaymentContinuation {
            shards: &shards,
            order: &order,
            ..continuation
        };
        let early = [Some(ManaCostShard::RedGreen), None, None];
        let late = [None, None, Some(ManaCostShard::RedGreen)];
        let mut memo = HybridResidualMemo::new(&pool, &order);
        assert_ne!(
            memo.key(&pool, continuation, &early, None, None, None),
            memo.key(&pool, continuation, &late, None, None, None)
        );
        let mut memo = Some(memo);
        assert_eq!(
            reduce_cost_by_pool_from(
                &pool,
                continuation,
                None,
                None,
                None,
                &early,
                flexible_search(&reject),
                &mut memo
            ),
            ManaCost::Cost {
                shards: vec![ManaCostShard::RedGreen, ManaCostShard::Snow],
                generic: 0
            }
        );
        assert_eq!(
            reduce_cost_by_pool_from(
                &pool,
                continuation,
                None,
                None,
                None,
                &late,
                flexible_search(&reject),
                &mut memo
            ),
            expected
        );

        let shards = [
            ManaCostShard::Snow,
            ManaCostShard::RedGreen,
            ManaCostShard::WhiteBlue,
            ManaCostShard::RedGreen,
        ];
        let order = [1, 2, 3, 0];
        let continuation = PaymentContinuation {
            shards: &shards,
            order: &order,
            next_position: 3,
            ..continuation
        };
        let mut residual_memo = HybridResidualMemo::new(&pool, &order);
        let hybrid = [None, Some(ManaCostShard::RedGreen), None, None];
        let other = [None, None, Some(ManaCostShard::WhiteBlue), None];
        assert_ne!(
            residual_memo.key(&pool, continuation, &hybrid, None, None, None),
            residual_memo.key(&pool, continuation, &other, None, None, None)
        );
        assert_ne!(
            residual_memo.key(&pool, continuation, &hybrid, None, None, None),
            residual_memo.key(
                &pool,
                PaymentContinuation {
                    quality_demand: SourceQualityDemand::default(),
                    ..continuation
                },
                &hybrid,
                None,
                None,
                None
            )
        );

        let mut failed_states = FailedPaymentStates::default();
        let failed_classes = failed_states
            .classes
            .get_or_insert_with(PaymentClasses::default);
        for classes in [failed_classes, &mut residual_memo.classes] {
            let c = make_unit(ManaType::Colorless).into_shape_and_pip().0;
            let mut other_producer = c.clone();
            other_producer.source_id = ObjectId(987);
            assert_eq!(classes.ordinal(&c), classes.ordinal(&other_producer));
            let mut snow = c.clone();
            snow.supertype = Some(crate::types::mana::ManaSupertype::Snow);
            assert_ne!(classes.ordinal(&c), classes.ordinal(&snow));
            let mut z = c.clone();
            z.source_could_produce_two_or_more_colors = true;
            assert_ne!(classes.ordinal(&c), classes.ordinal(&z));
            let r = make_unit(ManaType::Red).into_shape_and_pip().0;
            let mut restricted = r.clone();
            restricted
                .restrictions
                .push(ManaRestriction::OnlyForActivation);
            assert_ne!(classes.ordinal(&r), classes.ordinal(&restricted));
            restricted
                .restrictions
                .push(ManaRestriction::ConvokePayment);
            let ordered = classes.ordinal(&restricted);
            restricted.restrictions.reverse();
            assert_ne!(ordered, classes.ordinal(&restricted));
            assert_ne!(
                classes.ordinal(&r),
                classes.ordinal(
                    &ManaUnit::convoke_payment(ManaType::Red, ObjectId(1))
                        .into_shape_and_pip()
                        .0
                )
            );
        }
    }

    #[test]
    fn hybrid_residual_memo_preserves_two_brid_slot_policy() {
        // Supplemental typed combined cost: no printed mana/activation cost
        // combines ordinary hybrid and two-brid. The nearest printed pieces
        // are Manamorphose/Toluz and Reaper King. This preserves the existing
        // greedy fallback's readings; its first refusal is not a legality claim.
        let shards = [
            ManaCostShard::RedGreen,
            ManaCostShard::RedGreen,
            ManaCostShard::TwoWhite,
            ManaCostShard::Red,
        ];
        let order = [0, 1, 2, 3];
        let continuation = PaymentContinuation {
            shards: &shards,
            generic: 0,
            order: &order,
            next_position: 2,
            quality_demand: SourceQualityDemand::default(),
        };
        let root_cost = ManaCost::Cost {
            shards: shards.to_vec(),
            generic: 0,
        };
        let first = ManaPool::from_units(
            [ManaType::Red, ManaType::Green, ManaType::Colorless].map(make_unit),
        );
        let second = ManaPool::from_units(
            [ManaType::Green, ManaType::Red, ManaType::Colorless].map(make_unit),
        );
        let context = PaymentContext::Effect;
        let demand = [0; 5];
        let mut shared = HybridResidualMemo::new(&first, &order);
        let first_key = shared.key(
            &first,
            continuation,
            &[None, None],
            Some(&context),
            None,
            Some(&demand),
        );
        let second_key = shared.key(
            &second,
            continuation,
            &[None, None],
            Some(&context),
            None,
            Some(&demand),
        );
        assert!(first_key.pool.ordered.is_some() && second_key.pool.ordered.is_some());
        assert_ne!(first_key, second_key);
        let mut shared = Some(shared);
        let callback_calls = std::cell::Cell::new(0);
        let reject = |_: &ManaCost| {
            callback_calls.set(callback_calls.get() + 1);
            false
        };
        let reduce = |pool: &ManaPool, memo: &mut Option<HybridResidualMemo>| {
            let root = HybridWorkRoot::reducer(&root_cost, ReductionFunding::RequireFundable);
            let result = reduce_cost_by_pool_from(
                pool,
                continuation,
                Some(&context),
                None,
                Some(&demand),
                &[None, None],
                flexible_search(&reject),
                memo,
            );
            root.residual(&result);
            result
        };
        begin_hybrid_work("two-brid reducer shared/fresh policy", 1, 0);
        let first_result = reduce(&first, &mut shared);
        let second_result = reduce(&second, &mut shared);
        assert_eq!(
            first_result,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0
            }
        );
        assert_eq!(second_result, ManaCost::NoCost);
        for (pool, expected) in [(&first, first_result), (&second, second_result)] {
            assert_eq!(
                reduce(pool, &mut Some(HybridResidualMemo::new(pool, &order))),
                expected
            );
        }
        let work = take_hybrid_work();
        assert_eq!(work.reductions.len(), 4);
        assert!(work
            .reductions
            .iter()
            .all(|root| root.requests == 1 && root.entry_clones == 1 && root.reuse == 0));
        assert_eq!(
            callback_calls.get(),
            0,
            "the suffix starts beyond both hybrids"
        );
    }

    #[test]
    fn failed_payment_memo_preserves_two_brid_convoke_slot_policy() {
        // Supplemental helper-domain combined cost, nearest printed primitives:
        // Manamorphose/Toluz, Reaper King and Chief Engineer. No printed card
        // is claimed to have this cost. None is the convoke-eligible context;
        // Effect would reject the stand-ins before a failure key is reached.
        let shards = [
            ManaCostShard::BlueBlack,
            ManaCostShard::TwoWhite,
            ManaCostShard::Red,
        ];
        let order = [0, 1, 2];
        let continuation = PaymentContinuation {
            shards: &shards,
            generic: 0,
            order: &order,
            next_position: 1,
            quality_demand: SourceQualityDemand::default(),
        };
        let convoke = |color| ManaUnit::convoke_payment(color, ObjectId(2));
        let first = ManaPool::from_units(vec![
            make_unit(ManaType::Blue),
            convoke(ManaType::Green),
            convoke(ManaType::Red),
            convoke(ManaType::Colorless),
        ]);
        let second = ManaPool::from_units(vec![
            make_unit(ManaType::Blue),
            convoke(ManaType::Red),
            convoke(ManaType::Green),
            convoke(ManaType::Colorless),
        ]);
        let life_colors = crate::types::mana::LifePaymentColors::EMPTY;
        let mut shared = FailedPaymentStates::default();
        let first_key = shared.key(
            continuation,
            &first,
            (ManaType::Blue, ManaType::Black),
            &[],
            0,
            &[],
            Some(0),
            None,
            None,
            life_colors,
        );
        let second_key = shared.key(
            continuation,
            &second,
            (ManaType::Blue, ManaType::Black),
            &[],
            0,
            &[],
            Some(0),
            None,
            None,
            life_colors,
        );
        assert!(first_key.pool.ordered.is_some() && second_key.pool.ordered.is_some());
        assert_ne!(first_key, second_key);
        let pay = |pool: &ManaPool, failed: &mut FailedPaymentStates| {
            let _root = HybridWorkRoot::payment("two-brid shared/fresh", continuation);
            let mut remaining = pool.clone();
            let result = continuation.pay_hybrid_and_suffix(
                &mut remaining,
                (ManaType::Blue, ManaType::Black),
                None,
                None,
                None,
                None,
                life_colors,
                &[],
                0,
                &[],
                Some(0),
                failed,
            );
            (result, fingerprint(&remaining.units().collect::<Vec<_>>()))
        };
        begin_hybrid_work("two-brid payer shared/fresh policy", 0, 2);
        let (first_result, first_remaining) = pay(&first, &mut shared);
        assert_eq!(
            first_result,
            Err(PaymentError::InsufficientMana),
            "legacy greedy policy precondition, not a universal legality result"
        );
        assert_eq!(
            first_remaining,
            fingerprint(&first.units().collect::<Vec<_>>())
        );
        assert!(!shared.failed.is_empty());
        let (second_result, second_remaining) = pay(&second, &mut shared);
        let (spent, life) = second_result
            .as_ref()
            .expect("the other slot policy completes the payment");
        assert_eq!(spent.len(), 4);
        assert!(life.is_empty() && second_remaining.is_empty());
        assert!(spent
            .iter()
            .any(|unit| unit.color == ManaType::Red && unit.is_convoke_payment()));
        for (pool, expected, remaining) in [
            (&first, &first_result, &first_remaining),
            (&second, &second_result, &second_remaining),
        ] {
            let (fresh, fresh_remaining) = pay(pool, &mut FailedPaymentStates::default());
            assert_eq!(&fresh, expected);
            assert_eq!(&fresh_remaining, remaining);
            if let (Ok((fresh, _)), Ok((shared, _))) = (&fresh, expected) {
                assert_eq!(fingerprint(fresh), fingerprint(shared));
            }
        }
        let work = take_hybrid_work();
        assert_eq!(work.selectors.len(), 4);
        assert!(work.selectors.iter().all(|attempt| attempt.entries == 1
            && attempt.count_rejections == 0
            && attempt.failed_key_hits == 0
            && attempt.alternative_clones > 0));
    }

    #[test]
    fn hybrid_residual_memo_preserves_hard_demand_convoke_slot_policy() {
        // Typed helper-domain mixture. Chief Engineer supplies the nearest
        // printed convoke primitive, not a claim that this is floated mana.
        // Production hard demand uses Activation, which rejects convoke.
        let shards = [ManaCostShard::RedGreen, ManaCostShard::Red];
        let order = [0, 1];
        let continuation = PaymentContinuation {
            shards: &shards,
            generic: 1,
            order: &order,
            next_position: 1,
            quality_demand: SourceQualityDemand::default(),
        };
        let root_cost = ManaCost::Cost {
            shards: shards.to_vec(),
            generic: 1,
        };
        let real = make_unit(ManaType::Red);
        let convoke = ManaUnit::convoke_payment(ManaType::Red, ObjectId(2));
        let first = ManaPool::from_units(vec![convoke.clone(), real.clone()]);
        let second = ManaPool::from_units(vec![real.clone(), convoke.clone()]);
        let demand = [0, 0, 0, 1, 0];
        let mut shared = HybridResidualMemo::new(&first, &order);
        assert_ne!(
            shared.classes.ordinal(&real.into_shape_and_pip().0),
            shared.classes.ordinal(&convoke.into_shape_and_pip().0)
        );
        let first_key = shared.key(&first, continuation, &[None], None, None, Some(&demand));
        let second_key = shared.key(&second, continuation, &[None], None, None, Some(&demand));
        assert!(first_key.pool.ordered.is_some() && second_key.pool.ordered.is_some());
        assert_ne!(first_key, second_key);
        let mut shared = Some(shared);
        let reject = |_: &ManaCost| false;
        let reduce = |pool: &ManaPool,
                      demand: Option<&ColorDemand>,
                      memo: &mut Option<HybridResidualMemo>| {
            let root = HybridWorkRoot::reducer(&root_cost, ReductionFunding::RequireFundable);
            let result = reduce_cost_by_pool_from(
                pool,
                continuation,
                None,
                None,
                demand,
                &[None],
                flexible_search(&reject),
                memo,
            );
            root.residual(&result);
            result
        };
        begin_hybrid_work("hard-demand mixed convoke shared/fresh", 1, 0);
        let first_result = reduce(&first, Some(&demand), &mut shared);
        let second_result = reduce(&second, Some(&demand), &mut shared);
        assert_eq!(
            first_result,
            ManaCost::Cost {
                shards: vec![],
                generic: 1
            }
        );
        assert_eq!(second_result, ManaCost::NoCost);
        for (pool, expected) in [(&first, first_result), (&second, second_result)] {
            assert_eq!(
                reduce(
                    pool,
                    Some(&demand),
                    &mut Some(HybridResidualMemo::new(pool, &order))
                ),
                expected
            );
        }
        // Changing the immutable hard demand gets its own cache. Without it,
        // both orders are equivalent and the second call must really hit.
        let mut no_demand = HybridResidualMemo::new(&first, &order);
        let first_key = no_demand.key(&first, continuation, &[None], None, None, None);
        let second_key = no_demand.key(&second, continuation, &[None], None, None, None);
        assert!(first_key.pool.ordered.is_none());
        assert_eq!(first_key, second_key);
        let mut no_demand = Some(no_demand);
        assert_eq!(reduce(&first, None, &mut no_demand), ManaCost::NoCost);
        assert_eq!(reduce(&second, None, &mut no_demand), ManaCost::NoCost);
        let work = take_hybrid_work();
        assert_eq!(work.reductions.len(), 6);
        assert!(work.reductions[..5]
            .iter()
            .all(|root| root.requests == 1 && root.entry_clones == 1));
        assert_eq!(work.reductions[5].requests, 1);
        assert_eq!(work.reductions[5].entry_clones, 0);
        assert_eq!(work.reductions[5].reuse, 1);
    }

    #[test]
    fn payment_memos_merge_admitted_mixed_classes_and_preserve_pins() {
        // Typed helper-domain pools for a repeated printed Manamorphose cost.
        // Snow/Z and Food Chain restrictions remain properties of actual units.
        // Convoke uses Chief Engineer's neighboring primitive; this fixture
        // makes no new printed ability or public convoke-path support claim.
        let fixture = homogeneous_djinn_manamorphose(1, 0, 1, false, None);
        let meta =
            crate::game::casting::build_spell_meta(fixture.runner.state(), P0, fixture.spell)
                .unwrap();
        let context = PaymentContext::Spell(&meta);
        assert_eq!(
            fixture.runner.state().objects[&fixture.spell].mana_cost,
            crate::types::mana::parse_mtgjson_mana_cost("{1}{R/G}")
        );
        let mut units = vec![
            ManaUnit {
                source_id: ObjectId(101),
                pip_id: ManaPipId(1),
                ..make_unit(ManaType::Red)
            },
            ManaUnit {
                source_id: ObjectId(102),
                pip_id: ManaPipId(2),
                supertype: Some(crate::types::mana::ManaSupertype::Snow),
                ..make_unit(ManaType::Red)
            },
            ManaUnit {
                source_id: ObjectId(103),
                pip_id: ManaPipId(3),
                source_could_produce_two_or_more_colors: true,
                ..make_unit(ManaType::Red)
            },
            ManaUnit {
                source_id: ObjectId(104),
                pip_id: ManaPipId(4),
                restrictions: vec![ManaRestriction::OnlyForSpell],
                ..make_unit(ManaType::Red)
            },
            ManaUnit::convoke_payment(ManaType::Red, ObjectId(105)),
            ManaUnit {
                source_id: ObjectId(106),
                pip_id: ManaPipId(6),
                restrictions: vec![ManaRestriction::OnlyForSpellType("Creature".to_string())],
                ..make_unit(ManaType::Red)
            },
        ];
        units.extend((10..17).map(|pip| ManaUnit {
            source_id: ObjectId(100 + pip),
            pip_id: ManaPipId(pip),
            ..make_unit(ManaType::Colorless)
        }));
        for unit in &units {
            assert_eq!(
                spell_permits_unit(Some(&context), &unit.clone().into_shape_and_pip().0),
                unit.pip_id != ManaPipId(6)
            );
        }
        let first = ManaPool::from_units(units.clone());
        let second = ManaPool::from_units(units.iter().rev().cloned());
        let shards = vec![ManaCostShard::RedGreen; 6];
        let order: Vec<_> = (0..shards.len()).collect();
        let cost = ManaCost::Cost {
            shards: shards.clone(),
            generic: 6,
        };
        let continuation = PaymentContinuation {
            shards: &shards,
            generic: 6,
            order: &order,
            next_position: 1,
            quality_demand: SourceQualityDemand::default(),
        };
        let life_colors = crate::types::mana::LifePaymentColors::EMPTY;
        assert_eq!(
            first.count_where(|unit| spell_permits_unit(Some(&context), unit)),
            12
        );
        assert_eq!(continuation.minimum_mana_units(None, life_colors, 0), 12);
        let payer_key = |states: &mut FailedPaymentStates,
                         pool: &ManaPool,
                         continuation: PaymentContinuation<'_>,
                         pins: &[ManaPipId],
                         cursor,
                         preferences: &[(ManaType, ManaType, ManaType)],
                         budget| {
            states.key(
                continuation,
                pool,
                (ManaType::Red, ManaType::Green),
                pins,
                cursor,
                preferences,
                budget,
                Some(&context),
                None,
                life_colors,
            )
        };
        let mut failed = FailedPaymentStates::default();
        let first_key = payer_key(&mut failed, &first, continuation, &[], 0, &[], Some(0));
        let second_key = payer_key(&mut failed, &second, continuation, &[], 0, &[], Some(0));
        assert!(first_key.pool.ordered.is_none());
        assert_eq!(first_key, second_key);
        let mut more_units = units.clone();
        more_units.push(make_unit(ManaType::Colorless));
        assert_ne!(
            first_key,
            payer_key(
                &mut failed,
                &ManaPool::from_units(more_units),
                continuation,
                &[],
                0,
                &[],
                Some(0)
            )
        );
        let mut changed_restriction = units.clone();
        changed_restriction[5].restrictions.clear();
        assert_ne!(
            first_key,
            payer_key(
                &mut failed,
                &ManaPool::from_units(changed_restriction),
                continuation,
                &[],
                0,
                &[],
                Some(0)
            )
        );
        for quality_demand in [
            SourceQualityDemand {
                snow: 1,
                multicolor: 0,
            },
            SourceQualityDemand {
                snow: 0,
                multicolor: 1,
            },
        ] {
            let key = payer_key(
                &mut failed,
                &first,
                PaymentContinuation {
                    quality_demand,
                    ..continuation
                },
                &[],
                0,
                &[],
                Some(0),
            );
            assert!(key.pool.ordered.is_some());
            assert_ne!(first_key, key);
        }
        assert_ne!(
            first_key,
            payer_key(&mut failed, &first, continuation, &[], 1, &[], Some(0))
        );
        assert_ne!(
            first_key,
            payer_key(&mut failed, &first, continuation, &[], 0, &[], None)
        );
        assert_ne!(
            first_key,
            payer_key(
                &mut failed,
                &first,
                continuation,
                &[],
                0,
                &[(ManaType::Red, ManaType::Green, ManaType::Red)],
                Some(0)
            )
        );
        assert_ne!(
            payer_key(
                &mut failed,
                &first,
                continuation,
                &[ManaPipId(3)],
                0,
                &[],
                Some(0)
            ),
            payer_key(
                &mut failed,
                &first,
                continuation,
                &[ManaPipId(4)],
                0,
                &[],
                Some(0)
            )
        );

        let pay = |pool: &ManaPool, failed: &mut FailedPaymentStates| {
            let _root = HybridWorkRoot::payment("admitted mixed-class shared/fresh", continuation);
            let mut remaining = pool.clone();
            let result = continuation.pay_hybrid_and_suffix(
                &mut remaining,
                (ManaType::Red, ManaType::Green),
                None,
                Some(&context),
                None,
                None,
                life_colors,
                &[],
                0,
                &[],
                Some(0),
                failed,
            );
            assert_eq!(
                fingerprint(&remaining.units().collect::<Vec<_>>()),
                fingerprint(&pool.units().collect::<Vec<_>>())
            );
            result
        };
        begin_hybrid_work("admitted mixed-class failed-key reuse", 0, 12);
        assert_eq!(
            pay(&first, &mut failed),
            Err(PaymentError::InsufficientMana)
        );
        assert!(failed.failed.contains(&first_key));
        assert_eq!(
            pay(&second, &mut failed),
            Err(PaymentError::InsufficientMana)
        );
        assert_eq!(
            pay(&second, &mut FailedPaymentStates::default()),
            Err(PaymentError::InsufficientMana)
        );
        let work = take_hybrid_work();
        assert_eq!(work.selectors.len(), 3);
        assert!(work.selectors[0].entries > 0 && work.selectors[0].alternative_clones > 0);
        assert!(work
            .selectors
            .iter()
            .all(|attempt| attempt.count_rejections == 0));
        assert_eq!(work.selectors[1].entries, 1);
        assert_eq!(work.selectors[1].alternative_clones, 0);
        assert_eq!(work.selectors[1].failed_key_hits, 1);

        let reduction = PaymentContinuation {
            next_position: 0,
            ..continuation
        };
        let mut residuals = HybridResidualMemo::new(&first, &order);
        let residual_key = residuals.key(&first, reduction, &[], Some(&context), None, None);
        assert!(residual_key.pool.ordered.is_none());
        assert_eq!(
            residual_key,
            residuals.key(&second, reduction, &[], Some(&context), None, None)
        );
        let mut residuals = Some(residuals);
        let reject = |_: &ManaCost| false;
        let reduce = |pool: &ManaPool, memo: &mut Option<HybridResidualMemo>| {
            let root = HybridWorkRoot::reducer(&cost, ReductionFunding::RequireFundable);
            let result = reduce_cost_by_pool_from(
                pool,
                reduction,
                Some(&context),
                None,
                None,
                &[],
                flexible_search(&reject),
                memo,
            );
            root.residual(&result);
            result
        };
        begin_hybrid_work("admitted mixed-class exact residual reuse", 128, 0);
        let expected = ManaCost::Cost {
            shards: vec![ManaCostShard::RedGreen],
            generic: 0,
        };
        assert_eq!(reduce(&first, &mut residuals), expected);
        assert_eq!(reduce(&second, &mut residuals), expected);
        assert_eq!(
            reduce(&second, &mut Some(HybridResidualMemo::new(&second, &order))),
            expected
        );
        let work = take_hybrid_work();
        assert_eq!(work.reductions.len(), 3);
        assert!(work.reductions[0].alternative_entries > 0);
        assert_eq!(work.reductions[1].requests, 1);
        assert_eq!(work.reductions[1].entry_clones, 0);
        assert_eq!(work.reductions[1].reuse, 1);

        // CR 106.6 + CR 118.3a: one more eligible R repairs the colored
        // shortage; success returns only original units with full provenance.
        let mut affordable_units = units.clone();
        affordable_units.push(rich_unit(ManaType::Red, 107, 7));
        let original = fingerprint(&affordable_units);
        let mut affordable = ManaPool::from_units(affordable_units);
        let (spent, life) = pay_cost_with_demand_and_choices(
            &mut affordable,
            &cost,
            None,
            Some(&context),
            None,
            None,
            life_colors,
            &[ManaPipId(7)],
        )
        .unwrap();
        assert_eq!(spent.len(), 12);
        assert!(life.is_empty());
        assert!(spent.iter().any(|unit| unit.pip_id == ManaPipId(7)));
        assert!(!spent.iter().any(|unit| unit.pip_id == ManaPipId(6)));
        let mut accounted = fingerprint(&spent);
        accounted.extend(fingerprint(&affordable.units().collect::<Vec<_>>()));
        assert_eq!(accounted.len(), original.len());
        for unit in original {
            let index = accounted.iter().position(|actual| *actual == unit).unwrap();
            accounted.remove(index);
        }
        assert!(accounted.is_empty());

        // Explicit helper pin zero must remain Some(0), unlike an absent pin.
        let zero = ManaPool::from_units([make_unit(ManaType::Red)]);
        let stamped = ManaPool::from_units([ManaUnit {
            pip_id: ManaPipId(99),
            ..make_unit(ManaType::Red)
        }]);
        let unpinned = payer_key(&mut failed, &zero, continuation, &[], 0, &[], Some(0));
        assert_eq!(
            unpinned,
            payer_key(&mut failed, &stamped, continuation, &[], 0, &[], Some(0))
        );
        let pinned_zero = payer_key(
            &mut failed,
            &zero,
            continuation,
            &[ManaPipId(0)],
            0,
            &[],
            Some(0),
        );
        assert_eq!(pinned_zero.pool.pinned.len(), 1);
        assert_eq!(pinned_zero.pool.pinned[0].1, ManaPipId(0));
        assert_ne!(unpinned, pinned_zero);
        let sensitive = PaymentContinuation {
            quality_demand: SourceQualityDemand {
                snow: 1,
                multicolor: 0,
            },
            ..continuation
        };
        let absent = payer_key(&mut failed, &zero, sensitive, &[], 0, &[], Some(0));
        let present = payer_key(
            &mut failed,
            &zero,
            sensitive,
            &[ManaPipId(0)],
            0,
            &[],
            Some(0),
        );
        assert_eq!(absent.pool.ordered.as_ref().unwrap()[0].1, None);
        assert_eq!(
            present.pool.ordered.as_ref().unwrap()[0].1,
            Some(ManaPipId(0))
        );
        assert_ne!(absent, present);
        let duplicate_zero =
            ManaPool::from_units([make_unit(ManaType::Red), make_unit(ManaType::Red)]);
        let duplicate_key = payer_key(
            &mut failed,
            &duplicate_zero,
            continuation,
            &[ManaPipId(0), ManaPipId(0)],
            0,
            &[],
            Some(0),
        );
        assert_eq!(
            duplicate_key.pool.pinned.len(),
            2,
            "each actual matching unit remains in the pin inventory"
        );
        assert_eq!(duplicate_key.pool.pinned[0], duplicate_key.pool.pinned[1]);
        assert_ne!(pinned_zero, duplicate_key);
    }

    #[test]
    fn payment_pool_order_guards_follow_typed_continuations() {
        // SHAPE supplements the actual shared-cache results above. Typed
        // combinations do not claim a printed card: nearest primitives are
        // Manamorphose, Astrolabe, Experiment Five, Reaper King and Soul Burn.
        let pool = ManaPool::from_units([
            make_unit(ManaType::Red),
            ManaUnit::convoke_payment(ManaType::Red, ObjectId(2)),
        ]);
        let life_colors = crate::types::mana::LifePaymentColors::EMPTY;
        for (shard, admitted) in [
            (ManaCostShard::Red, true),
            (ManaCostShard::RedGreen, true),
            (ManaCostShard::ColorlessRed, true),
            (ManaCostShard::PhyrexianRed, true),
            (ManaCostShard::PhyrexianRedGreen, true),
            (ManaCostShard::X, true),
            (ManaCostShard::Snow, false),
            (ManaCostShard::TwoOrMoreColorSource, false),
            (ManaCostShard::TwoBlack, false),
        ] {
            let shards = [shard];
            let order = [0];
            let continuation = PaymentContinuation {
                shards: &shards,
                generic: 0,
                order: &order,
                next_position: 0,
                quality_demand: SourceQualityDemand::default(),
            };
            let mut failed = FailedPaymentStates::default();
            let key = failed.key(
                continuation,
                &pool,
                (ManaType::Red, ManaType::Green),
                &[],
                0,
                &[],
                Some(0),
                None,
                None,
                life_colors,
            );
            assert_eq!(key.pool.ordered.is_none(), admitted, "{shard:?}");
            let mut memo = HybridResidualMemo::new(&pool, &order);
            assert_eq!(
                memo.key(&pool, continuation, &[], None, None, None)
                    .pool
                    .ordered
                    .is_none(),
                admitted,
                "{shard:?}"
            );
            if shard == ManaCostShard::TwoBlack {
                let mut colors = life_colors;
                colors.insert(ManaColor::Black);
                assert!(matches!(
                    effective_shard_requirement(shard_to_mana_type(shard), colors),
                    ShardRequirement::TwoGenericHybridPhyrexian(ManaType::Black)
                ));
                assert!(failed
                    .key(
                        continuation,
                        &pool,
                        (ManaType::Red, ManaType::Green),
                        &[],
                        0,
                        &[],
                        Some(0),
                        None,
                        None,
                        colors
                    )
                    .pool
                    .ordered
                    .is_some());
            }
        }

        let shards = [ManaCostShard::RedGreen, ManaCostShard::Red];
        let order = [0, 1];
        let continuation = PaymentContinuation {
            shards: &shards,
            generic: 1,
            order: &order,
            next_position: 1,
            quality_demand: SourceQualityDemand::default(),
        };
        for permission in [
            ManaSpendPermission::AnyColor,
            ManaSpendPermission::AnyTypeOrColor,
        ] {
            let mut failed = FailedPaymentStates::default();
            assert!(failed
                .key(
                    continuation,
                    &pool,
                    (ManaType::Red, ManaType::Green),
                    &[],
                    0,
                    &[],
                    Some(0),
                    None,
                    Some(permission.into()),
                    life_colors
                )
                .pool
                .ordered
                .is_some());
            let mut memo = HybridResidualMemo::new(&pool, &order);
            assert!(memo
                .key(
                    &pool,
                    continuation,
                    &[None],
                    None,
                    Some(permission.into()),
                    None
                )
                .pool
                .ordered
                .is_some());
        }
        let mut restricted = spell_meta(false);
        restricted.spend_only_on_x_colors = Some(vec![ManaColor::Red, ManaColor::Black]);
        restricted.spend_only_on_x_generic_count = 2;
        let context = PaymentContext::Spell(&restricted);
        let mut failed = FailedPaymentStates::default();
        assert!(failed
            .key(
                continuation,
                &pool,
                (ManaType::Red, ManaType::Green),
                &[],
                0,
                &[],
                Some(0),
                Some(&context),
                None,
                life_colors
            )
            .pool
            .ordered
            .is_some());
        let mut memo = HybridResidualMemo::new(&pool, &order);
        assert!(memo
            .key(&pool, continuation, &[None], Some(&context), None, None)
            .pool
            .ordered
            .is_some());
        let no_generic = PaymentContinuation {
            generic: 0,
            ..continuation
        };
        assert!(FailedPaymentStates::default()
            .key(
                no_generic,
                &pool,
                (ManaType::Red, ManaType::Green),
                &[],
                0,
                &[],
                Some(0),
                Some(&context),
                None,
                life_colors
            )
            .pool
            .ordered
            .is_none());

        let demand = [0, 0, 0, 1, 0];
        assert!(continuation.has_mixed_demanded_color(&pool, None, Some(&demand)));
        assert!(!no_generic.has_mixed_demanded_color(&pool, None, Some(&demand)));
        assert!(!continuation.has_mixed_demanded_color(&pool, None, Some(&[0; 5])));
        let other_shards = [ManaCostShard::RedGreen, ManaCostShard::Blue];
        assert!(!PaymentContinuation {
            shards: &other_shards,
            ..continuation
        }
        .has_mixed_demanded_color(&pool, None, Some(&demand)));
        let real_only = ManaPool::from_units([make_unit(ManaType::Red), make_unit(ManaType::Red)]);
        assert!(!continuation.has_mixed_demanded_color(&real_only, None, Some(&demand)));
        let reversed = ManaPool::from_units(pool.units().collect::<Vec<_>>().into_iter().rev());
        let activation = PaymentContext::Activation {
            source_types: &[],
            source_subtypes: &[],
            ability_tag: None,
            granted_mana_spending: None,
            mana_color_constraint: crate::types::mana::ActivationManaColorConstraint::Unrestricted,
        };
        let reject = |_: &ManaCost| false;
        for context in [PaymentContext::Effect, activation] {
            assert!(!continuation.has_mixed_demanded_color(&pool, Some(&context), Some(&demand)));
            assert_eq!(
                pool.count_where(
                    |unit| unit.is_convoke_payment() && spell_permits_unit(Some(&context), unit)
                ),
                0
            );
            let mut memo = Some(HybridResidualMemo::new(&pool, &order));
            for pool in [&pool, &reversed] {
                assert_eq!(
                    reduce_cost_by_pool_from(
                        pool,
                        continuation,
                        Some(&context),
                        None,
                        Some(&demand),
                        &[None],
                        flexible_search(&reject),
                        &mut memo
                    ),
                    ManaCost::Cost {
                        shards: vec![],
                        generic: 1
                    }
                );
            }
        }
    }

    #[test]
    fn payment_pool_counts_ignore_later_class_interning() {
        // Defensive lazy-key invariant, not a claim that normal hybrid-short
        // production seeds from C alone. Each dictionary is append-only and
        // each cache keeps one immutable continuation/context/pin authority.
        for tail in [ManaCostShard::RedGreen, ManaCostShard::TwoWhite] {
            let shards = [ManaCostShard::RedGreen, tail];
            let order = [0, 1];
            let continuation = PaymentContinuation {
                shards: &shards,
                generic: 0,
                order: &order,
                next_position: 1,
                quality_demand: SourceQualityDemand::default(),
            };
            let c = |pip| ManaUnit {
                pip_id: ManaPipId(pip),
                ..make_unit(ManaType::Colorless)
            };
            let pool = ManaPool::from_units([c(1), c(2)]);
            let parent = ManaPool::from_units([
                c(1),
                c(2),
                make_unit(ManaType::Red),
                make_unit(ManaType::Green),
            ]);
            let smaller = ManaPool::from_units([c(1)]);
            let life_colors = crate::types::mana::LifePaymentColors::EMPTY;
            let mut failed = FailedPaymentStates::default();
            let key = |states: &mut FailedPaymentStates, pool: &ManaPool, pins: &[ManaPipId]| {
                states.key(
                    continuation,
                    pool,
                    (ManaType::Red, ManaType::Green),
                    pins,
                    0,
                    &[],
                    Some(0),
                    None,
                    None,
                    life_colors,
                )
            };
            let before = key(&mut failed, &pool, &[ManaPipId(1)]);
            assert_eq!(before.pool.counts, vec![(0, 2)]);
            assert_eq!(before.pool.pinned, vec![(0, ManaPipId(1))]);
            assert_eq!(
                before.pool.ordered.is_some(),
                tail == ManaCostShard::TwoWhite
            );
            let stored = key(&mut failed, &pool, &[ManaPipId(1)]);
            failed.failed.insert(stored);
            let _ = key(&mut failed, &parent, &[ManaPipId(1)]);
            let after = key(&mut failed, &pool, &[ManaPipId(1)]);
            assert_eq!(after.pool.counts, vec![(0, 2)]);
            assert_eq!(before, after);
            assert!(failed.failed.contains(&after));
            assert_ne!(after, key(&mut failed, &smaller, &[ManaPipId(1)]));
            assert_ne!(after, key(&mut failed, &pool, &[ManaPipId(2)]));

            let mut memo = HybridResidualMemo::new(&pool, &order);
            let before = memo.key(&pool, continuation, &[None], None, None, None);
            assert_eq!(before.pool.counts, vec![(0, 2)]);
            assert_eq!(
                before.pool.ordered.is_some(),
                tail == ManaCostShard::TwoWhite
            );
            let stored = memo.key(&pool, continuation, &[None], None, None, None);
            let sentinel = ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            };
            memo.results.insert(stored, sentinel.clone());
            let _ = memo.key(&parent, continuation, &[None], None, None, None);
            let after = memo.key(&pool, continuation, &[None], None, None, None);
            assert_eq!(after.pool.counts, vec![(0, 2)]);
            assert_eq!(before, after);
            assert_eq!(memo.results.get(&after), Some(&sentinel));
            assert_ne!(
                after,
                memo.key(&smaller, continuation, &[None], None, None, None)
            );
        }
    }

    #[test]
    fn exact_removal_is_atomic_when_a_recorded_pip_is_missing() {
        let present = rich_unit(ManaType::Blue, 1, 1);
        let missing = rich_unit(ManaType::Green, 2, 2);
        let mut pool = ManaPool::from_units(vec![present.clone()]);
        let before = fingerprint(&pool.units().collect::<Vec<_>>());

        assert_eq!(
            remove_exact_mana_units(&mut pool, &[present, missing]),
            Err(ExactManaRemovalError::MissingPip(ManaPipId(2)))
        );
        assert_eq!(fingerprint(&pool.units().collect::<Vec<_>>()), before);
    }

    fn make_two_or_more_color_source_unit(color: ManaType) -> ManaUnit {
        ManaUnit {
            source_could_produce_two_or_more_colors: true,
            ..make_unit(color)
        }
    }

    fn make_snow_unit(color: ManaType) -> ManaUnit {
        ManaUnit {
            supertype: Some(crate::types::mana::ManaSupertype::Snow),
            ..make_unit(color)
        }
    }

    fn spell_meta(cant_spend_mana: bool) -> SpellMeta {
        SpellMeta {
            cant_spend_mana,
            ..Default::default()
        }
    }

    #[test]
    fn hybrid_suffix_keeps_restrictions_pins_and_explicit_life_choices() {
        // CR 106.6 + CR 107.4e + CR 601.2h: Toluz's printed mixed-hybrid
        // cost has a complete W/U/U payment. The other rows supplement that
        // cost with Tamiyo, Compleated Sage's hybrid-Phyrexian primitive;
        // no printing is claimed to have those complete combined costs.
        for (text, choice, expected_life) in [
            ("{W/U}{U}{U/B}", None, 0),
            ("{W/U}{U}{U/B/P}", Some(ShardChoice::PayMana), 0),
            ("{W/U}{U}{U/B/P}", Some(ShardChoice::PayLife), 1),
            ("{W/U}{U}{U/B/P}", None, 1),
            ("{W/U/P}{U}{U/B}", Some(ShardChoice::PayMana), 0),
            ("{W/U/P}{U}{U/B}", Some(ShardChoice::PayLife), 1),
            ("{W/U/P}{U}{U/B}", None, 0),
        ] {
            let cost = crate::types::mana::parse_mtgjson_mana_cost(text);
            let units = [
                (ManaType::White, 1),
                (ManaType::Blue, 2),
                (ManaType::Blue, 3),
                (ManaType::White, 4),
                (ManaType::White, 5),
            ]
            .map(|(color, pip)| ManaUnit {
                pip_id: ManaPipId(pip),
                restrictions: if pip >= 4 {
                    vec![ManaRestriction::OnlyForActivation]
                } else {
                    Vec::new()
                },
                ..make_unit(color)
            });
            let context = PaymentContext::Effect;
            let mut pool = ManaPool::from_units(units);
            let original = pool.clone();
            let choices = choice.map(|choice| vec![choice]);
            let pins: &[ManaPipId] = if text == "{W/U}{U}{U/B}" || text.starts_with("{W/U/P}") {
                &[ManaPipId(3)]
            } else {
                &[]
            };
            let (spent, life) = pay_cost_with_demand_and_choices(
                &mut pool,
                &cost,
                None,
                Some(&context),
                None,
                choices.as_deref(),
                crate::types::mana::LifePaymentColors::EMPTY,
                pins,
            )
            .unwrap();
            assert_eq!(life.len(), expected_life, "{text} {choice:?}");
            assert_eq!(spent.len(), 3 - expected_life);
            assert!(spent.iter().any(|unit| unit.pip_id == ManaPipId(3)));
            assert!(spent.iter().all(|unit| unit.restrictions.is_empty()));
            assert_eq!(pool.total(), 2 + expected_life);
            assert_eq!(
                pool.units()
                    .filter(|unit| unit.pip_id == ManaPipId(4) || unit.pip_id == ManaPipId(5))
                    .count(),
                2
            );
            if text == "{W/U}{U}{U/B}" {
                let mut colors = crate::types::mana::LifePaymentColors::EMPTY;
                colors.insert(ManaColor::Black);
                assert!(can_pay_for_spell(
                    &original,
                    &cost,
                    Some(&context),
                    crate::types::mana::CostPermissionContext {
                        max_life: 0,
                        life_colors: colors,
                        ..Default::default()
                    },
                ));
            }
            if text.contains("/P}") {
                let preview_pool = ManaPool::from_units([
                    make_unit(ManaType::White),
                    make_unit(ManaType::Blue),
                    make_unit(ManaType::Blue),
                ]);
                let preview = compute_phyrexian_shards(
                    &preview_pool,
                    &cost,
                    Some(&context),
                    crate::types::mana::CostPermissionContext {
                        max_life: 0,
                        ..Default::default()
                    },
                );
                assert_eq!(preview.len(), 1);
                assert!(matches!(
                    preview[0].options,
                    crate::types::game_state::ShardOptions::ManaOnly
                ));
            }
        }

        // Supplemental helper-domain costs, not printed combined cards. Toluz's
        // printed {W/U}{U}{U/B} and Ulalek's {C/W}{C/U}{C/B}{C/R}{C/G}
        // supply the prefixes. Porcelain Legionnaire says "({W/P} can be paid
        // with either {W} or 2 life.)\nFirst strike" and supplies the suffix.
        // Toluz says "When Toluz enters, it connives. (Draw a card, then discard
        // a card. If you discarded a nonland card, put a +1/+1 counter on this
        // creature.)\nWhenever you discard one or more cards, exile them from
        // your graveyard.\nWhen Toluz dies, put the cards exiled with it into
        // their owner's hand." Ulalek's full Oracle is quoted in its test below.
        // CR 107.4e + CR 107.4f + CR 118.3 + CR 118.10 + CR 601.2h:
        // a complete prefix exhausts these original units, leaving life only.
        for (text, colors, raw_index) in [
            (
                "{W/U}{U}{U/B}{W/P}",
                vec![ManaType::White, ManaType::Blue, ManaType::Blue],
                3,
            ),
            (
                "{C/W}{C/U}{C/B}{C/R}{C/G}{W/P}",
                vec![
                    ManaType::White,
                    ManaType::Blue,
                    ManaType::Black,
                    ManaType::Red,
                    ManaType::Colorless,
                ],
                5,
            ),
        ] {
            let cost = crate::types::mana::parse_mtgjson_mana_cost(text);
            let units = colors
                .iter()
                .enumerate()
                .map(|(i, &color)| ManaUnit {
                    restrictions: Vec::new(),
                    ..rich_unit(color, 100 + i as u64, 200 + i as u64)
                })
                .collect::<Vec<_>>();
            let pool = ManaPool::from_units(units.clone());
            let original = fingerprint(&pool.units().collect::<Vec<_>>());
            let context = PaymentContext::Effect;
            let permissions = crate::types::mana::CostPermissionContext {
                max_life: 1,
                ..Default::default()
            };
            let preview = compute_phyrexian_shards(&pool, &cost, Some(&context), permissions);
            assert_eq!(
                preview,
                vec![crate::types::game_state::PhyrexianShard {
                    shard_index: raw_index,
                    color: ManaColor::White,
                    options: crate::types::game_state::ShardOptions::LifeOnly,
                }],
                "complete preview prefix at raw{raw_index}: {text}"
            );
            assert!(can_pay_for_spell(&pool, &cost, Some(&context), permissions));
            assert!(!can_pay_for_spell(
                &pool,
                &cost,
                Some(&context),
                crate::types::mana::CostPermissionContext {
                    max_life: 0,
                    ..permissions
                }
            ));
            assert_eq!(fingerprint(&pool.units().collect::<Vec<_>>()), original);
            let mut paying_life = pool.clone();
            let (spent, life) = pay_cost_with_demand_and_choices(
                &mut paying_life,
                &cost,
                None,
                Some(&context),
                None,
                Some(&[ShardChoice::PayLife]),
                crate::types::mana::LifePaymentColors::EMPTY,
                &[],
            )
            .unwrap();
            let expected = if raw_index == 3 {
                vec![units[0].clone(), units[2].clone(), units[1].clone()]
            } else {
                units.clone()
            };
            assert_eq!(fingerprint(&spent), fingerprint(&expected));
            assert_eq!(life.len(), 1);
            assert_eq!(life[0].amount, 2);
            assert!(paying_life.is_empty());
            let mut paying_mana = pool.clone();
            assert_eq!(
                pay_cost_with_demand_and_choices(
                    &mut paying_mana,
                    &cost,
                    None,
                    Some(&context),
                    None,
                    Some(&[ShardChoice::PayMana]),
                    crate::types::mana::LifePaymentColors::EMPTY,
                    &[],
                ),
                Err(PaymentError::InsufficientMana)
            );
            assert_eq!(
                fingerprint(&paying_mana.units().collect::<Vec<_>>()),
                original
            );
            assert_eq!(
                select_mana_payment_with_life_budget(
                    &pool,
                    &cost,
                    None,
                    Some(&context),
                    None,
                    None,
                    crate::types::mana::LifePaymentColors::EMPTY,
                    &[],
                    Some(0),
                ),
                Err(PaymentError::InsufficientMana)
            );
            assert_eq!(fingerprint(&pool.units().collect::<Vec<_>>()), original);
        }

        // Real Toluz/K'rrik public cast and two labelled helper-boundary inputs.
        // K'rrik: "({B/P} can be paid with either {B} or 2 life.)\nLifelink\nFor
        // each {B} in a cost, you may pay 2 life rather than pay that mana.\nWhenever
        // you cast a black spell, put a +1/+1 counter on K'rrik."
        // CR 107.4e + CR 107.4f + CR 118.3 + CR 119.8 + CR 601.2h:
        // one life affords zero two-life payments; W/U/U must be selected first.
        const TOLUZ: &str = "When Toluz enters, it connives. (Draw a card, then discard a card. If you discarded a nonland card, put a +1/+1 counter on this creature.)\nWhenever you discard one or more cards, exile them from your graveyard.\nWhen Toluz dies, put the cards exiled with it into their owner's hand.";
        const K_RRIK: &str = "({B/P} can be paid with either {B} or 2 life.)\nLifelink\nFor each {B} in a cost, you may pay 2 life rather than pay that mana.\nWhenever you cast a black spell, put a +1/+1 counter on K'rrik.";
        let fixture = || {
            let mut scenario = GameScenario::new();
            scenario
                .at_phase(crate::types::phase::Phase::PreCombatMain)
                .with_life(P0, 1);
            scenario
                .add_creature_from_oracle(P0, "K'rrik, Son of Yawgmoth", 2, 2, K_RRIK)
                .as_legendary()
                .with_mana_cost(crate::types::mana::parse_mtgjson_mana_cost(
                    "{4}{B/P}{B/P}{B/P}",
                ));
            let toluz = scenario
                .add_creature_to_hand_from_oracle(P0, "Toluz, Clever Conductor", 3, 1, TOLUZ)
                .as_legendary()
                .with_subtypes(vec!["Human", "Rogue"])
                .with_mana_cost(crate::types::mana::parse_mtgjson_mana_cost("{W/U}{U}{U/B}"))
                .id();
            // Plains "({T}: Add {W}.)" and Island "({T}: Add {U}.)".
            // CR 305.6 + CR 106.4: fixture mana is journaled, with real tapped sources.
            let sources = [
                scenario.add_basic_land(P0, ManaColor::White),
                scenario.add_basic_land(P0, ManaColor::Blue),
                scenario.add_basic_land(P0, ManaColor::Blue),
            ];
            for source in sources {
                scenario.state.objects.get_mut(&source).unwrap().tapped = true;
            }
            scenario.with_mana_pool(
                P0,
                sources
                    .into_iter()
                    .zip([ManaType::White, ManaType::Blue, ManaType::Blue])
                    .map(|(source_id, color)| ManaUnit {
                        source_id,
                        ..make_unit(color)
                    })
                    .collect(),
            );
            let mut runner = scenario.build();
            super::super::layers::flush_layers(runner.state_mut());
            (runner, toluz)
        };
        let assert_selector_reach = |work: &HybridPaymentWork, cost: &ManaCost| {
            assert!(
                work.selectors.iter().any(|root| root.cost == *cost
                    && root.next_position == 0
                    && root.label.starts_with("selector")
                    && root.entries > 0
                    && root.alternative_clones > 0),
                "actual full-cost selector must be reached: {work:?}"
            );
        };
        let assert_spend =
            |state: &GameState,
             toluz: ObjectId,
             start: usize,
             expected: &[ManaUnit],
             recipient: &crate::types::resolved_commands::ManaPaymentRecipient| {
                let entries = state.resolved_rules_journal.entries_since(start);
                let spends = entries
                    .iter()
                    .filter_map(|entry| match &entry.command {
                        Some(crate::types::resolved_commands::ResolvedRulesCommand::ManaSpend(
                            spend,
                        )) => Some(spend),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(spends.len(), 1);
                assert_eq!(spends[0].payer, P0);
                assert_eq!(&spends[0].recipient, recipient);
                assert_eq!(
                    fingerprint(
                        &spends[0]
                            .units
                            .iter()
                            .map(|unit| unit.unit.clone())
                            .collect::<Vec<_>>()
                    ),
                    fingerprint(expected)
                );
                assert_eq!(state.objects[&toluz].controller, P0);
                assert!(state.players[0].mana_pool.is_empty());
                assert_eq!(state.players[0].life, 1);
                assert!(state.pending_cast.is_none());
                assert!(state.active_payment_pins.is_empty());
                assert!(!state.waiting_for.is_mana_ability_continuation());
                assert!(state.pending_deferred_life_cost_resume.is_none());
                assert!(state.active_casting_permission_index.is_none());
                assert!(state.active_graveyard_permission_latch.is_none());
            };
        for site in [3, 1, 2] {
            let (mut runner, toluz) = fixture();
            let cost = crate::types::mana::parse_mtgjson_mana_cost("{W/U}{U}{U/B}");
            assert_eq!(runner.state().objects[&toluz].mana_cost, cost);
            assert_eq!(
                runner.state().players[0]
                    .hand
                    .iter()
                    .copied()
                    .collect::<Vec<_>>(),
                vec![toluz]
            );
            let colors =
                super::super::static_abilities::player_life_payment_colors(runner.state(), P0);
            assert!(colors.contains(ManaColor::Black));
            let permissions = super::super::static_abilities::build_cost_permission_context(
                runner.state(),
                P0,
                None,
            );
            assert_eq!(permissions.max_life, 0);
            assert_eq!(permissions.mana_spend_permission, None);
            assert_eq!(permissions.life_colors, colors);
            let original = runner.state().players[0]
                .mana_pool
                .units()
                .collect::<Vec<_>>();
            assert_eq!(
                original.iter().map(|unit| unit.color).collect::<Vec<_>>(),
                vec![ManaType::White, ManaType::Blue, ManaType::Blue]
            );
            assert!(original.iter().all(|unit| unit.pip_id != ManaPipId(0)));
            assert_eq!(
                original
                    .iter()
                    .map(|unit| unit.pip_id)
                    .collect::<HashSet<_>>()
                    .len(),
                3
            );
            let before = fingerprint(&original);
            let expected = vec![
                original[0].clone(),
                original[2].clone(),
                original[1].clone(),
            ];
            let meta = super::super::casting::build_spell_meta(runner.state(), P0, toluz).unwrap();
            let context = if site == 2 {
                PaymentContext::Effect
            } else {
                PaymentContext::Spell(&meta)
            };
            let (unbounded, life) = select_mana_payment(
                &runner.state().players[0].mana_pool,
                &cost,
                None,
                Some(&context),
                None,
                None,
                colors,
                &[],
            )
            .unwrap();
            assert_eq!(unbounded.len(), 2);
            assert_eq!(life.len(), 1);
            let (budgeted, life) = select_mana_payment_with_life_budget(
                &runner.state().players[0].mana_pool,
                &cost,
                None,
                Some(&context),
                None,
                None,
                colors,
                &[],
                Some(0),
            )
            .unwrap();
            assert_eq!(fingerprint(&budgeted), fingerprint(&expected));
            assert!(life.is_empty());
            assert_eq!(
                fingerprint(
                    &runner.state().players[0]
                        .mana_pool
                        .units()
                        .collect::<Vec<_>>()
                ),
                before
            );
            assert!(can_pay_for_spell(
                &runner.state().players[0].mana_pool,
                &cost,
                Some(&context),
                permissions
            ));
            let start = runner.state().resolved_rules_journal.entries().len();
            let recipient = runner.state().mana_payment_recipient(toluz, P0);
            if site == 3 {
                runner
                    .act(GameAction::CastSpell {
                        object_id: toluz,
                        card_id: runner.state().objects[&toluz].card_id,
                        targets: vec![],
                        payment_mode: CastPaymentMode::Manual,
                    })
                    .unwrap();
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::ManaPayment { player: P0, .. }
                ));
                let pending = runner.state().pending_cast.as_ref().unwrap();
                assert_eq!(pending.object_id, toluz);
                assert_eq!(pending.cost, cost);
                assert_eq!(
                    pending.casting_variant,
                    crate::types::game_state::CastingVariant::Normal
                );
                assert!(pending.casting_permission_index.is_none());
                assert!(
                    pending.activation_cost.is_none() && pending.activation_ability_index.is_none()
                );
                assert!(pending.deferred_hand_discard_cost.is_none());
                assert!(pending.deferred_sacrificed_permanents.is_empty());
                assert!(
                    pending.additional_cost_queue.is_empty()
                        && pending.declared_mana_additions.is_empty()
                );
                let preview = compute_phyrexian_shards(
                    &runner.state().players[0].mana_pool,
                    &cost,
                    Some(&context),
                    permissions,
                );
                assert_eq!(
                    preview,
                    vec![crate::types::game_state::PhyrexianShard {
                        shard_index: 2,
                        color: ManaColor::Blue,
                        options: crate::types::game_state::ShardOptions::ManaOnly,
                    }]
                );
                assert!(can_pay_for_spell(
                    &runner.state().players[0].mana_pool,
                    &cost,
                    Some(&context),
                    permissions
                ));
                begin_hybrid_work("Toluz public cast site3", 32, 32);
                let result = runner.act(GameAction::PassPriority);
                let work = take_hybrid_work();
                assert_selector_reach(&work, &cost);
                result.expect("site3 must commit the complete no-life Toluz payment");
                assert!(runner
                    .state()
                    .stack
                    .iter()
                    .any(|entry| entry.source_id == toluz
                        && matches!(
                            entry.kind,
                            crate::types::game_state::StackEntryKind::Spell {
                                actual_mana_spent: 3,
                                casting_variant: crate::types::game_state::CastingVariant::Normal,
                                ..
                            }
                        )));
                assert_eq!(runner.state().objects[&toluz].zone, Zone::Stack);
                assert!(!runner.state().players[0].hand.contains(&toluz));
                // Stop at cast commit, before K'rrik's trigger or Toluz's connive.
            } else {
                // Site1 is the real pool-only deferred-cost boundary. Site2 is
                // the real Effect wrapper. These supplemental generic-cost inputs
                // claim neither an additional cost nor a printed Toluz effect.
                let mut events = Vec::new();
                if site == 1 {
                    begin_hybrid_work("Toluz helper-boundary site1", 32, 32);
                    let result = super::super::casting::pay_mana_cost_from_pool_with_choices(
                        runner.state_mut(),
                        P0,
                        toluz,
                        &cost,
                        None,
                        &mut events,
                    );
                    let work = take_hybrid_work();
                    assert_selector_reach(&work, &cost);
                    assert!(
                        matches!(result, Ok(super::super::casting::ManaCostPayment::Paid(3))),
                        "site1: {result:?}"
                    );
                } else {
                    begin_hybrid_work("Toluz helper-boundary site2 Effect", 32, 32);
                    let result = super::super::casting::pay_effect_mana_cost(
                        runner.state_mut(),
                        P0,
                        toluz,
                        &cost,
                        &mut events,
                    );
                    let work = take_hybrid_work();
                    assert_selector_reach(&work, &cost);
                    result.expect("site2 must pay the complete no-life generic cost input");
                }
            }
            assert_spend(runner.state(), toluz, start, &expected, &recipient);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
        }
    }

    #[test]
    fn ulalek_colorless_hybrid_payment_uses_complete_suffix() {
        // Ulalek, Fused Atrocity costs {C/W}{C/U}{C/B}{C/R}{C/G}:
        // "Devoid (This card has no color.)\nWhenever you cast an Eldrazi spell,
        // you may pay {C}{C}. If you do, copy all spells you control, then copy
        // all other activated and triggered abilities you control. You may choose
        // new targets for the copies. (Mana abilities can't be copied.)"
        // CR 107.4c + CR 107.4e + CR 118.10 + CR 601.2h: C is reserved for
        // the final C/G; choosing it first would strand a payable full suffix.
        let cost = crate::types::mana::parse_mtgjson_mana_cost("{C/W}{C/U}{C/B}{C/R}{C/G}");
        for colors in [
            vec![
                ManaType::White,
                ManaType::Blue,
                ManaType::Black,
                ManaType::Red,
                ManaType::Colorless,
            ],
            vec![ManaType::Colorless; 5],
        ] {
            let units = colors
                .into_iter()
                .enumerate()
                .map(|(i, color)| rich_unit(color, 500 + i as u64, 600 + i as u64))
                .collect::<Vec<_>>();
            let mut pool = ManaPool::from_units(units.clone());
            let before = fingerprint(&pool.units().collect::<Vec<_>>());
            assert!(can_pay_for_spell(&pool, &cost, None, Default::default()));
            assert_eq!(fingerprint(&pool.units().collect::<Vec<_>>()), before);
            let (spent, life) = pay_from_pool(&mut pool, &cost).unwrap();
            assert_eq!(spent.len(), 5);
            assert!(life.is_empty());
            assert!(pool.is_empty());
            assert_eq!(
                spent
                    .iter()
                    .map(|unit| unit.pip_id)
                    .collect::<HashSet<_>>()
                    .len(),
                5
            );
            assert!(fingerprint(&spent).iter().all(|unit| before.contains(unit)));
            if units[0].color == ManaType::White {
                assert_eq!(fingerprint(&spent), before);
            }
            let mut short = ManaPool::from_units(units[..4].to_vec());
            let original = fingerprint(&short.units().collect::<Vec<_>>());
            assert!(!can_pay_for_spell(&short, &cost, None, Default::default()));
            assert_eq!(
                pay_from_pool(&mut short, &cost),
                Err(PaymentError::InsufficientMana)
            );
            assert_eq!(fingerprint(&short.units().collect::<Vec<_>>()), original);
        }
    }

    #[test]
    fn partial_hybrid_reserves_eligible_quantities_for_later_colors() {
        // Supplemental typed costs: no printing combines S with these hybrids.
        // Astrolabe, Judge's Familiar and Ulalek supply the printed primitives.
        // CR 107.4e/h + CR 106.6: surplus is eligibility-aware, including
        // colored convoke units, and each unit can cover only one later use.
        for (hybrid, snow_color) in [
            (ManaCostShard::WhiteBlue, ManaType::White),
            (ManaCostShard::ColorlessBlue, ManaType::Colorless),
        ] {
            let cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Snow, hybrid, ManaCostShard::Blue],
                generic: 1,
            };
            let generic_one = ManaCost::Cost {
                shards: vec![],
                generic: 1,
            };
            let snow_and_generic = ManaCost::Cost {
                shards: vec![ManaCostShard::Snow],
                generic: 1,
            };
            let surplus = ManaPool::from_units(vec![
                make_snow_unit(snow_color),
                make_unit(ManaType::Blue),
                make_unit(ManaType::Blue),
            ]);
            assert_eq!(
                reduce_cost_by_pool(&surplus, &cost, None, None, None),
                generic_one
            );
            let scarce =
                ManaPool::from_units(vec![make_snow_unit(snow_color), make_unit(ManaType::Blue)]);
            assert_eq!(
                reduce_cost_by_pool(&scarce, &cost, None, None, None),
                snow_and_generic
            );
            let restricted = ManaPool::from_units(vec![
                make_snow_unit(snow_color),
                make_unit(ManaType::Blue),
                ManaUnit {
                    restrictions: vec![ManaRestriction::OnlyForActivation],
                    ..make_unit(ManaType::Blue)
                },
            ]);
            assert_eq!(
                reduce_cost_by_pool(
                    &restricted,
                    &cost,
                    Some(&PaymentContext::Effect),
                    None,
                    None
                ),
                snow_and_generic
            );
            let convoke = ManaPool::from_units(vec![
                make_snow_unit(snow_color),
                make_unit(ManaType::Blue),
                ManaUnit::convoke_payment(ManaType::Blue, ObjectId(2)),
            ]);
            assert_eq!(
                reduce_cost_by_pool(&convoke, &cost, None, None, None),
                generic_one
            );

            // After auto-tap supplies the residual Snow and generic, restricted
            // blue still cannot bias the actual hybrid choice away from the
            // primary Snow color and consume the strict blue requirement.
            let complete_restricted = ManaPool::from_units(vec![
                make_snow_unit(snow_color),
                make_unit(ManaType::Blue),
                ManaUnit {
                    restrictions: vec![ManaRestriction::OnlyForActivation],
                    ..make_unit(ManaType::Blue)
                },
                ManaUnit {
                    restrictions: vec![ManaRestriction::OnlyForActivation],
                    ..make_unit(ManaType::Blue)
                },
                make_snow_unit(ManaType::Colorless),
                make_unit(ManaType::Colorless),
            ]);
            let (spent, life) = select_mana_payment(
                &complete_restricted,
                &cost,
                None,
                Some(&PaymentContext::Effect),
                None,
                None,
                crate::types::mana::LifePaymentColors::EMPTY,
                &[],
            )
            .expect("ineligible blue does not bias the completed payment");
            assert_eq!(spent.len(), 4);
            assert!(spent.iter().all(|unit| unit.restrictions.is_empty()));
            assert!(life.is_empty());
        }

        let cost = crate::types::mana::parse_mtgjson_mana_cost("{U/R}{U/R}");
        let residual = crate::types::mana::parse_mtgjson_mana_cost("{U/R}");
        // CR 106.6 + CR 107.4e: neither an empty pool nor rejected mana
        // offers an eligible hybrid half. Observe the actual branch, not
        // just its callbacks (the old branch also made no callback here).
        for pool in [
            ManaPool::default(),
            ManaPool::from_units([ManaUnit {
                restrictions: vec![ManaRestriction::OnlyForActivation],
                ..make_unit(ManaType::Blue)
            }]),
        ] {
            HYBRID_ALTERNATIVE_ENTRIES.with(|entries| entries.set(Some(0)));
            let requests = std::cell::Cell::new(0);
            let rejects = |_: &ManaCost| {
                requests.set(requests.get() + 1);
                false
            };
            assert_eq!(
                reduce_cost_by_pool_with_fundability(
                    &pool,
                    &cost,
                    Some(&PaymentContext::Effect),
                    None,
                    None,
                    flexible_search(&rejects)
                ),
                cost
            );
            assert_eq!(requests.get(), 0);
            assert_eq!(
                HYBRID_ALTERNATIVE_ENTRIES.with(|entries| entries.replace(None)),
                Some(0)
            );
        }
        // CR 702.51a + CR 107.4e: a colored convoke stand-in is eligible
        // for its hybrid half, just like real mana; keep both positive paths.
        // Hoarding Broodlord grants convoke to spells cast from exile.
        for unit in [
            make_unit(ManaType::Blue),
            ManaUnit::convoke_payment(ManaType::Blue, ObjectId(2)),
        ] {
            HYBRID_ALTERNATIVE_ENTRIES.with(|entries| entries.set(Some(0)));
            let requests = std::cell::Cell::new(0);
            let reduced_requested = std::cell::Cell::new(false);
            let rejects = |candidate: &ManaCost| {
                requests.set(requests.get() + 1);
                // CR 106.4 + CR 107.4e: trials may leave mana unspent;
                // convoke is also optional (CR 702.51a). Either can pay one hybrid.
                assert!(*candidate == residual || *candidate == cost);
                if *candidate == residual {
                    reduced_requested.set(true);
                }
                false
            };
            assert_eq!(
                reduce_cost_by_pool_with_fundability(
                    &ManaPool::from_units([unit]),
                    &cost,
                    None,
                    None,
                    None,
                    flexible_search(&rejects)
                ),
                residual
            );
            assert!(requests.get() > 0);
            assert!(reduced_requested.get());
            assert!(
                HYBRID_ALTERNATIVE_ENTRIES
                    .with(|entries| entries.replace(None))
                    .unwrap()
                    > 0
            );
        }
        // CR 702.51a: a colorless convoke stand-in cannot pay a C symbol.
        HYBRID_ALTERNATIVE_ENTRIES.with(|entries| entries.set(Some(0)));
        let colorless_hybrid = crate::types::mana::parse_mtgjson_mana_cost("{C/U}");
        let requests = std::cell::Cell::new(0);
        let rejects = |_: &ManaCost| {
            requests.set(requests.get() + 1);
            false
        };
        assert_eq!(
            reduce_cost_by_pool_with_fundability(
                &ManaPool::from_units([ManaUnit::convoke_payment(
                    ManaType::Colorless,
                    ObjectId(2)
                )]),
                &colorless_hybrid,
                None,
                None,
                None,
                flexible_search(&rejects)
            ),
            colorless_hybrid
        );
        assert_eq!(requests.get(), 0);
        assert_eq!(
            HYBRID_ALTERNATIVE_ENTRIES.with(|entries| entries.replace(None)),
            Some(0)
        );
    }

    /// CR 601.2g / CR 107.4h: the {S} (snow) payment route must honor the spell
    /// context — a "can't spend mana" spell (Hogaak) cannot pay a snow shard from
    /// real pool snow mana, though an ordinary spell still can.
    #[test]
    fn snow_shard_respects_cant_spend_mana() {
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Snow],
            generic: 0,
        };

        // Control: an ordinary spell CAN pay {S} from a real snow unit.
        let ordinary = spell_meta(false);
        let mut pool = ManaPool::default();
        pool.add(make_snow_unit(ManaType::Blue));
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            Some(&PaymentContext::Spell(&ordinary)),
            crate::types::mana::CostPermissionContext::default(),
        ));

        // CR 601.2g: a "can't spend mana" spell CANNOT — real snow mana is
        // ineligible, so the {S} shard is unpayable from the pool.
        let forbid = spell_meta(true);
        let mut pool = ManaPool::default();
        pool.add(make_snow_unit(ManaType::Blue));
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            Some(&PaymentContext::Spell(&forbid)),
            crate::types::mana::CostPermissionContext::default(),
        ));

        // The live spend also refuses to consume the snow unit under the restriction.
        assert!(
            spend_snow_unit(&mut pool, Some(&PaymentContext::Spell(&forbid)), &[], None).is_none()
        );
        assert_eq!(pool.total(), 1, "the real snow unit must be left unspent");
    }

    #[test]
    fn pay_cost_accepts_z_from_eligible_source() {
        let mut pool = ManaPool::default();
        pool.add(make_two_or_more_color_source_unit(ManaType::Green));
        pool.add(make_unit(ManaType::Colorless));
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::TwoOrMoreColorSource],
            generic: 1,
        };

        let (spent, life_payments) = pay_from_pool(&mut pool, &cost).unwrap();

        assert_eq!(spent.len(), 2);
        assert!(spent
            .iter()
            .any(|unit| unit.source_could_produce_two_or_more_colors));
        assert!(life_payments.is_empty());
        assert_eq!(pool.total(), 0);
    }

    #[test]
    fn pay_cost_rejects_z_from_ineligible_source() {
        let mut pool = pool_with(&[(ManaType::Green, 2)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::TwoOrMoreColorSource],
            generic: 0,
        };

        assert_eq!(
            pay_from_pool(&mut pool, &cost),
            Err(PaymentError::InsufficientMana)
        );
        assert_eq!(pool.total(), 2);
    }

    #[test]
    fn pay_cost_preserves_z_eligible_mana_for_z_shard() {
        let mut pool = ManaPool::default();
        pool.add(make_two_or_more_color_source_unit(ManaType::Green));
        pool.add(make_unit(ManaType::Green));
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::TwoOrMoreColorSource],
            generic: 0,
        };

        let (spent, _) = pay_from_pool(&mut pool, &cost).unwrap();

        assert_eq!(spent.len(), 2);
        assert_eq!(pool.total(), 0);
    }

    // --- produce_mana tests ---

    #[test]
    fn produce_mana_adds_to_pool() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();
        produce_mana(
            &mut state,
            ObjectId(1),
            ManaType::Green,
            PlayerId(0),
            true,
            &mut events,
        );
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
    }

    #[test]
    fn produce_mana_emits_mana_added_event() {
        let mut state = GameState::new_two_player(42);
        let mut events = Vec::new();
        produce_mana(
            &mut state,
            ObjectId(5),
            ManaType::Blue,
            PlayerId(1),
            true,
            &mut events,
        );
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            GameEvent::ManaAdded {
                player_id: PlayerId(1),
                mana_type: ManaType::Blue,
                source_id: ObjectId(5),
                tap_state: ManaTapState::FromTap,
            }
        ));
    }

    #[test]
    fn produce_mana_without_unspent_mana_static_does_not_dirty_layers() {
        let mut state = GameState::new_two_player(42);
        state.layers_dirty = LayersDirty::Clean;

        let mut events = Vec::new();
        produce_mana(
            &mut state,
            ObjectId(5),
            ManaType::Blue,
            PlayerId(1),
            true,
            &mut events,
        );

        assert_eq!(state.layers_dirty, LayersDirty::Clean);
    }

    /// Put a card carrying `def` in `zone` (outside the battlefield), produce
    /// one green mana, and report whether the pool change dirtied layers.
    fn off_zone_unspent_mana_static_dirties_layers(zone: Zone, def: StaticDefinition) -> bool {
        let mut state = GameState::new_two_player(42);
        let source_id = ObjectId(99);
        let mut source = GameObject::new(
            source_id,
            CardId(1),
            PlayerId(0),
            "Off-Zone Unspent Mana Static".to_string(),
            zone,
        );
        source.static_definitions.push(def.clone());
        source.base_static_definitions = Arc::new(vec![def]);
        state.objects.insert(source_id, source);
        state.layers_dirty = LayersDirty::Clean;

        let mut events = Vec::new();
        produce_mana(
            &mut state,
            ObjectId(5),
            ManaType::Green,
            PlayerId(0),
            true,
            &mut events,
        );
        state.layers_dirty.is_dirty()
    }

    fn green_unspent_mana_power() -> ContinuousModification {
        ContinuousModification::AddDynamicPower {
            value: QuantityExpr::Ref {
                qty: QuantityRef::UnspentMana {
                    color: Some(crate::types::mana::ManaColor::Green),
                },
            },
        }
    }

    #[test]
    fn unspent_mana_static_follows_the_layer_zone_of_function_gate() {
        // CR 113.6b: a static that states it functions from the graveyard
        // feeds the layers from there, so a pool change must re-evaluate.
        assert!(off_zone_unspent_mana_static_dirties_layers(
            Zone::Graveyard,
            StaticDefinition::continuous()
                .modifications(vec![green_unspent_mana_power()])
                .active_zones(vec![Zone::Graveyard]),
        ));
        // CR 604.3: a characteristic-defining ability functions in every zone.
        assert!(off_zone_unspent_mana_static_dirties_layers(
            Zone::Hand,
            StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .modifications(vec![green_unspent_mana_power()])
                .cda(),
        ));
        // CR 113.6: an ordinary static on a library card is inactive.
        assert!(!off_zone_unspent_mana_static_dirties_layers(
            Zone::Library,
            StaticDefinition::continuous().modifications(vec![green_unspent_mana_power()]),
        ));
    }

    #[test]
    fn produce_mana_with_unspent_mana_static_dirties_layers() {
        let mut state = GameState::new_two_player(42);
        let omnath_static = StaticDefinition::continuous().modifications(vec![
            ContinuousModification::AddDynamicPower {
                value: QuantityExpr::Ref {
                    qty: QuantityRef::UnspentMana {
                        color: Some(crate::types::mana::ManaColor::Green),
                    },
                },
            },
        ]);
        let source_id = ObjectId(99);
        let mut source = GameObject::new(
            source_id,
            CardId(1),
            PlayerId(0),
            "Unspent Mana Static".to_string(),
            Zone::Battlefield,
        );
        source.static_definitions.push(omnath_static.clone());
        source.base_static_definitions = Arc::new(vec![omnath_static]);
        state.objects.insert(source_id, source);
        state.battlefield.push_back(source_id);
        state.layers_dirty = LayersDirty::Clean;

        let mut events = Vec::new();
        produce_mana(
            &mut state,
            ObjectId(5),
            ManaType::Green,
            PlayerId(0),
            true,
            &mut events,
        );

        assert!(state.layers_dirty.is_dirty());
    }

    #[test]
    fn produce_mana_with_unspent_mana_condition_dirties_layers() {
        let mut state = GameState::new_two_player(42);
        let conditional_static = StaticDefinition::continuous()
            .condition(StaticCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::UnspentMana {
                        color: Some(crate::types::mana::ManaColor::Green),
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            })
            .modifications(vec![ContinuousModification::AddPower { value: 1 }]);
        let source_id = ObjectId(99);
        let mut source = GameObject::new(
            source_id,
            CardId(1),
            PlayerId(0),
            "Unspent Mana Condition".to_string(),
            Zone::Battlefield,
        );
        source.static_definitions.push(conditional_static.clone());
        source.base_static_definitions = Arc::new(vec![conditional_static]);
        state.objects.insert(source_id, source);
        state.battlefield.push_back(source_id);
        state.layers_dirty = LayersDirty::Clean;

        let mut events = Vec::new();
        produce_mana(
            &mut state,
            ObjectId(5),
            ManaType::Green,
            PlayerId(0),
            true,
            &mut events,
        );

        assert!(state.layers_dirty.is_dirty());
    }

    #[test]
    fn produce_mana_with_unspent_mana_transient_dirties_layers() {
        let mut state = GameState::new_two_player(42);
        state.add_transient_continuous_effect(
            ObjectId(99),
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::Any,
            vec![ContinuousModification::AddDynamicToughness {
                value: QuantityExpr::Ref {
                    qty: QuantityRef::UnspentMana {
                        color: Some(crate::types::mana::ManaColor::Green),
                    },
                },
            }],
            None,
        );
        state.layers_dirty = LayersDirty::Clean;

        let mut events = Vec::new();
        produce_mana(
            &mut state,
            ObjectId(5),
            ManaType::Green,
            PlayerId(0),
            true,
            &mut events,
        );

        assert!(state.layers_dirty.is_dirty());
    }

    #[test]
    fn produce_mana_routes_through_replacement_pipeline() {
        // CR 106.3 + CR 614.1a: A Contamination-style ProduceMana replacement on a
        // battlefield object must rewrite produced mana as it enters the pool.
        use crate::game::game_object::GameObject;
        use crate::types::ability::{ManaModification, ReplacementDefinition};
        use crate::types::identifiers::CardId;
        use crate::types::replacements::ReplacementEvent;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        // Build a Contamination object with a ProduceMana replacement that
        // rewrites to Black.
        let repl = ReplacementDefinition::new(ReplacementEvent::ProduceMana).mana_modification(
            ManaModification::ReplaceWith {
                mana_type: ManaType::Black,
            },
        );
        let contamination_id = ObjectId(99);
        let mut contamination = GameObject::new(
            contamination_id,
            CardId(1),
            PlayerId(0),
            "Contamination".to_string(),
            Zone::Battlefield,
        );
        contamination.replacement_definitions = vec![repl].into();
        state.objects.insert(contamination_id, contamination);
        state.battlefield.push_back(contamination_id);

        // Build a Forest (land) that will "produce" Green.
        let land_id = ObjectId(10);
        let mut forest = GameObject::new(
            land_id,
            CardId(2),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        forest
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        state.objects.insert(land_id, forest);
        state.battlefield.push_back(land_id);

        let mut events = Vec::new();
        produce_mana(
            &mut state,
            land_id,
            ManaType::Green,
            PlayerId(0),
            true,
            &mut events,
        );

        // Pool should hold Black, not Green.
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 0);
    }

    #[test]
    fn produce_mana_replacement_multiplier_adds_each_unit() {
        // CR 106.12b: A tapped-for-mana replacement modifies the production
        // event while the mana ability resolves, preserving source metadata on
        // each produced mana unit.
        use crate::game::game_object::GameObject;
        use crate::types::ability::{
            ControllerRef, ManaModification, ManaReplacementScope, ReplacementDefinition,
            TargetFilter, TypedFilter,
        };
        use crate::types::card_type::CoreType;
        use crate::types::identifiers::CardId;
        use crate::types::replacements::ReplacementEvent;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let repl = ReplacementDefinition::new(ReplacementEvent::ProduceMana)
            .mana_modification(ManaModification::Multiply { factor: 3 })
            .mana_replacement_scope(ManaReplacementScope::TappedForMana)
            .valid_card(TargetFilter::Typed(
                TypedFilter::permanent().controller(ControllerRef::You),
            ));
        let nyxbloom_id = ObjectId(99);
        let mut nyxbloom = GameObject::new(
            nyxbloom_id,
            CardId(1),
            PlayerId(0),
            "Nyxbloom Ancient".to_string(),
            Zone::Battlefield,
        );
        nyxbloom.replacement_definitions = vec![repl].into();
        state.objects.insert(nyxbloom_id, nyxbloom);
        state.battlefield.push_back(nyxbloom_id);

        let land_id = ObjectId(10);
        let mut forest = GameObject::new(
            land_id,
            CardId(2),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        forest.card_types.core_types.push(CoreType::Land);
        state.objects.insert(land_id, forest);
        state.battlefield.push_back(land_id);

        let mut events = Vec::new();
        produce_mana(
            &mut state,
            land_id,
            ManaType::Green,
            PlayerId(0),
            true,
            &mut events,
        );

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 3);
        let mana_added_events: Vec<_> = events
            .iter()
            .filter(|event| matches!(event, GameEvent::ManaAdded { .. }))
            .collect();
        assert_eq!(mana_added_events.len(), 3);
        assert!(mana_added_events.iter().all(|event| matches!(
            event,
            GameEvent::ManaAdded {
                player_id: PlayerId(0),
                mana_type: ManaType::Green,
                source_id,
                tap_state: ManaTapState::FromTap,
            } if *source_id == land_id
        )));
    }

    // --- can_pay tests ---

    #[test]
    fn can_pay_no_cost() {
        let pool = ManaPool::default();
        assert!(can_pay(&pool, &ManaCost::NoCost));
    }

    #[test]
    fn can_pay_zero_cost() {
        let pool = ManaPool::default();
        assert!(can_pay(&pool, &ManaCost::zero()));
    }

    #[test]
    fn can_pay_single_colored() {
        let pool = pool_with(&[(ManaType::White, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        };
        assert!(can_pay(&pool, &cost));
    }

    #[test]
    fn can_pay_fails_wrong_color() {
        let pool = pool_with(&[(ManaType::Red, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        };
        assert!(!can_pay(&pool, &cost));
    }

    #[test]
    fn can_pay_generic_with_any_color() {
        let pool = pool_with(&[(ManaType::Green, 3)]);
        let cost = ManaCost::Cost {
            shards: vec![],
            generic: 2,
        };
        assert!(can_pay(&pool, &cost));
    }

    #[test]
    fn can_pay_colored_plus_generic() {
        let pool = pool_with(&[(ManaType::Blue, 2), (ManaType::Red, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        };
        assert!(can_pay(&pool, &cost));
    }

    #[test]
    fn can_pay_insufficient_colored() {
        let pool = pool_with(&[(ManaType::Blue, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 0,
        };
        assert!(!can_pay(&pool, &cost));
    }

    #[test]
    fn can_pay_hybrid_either_color() {
        let pool_w = pool_with(&[(ManaType::White, 1)]);
        let pool_u = pool_with(&[(ManaType::Blue, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::WhiteBlue],
            generic: 0,
        };
        assert!(can_pay(&pool_w, &cost));
        assert!(can_pay(&pool_u, &cost));
    }

    /// CR 107.4f + CR 118.3 + CR 119.8: Phyrexian payability depends on the
    /// caster's life budget. With zero life budget and no mana of the color,
    /// the cost can't be paid; with budget for even one 2-life payment, it can.
    #[test]
    fn can_pay_phyrexian_requires_mana_or_life_budget() {
        let empty_pool = ManaPool::default();
        let white_pool = pool_with(&[(ManaType::White, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianWhite],
            generic: 0,
        };

        // No mana, no life budget → unpayable.
        assert!(!can_pay_for_spell(
            &empty_pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));

        // No mana, but life budget ≥ 1 → payable with 2 life.
        assert!(can_pay_for_spell(
            &empty_pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 1,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));

        // Mana of the color is present → payable regardless of life budget.
        assert!(can_pay_for_spell(
            &white_pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    /// CR 107.4f + CR 119.4: printed Phyrexian symbols and those a permission covers may be
    /// paid with life, within the number of 2-life payments, dearest first.
    #[test]
    fn least_mana_with_life_counts_only_symbols_life_can_pay() {
        use crate::types::mana::LifePaymentColors;
        use ManaCostShard as S;
        let mut black = LifePaymentColors::EMPTY;
        black.insert(ManaColor::Black);
        let none = LifePaymentColors::EMPTY;
        for (shards, generic, colors, payments, least) in [
            (vec![S::X, S::Black, S::Black], 1, none, 9, 3),
            (vec![S::X, S::Black, S::Black], 1, black, 9, 1),
            (vec![S::X, S::Black, S::Black], 1, black, 1, 2),
            (vec![S::X, S::Black, S::Black], 1, black, 0, 3),
            (vec![S::X, S::Red, S::BlackRed], 0, black, 9, 1),
            (vec![S::X, S::PhyrexianGreen], 0, none, 9, 0),
            (vec![S::Black, S::TwoBlack], 0, black, 1, 1),
        ] {
            let cost = ManaCost::Cost { shards, generic };
            assert_eq!(
                least_mana_with_life(&cost, colors, payments),
                least,
                "{cost:?} with {payments} payments"
            );
        }
        assert_eq!(least_mana_with_life(&ManaCost::NoCost, black, 9), 0);
    }

    /// CR 107.4f + CR 118.3: Multi-Phyrexian cost requires enough life-or-mana
    /// combined coverage. Two Phyrexian shards with no mana need budget ≥ 2.
    #[test]
    fn can_pay_multi_phyrexian_tracks_life_budget() {
        let pool = ManaPool::default();
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianBlack, ManaCostShard::PhyrexianBlack],
            generic: 0,
        };

        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 1,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 2,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    /// CR 107.4f: Hybrid Phyrexian — with neither mana color available and no
    /// life budget, the cost is unpayable.
    #[test]
    fn can_pay_hybrid_phyrexian_requires_mana_or_life() {
        let empty_pool = ManaPool::default();
        let blue_pool = pool_with(&[(ManaType::Blue, 1)]);
        // {W/U/P} — white, blue, or 2 life.
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianWhiteBlue],
            generic: 0,
        };

        assert!(!can_pay_for_spell(
            &empty_pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
        assert!(can_pay_for_spell(
            &empty_pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 1,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
        assert!(can_pay_for_spell(
            &blue_pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    // --- pay_cost tests ---

    #[test]
    fn pay_cost_colored_shards() {
        let mut pool = pool_with(&[(ManaType::White, 2), (ManaType::Blue, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::White, ManaCostShard::Blue],
            generic: 0,
        };
        let (spent, life) = pay_from_pool(&mut pool, &cost).unwrap();
        assert_eq!(spent.len(), 2);
        assert!(life.is_empty());
        assert_eq!(pool.total(), 1); // 1 white left
    }

    #[test]
    fn pay_cost_generic_from_any() {
        let mut pool = pool_with(&[(ManaType::Green, 3)]);
        let cost = ManaCost::Cost {
            shards: vec![],
            generic: 2,
        };
        let (spent, _) = pay_from_pool(&mut pool, &cost).unwrap();
        assert_eq!(spent.len(), 2);
        assert_eq!(pool.total(), 1);
    }

    #[test]
    fn pay_cost_hybrid_prefers_more_available() {
        // 3 white, 1 blue -- should prefer white for W/U hybrid
        let mut pool = pool_with(&[(ManaType::White, 3), (ManaType::Blue, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::WhiteBlue],
            generic: 0,
        };
        let (spent, _) = pay_from_pool(&mut pool, &cost).unwrap();
        assert_eq!(spent.len(), 1);
        assert_eq!(spent[0].color, ManaType::White);
    }

    #[test]
    fn pay_cost_hybrid_keeps_repeated_pair_consistent_when_possible() {
        // 2 green, 2 blue and two G/U shards should stay on green by default.
        let mut pool = pool_with(&[(ManaType::Green, 2), (ManaType::Blue, 2)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::GreenBlue, ManaCostShard::GreenBlue],
            generic: 0,
        };
        let (spent, _) = pay_from_pool(&mut pool, &cost).unwrap();
        assert_eq!(spent.len(), 2);
        assert!(spent.iter().all(|unit| unit.color == ManaType::Green));
    }

    #[test]
    fn pay_cost_hybrid_falls_back_when_uniform_not_possible() {
        // 1 green, 1 blue can't pay both G/U shards as the same color.
        let mut pool = pool_with(&[(ManaType::Green, 1), (ManaType::Blue, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::GreenBlue, ManaCostShard::GreenBlue],
            generic: 0,
        };
        let (spent, _) = pay_from_pool(&mut pool, &cost).unwrap();
        assert_eq!(spent.len(), 2);
        assert!(spent.iter().any(|unit| unit.color == ManaType::Green));
        assert!(spent.iter().any(|unit| unit.color == ManaType::Blue));
    }

    #[test]
    fn pay_cost_phyrexian_with_color_available() {
        let mut pool = pool_with(&[(ManaType::Red, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianRed],
            generic: 0,
        };
        let (spent, life) = pay_from_pool(&mut pool, &cost).unwrap();
        assert_eq!(spent.len(), 1);
        assert!(life.is_empty());
    }

    #[test]
    fn pay_cost_phyrexian_pays_life_when_no_color() {
        let mut pool = ManaPool::default();
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianBlue],
            generic: 0,
        };
        let (spent, life) = pay_from_pool(&mut pool, &cost).unwrap();
        assert!(spent.is_empty());
        assert_eq!(life.len(), 1);
        assert_eq!(life[0].amount, 2);
    }

    #[test]
    fn pay_cost_phyrexian_defers_to_same_color_strict_shard() {
        // CR 107.4f + CR 118.3: {B/P}{B} with a single black source. The strict
        // {B} must claim the lone black; the {B/P} is then paid with 2 life.
        // Printed-order evaluation would spend the only black on {B/P} and then
        // fail the strict {B} with InsufficientMana (regression for #3306 review).
        let mut pool = pool_with(&[(ManaType::Black, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianBlack, ManaCostShard::Black],
            generic: 0,
        };
        let (spent, life) = pay_from_pool(&mut pool, &cost).unwrap();
        assert_eq!(spent.len(), 1, "the lone black pays the strict {{B}}");
        assert_eq!(spent[0].color, ManaType::Black);
        assert_eq!(life.len(), 1, "the {{B/P}} is paid with 2 life");
        assert_eq!(life[0].amount, 2);
    }

    #[test]
    fn compute_phyrexian_shards_defers_to_strict_reports_life_only() {
        // CR 107.4f + CR 118.13a + CR 601.2b: {B/P}{B} with one black source.
        // Because the strict {B} consumes the lone black, the {B/P} shard's only
        // legal announced option is life — the UI must not surface ManaOrLife
        // (regression for #3306).
        let pool = pool_with(&[(ManaType::Black, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianBlack, ManaCostShard::Black],
            generic: 0,
        };
        let shards = compute_phyrexian_shards(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 1,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY,
            },
        );
        assert_eq!(shards.len(), 1, "one Phyrexian shard ({{B/P}})");
        assert_eq!(
            shards[0].shard_index, 0,
            "shard_index stays the printed position"
        );
        assert_eq!(
            shards[0].options,
            crate::types::game_state::ShardOptions::LifeOnly,
            "the lone black is reserved for the strict {{B}}, so {{B/P}} is life-only"
        );
    }

    #[test]
    fn pay_cost_insufficient_returns_error() {
        let mut pool = ManaPool::default();
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        };
        assert!(pay_from_pool(&mut pool, &cost).is_err());
    }

    #[test]
    fn pay_cost_generic_prefers_colorless() {
        let mut pool = pool_with(&[(ManaType::Colorless, 1), (ManaType::White, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![],
            generic: 1,
        };
        let (spent, _) = pay_from_pool(&mut pool, &cost).unwrap();
        assert_eq!(spent[0].color, ManaType::Colorless);
    }

    #[test]
    fn pay_cost_demand_fallback_commits_complete_payment() {
        let mut pool = pool_with(&[(ManaType::Green, 2), (ManaType::Blue, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![
                ManaCostShard::Green,
                ManaCostShard::GreenBlue,
                ManaCostShard::Blue,
            ],
            generic: 0,
        };
        let demand = [0, 1, 0, 0, 3];

        let (spent, life) =
            pay_cost_with_demand(&mut pool, &cost, Some(&demand), None, None).unwrap();

        assert_eq!(spent.len(), 3);
        assert!(life.is_empty());
        assert!(pool.is_empty());
    }

    #[test]
    fn pay_cost_without_demand_failure_preserves_full_pool() {
        let mut pool = ManaPool::from_units(vec![rich_unit(ManaType::Green, 101, 11)]);
        let before = fingerprint(&pool.units().collect::<Vec<_>>());
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::Blue],
            generic: 0,
        };

        assert_eq!(
            pay_cost_with_demand(&mut pool, &cost, None, None, None),
            Err(PaymentError::InsufficientMana)
        );
        assert_eq!(fingerprint(&pool.units().collect::<Vec<_>>()), before);
    }

    #[test]
    fn pay_cost_with_demand_double_failure_preserves_full_pool() {
        let mut pool = ManaPool::from_units(vec![
            rich_unit(ManaType::Green, 101, 11),
            rich_unit(ManaType::Blue, 102, 12),
        ]);
        let before = fingerprint(&pool.units().collect::<Vec<_>>());
        let cost = ManaCost::Cost {
            shards: vec![
                ManaCostShard::Green,
                ManaCostShard::GreenBlue,
                ManaCostShard::Blue,
            ],
            generic: 0,
        };
        let demand = [0, 1, 0, 0, 3];

        assert_eq!(
            pay_cost_with_demand(&mut pool, &cost, Some(&demand), None, None),
            Err(PaymentError::InsufficientMana)
        );
        assert_eq!(fingerprint(&pool.units().collect::<Vec<_>>()), before);
    }

    #[test]
    fn pay_cost_explicit_phyrexian_pay_mana_failure_preserves_full_pool() {
        let mut pool = ManaPool::from_units(vec![rich_unit(ManaType::Green, 101, 11)]);
        let before = fingerprint(&pool.units().collect::<Vec<_>>());
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::PhyrexianBlue],
            generic: 0,
        };

        assert_eq!(
            pay_cost_with_demand_and_choices(
                &mut pool,
                &cost,
                None,
                None,
                None,
                Some(&[ShardChoice::PayMana]),
                crate::types::mana::LifePaymentColors::EMPTY,
                &[],
            ),
            Err(PaymentError::InsufficientMana)
        );
        assert_eq!(fingerprint(&pool.units().collect::<Vec<_>>()), before);
    }

    #[test]
    fn pay_cost_success_commits_exact_spent_unit_provenance() {
        let retained = rich_unit(ManaType::Green, 101, 11);
        let pinned_green = ManaUnit {
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![ManaRestriction::OnlyForActivation],
            grants: Vec::new(),
            expiry: Some(ManaExpiry::EndOfCombat),
            ..rich_unit(ManaType::Green, 102, 12)
        };
        let blue = ManaUnit {
            restrictions: Vec::new(),
            grants: Vec::new(),
            ..rich_unit(ManaType::Blue, 103, 13)
        };
        let expected_spent = fingerprint(&[pinned_green.clone(), blue.clone()]);
        let expected_pool = fingerprint(std::slice::from_ref(&retained));
        let mut pool = ManaPool::from_units(vec![retained, pinned_green, blue]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::Blue],
            generic: 0,
        };

        let (spent, life) = pay_cost_with_demand_and_choices(
            &mut pool,
            &cost,
            None,
            None,
            None,
            None,
            crate::types::mana::LifePaymentColors::EMPTY,
            &[ManaPipId(12)],
        )
        .unwrap();

        assert_eq!(fingerprint(&spent), expected_spent);
        assert_eq!(
            fingerprint(&pool.units().collect::<Vec<_>>()),
            expected_pool
        );
        assert!(life.is_empty());
    }

    // --- hand-demand-aware hybrid tests ---

    #[test]
    fn pay_cost_hybrid_spends_least_demanded_color() {
        // Pool: 2 white, 2 blue. Equal pool counts.
        // Hand demand: blue is needed more (demand[1]=3) than white (demand[0]=1).
        // So we should spend WHITE (the less demanded color) to preserve blue.
        let mut pool = pool_with(&[(ManaType::White, 2), (ManaType::Blue, 2)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::WhiteBlue],
            generic: 0,
        };
        let demand: ColorDemand = [1, 3, 0, 0, 0]; // W=1, U=3
        let (spent, _) = pay_cost_with_demand(&mut pool, &cost, Some(&demand), None, None).unwrap();
        assert_eq!(spent[0].color, ManaType::White);
    }

    #[test]
    fn pay_cost_hybrid_falls_back_to_pool_on_equal_demand() {
        // Pool: 3 white, 1 blue. Demand is equal.
        // Should fall back to pool-count heuristic: spend white (more available).
        let mut pool = pool_with(&[(ManaType::White, 3), (ManaType::Blue, 1)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::WhiteBlue],
            generic: 0,
        };
        let demand: ColorDemand = [2, 2, 0, 0, 0]; // Equal
        let (spent, _) = pay_cost_with_demand(&mut pool, &cost, Some(&demand), None, None).unwrap();
        assert_eq!(spent[0].color, ManaType::White);
    }

    #[test]
    fn pay_cost_hybrid_skips_unavailable_color() {
        // Pool: 0 white, 2 blue. White is less demanded but unavailable.
        // Should spend blue (only option).
        let mut pool = pool_with(&[(ManaType::Blue, 2)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::WhiteBlue],
            generic: 0,
        };
        let demand: ColorDemand = [0, 5, 0, 0, 0]; // Blue highly demanded but only option
        let (spent, _) = pay_cost_with_demand(&mut pool, &cost, Some(&demand), None, None).unwrap();
        assert_eq!(spent[0].color, ManaType::Blue);
    }

    // --- land_subtype_to_mana_type tests ---

    #[test]
    fn land_subtypes_map_correctly() {
        assert_eq!(land_subtype_to_mana_type("Plains"), Some(ManaType::White));
        assert_eq!(land_subtype_to_mana_type("Island"), Some(ManaType::Blue));
        assert_eq!(land_subtype_to_mana_type("Swamp"), Some(ManaType::Black));
        assert_eq!(land_subtype_to_mana_type("Mountain"), Some(ManaType::Red));
        assert_eq!(land_subtype_to_mana_type("Forest"), Some(ManaType::Green));
        assert_eq!(land_subtype_to_mana_type("Desert"), None);
    }

    #[test]
    fn can_pay_for_spell_respects_creature_type_restriction() {
        let mut pool = ManaPool::default();
        // One restricted green (Elf only) + one unrestricted green
        pool.add(ManaUnit {
            color: ManaType::Green,
            source_id: ObjectId(1),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![ManaRestriction::OnlyForCreatureType("Elf".to_string())],
            grants: vec![],
            expiry: None,
        });
        pool.add(make_unit(ManaType::Green));

        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::Green],
            generic: 0,
        };

        // Elf creature: both greens usable
        let elf = SpellMeta {
            types: vec!["Creature".to_string()],
            subtypes: vec!["Elf".to_string()],
            keyword_kinds: vec![],
            cast_origin: None,
            mana_value: None,
            color_count: None,
            colors: vec![],
            has_x_in_cost: false,
            total_cost_x: CostXSymbol::Absent,
            is_face_down: false,
            cant_spend_mana: false,
            spend_only_on_x_colors: None,
            spend_only_on_x_generic_count: 0,
            caster_relation: Default::default(),
            has_no_abilities: false,
            was_kicked: KickerStatus::NotKicked,
        };
        let elf_ctx = PaymentContext::Spell(&elf);
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            Some(&elf_ctx),
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));

        // Goblin creature: only unrestricted green usable → insufficient
        let goblin = SpellMeta {
            types: vec!["Creature".to_string()],
            subtypes: vec!["Goblin".to_string()],
            keyword_kinds: vec![],
            cast_origin: None,
            mana_value: None,
            color_count: None,
            colors: vec![],
            has_x_in_cost: false,
            total_cost_x: CostXSymbol::Absent,
            is_face_down: false,
            cant_spend_mana: false,
            spend_only_on_x_colors: None,
            spend_only_on_x_generic_count: 0,
            caster_relation: Default::default(),
            has_no_abilities: false,
            was_kicked: KickerStatus::NotKicked,
        };
        let goblin_ctx = PaymentContext::Spell(&goblin);
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            Some(&goblin_ctx),
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    #[test]
    fn can_pay_colorless_eldrazi_spell_with_eldrazi_temple_restricted_mana() {
        let mut pool = ManaPool::default();
        for _ in 0..2 {
            pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(1),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![ManaRestriction::OnlyForTypeSpellsOrAbilities {
                    spell_type: "Colorless Eldrazi".to_string(),
                    ability: crate::types::mana::AbilityActivationScope::OfSpellType,
                }],
                grants: vec![],
                expiry: None,
            });
        }
        for _ in 0..2 {
            pool.add(make_unit(ManaType::Colorless));
        }

        let thought_knot_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Colorless],
            generic: 3,
        };
        let thought_knot = SpellMeta {
            types: vec!["Creature".to_string(), "Colorless".to_string()],
            subtypes: vec!["Eldrazi".to_string()],
            keyword_kinds: vec![],
            cast_origin: None,
            mana_value: None,
            color_count: None,
            colors: vec![],
            has_x_in_cost: false,
            total_cost_x: CostXSymbol::Absent,
            is_face_down: false,
            cant_spend_mana: false,
            spend_only_on_x_colors: None,
            spend_only_on_x_generic_count: 0,
            caster_relation: Default::default(),
            has_no_abilities: false,
            was_kicked: KickerStatus::NotKicked,
        };
        let thought_knot_ctx = PaymentContext::Spell(&thought_knot);
        assert!(can_pay_for_spell(
            &pool,
            &thought_knot_cost,
            Some(&thought_knot_ctx),
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));

        let colored_eldrazi = SpellMeta {
            types: vec!["Creature".to_string()],
            subtypes: vec!["Eldrazi".to_string()],
            keyword_kinds: vec![],
            cast_origin: None,
            mana_value: None,
            color_count: None,
            colors: vec![],
            has_x_in_cost: false,
            total_cost_x: CostXSymbol::Absent,
            is_face_down: false,
            cant_spend_mana: false,
            spend_only_on_x_colors: None,
            spend_only_on_x_generic_count: 0,
            caster_relation: Default::default(),
            has_no_abilities: false,
            was_kicked: KickerStatus::NotKicked,
        };
        let colored_eldrazi_ctx = PaymentContext::Spell(&colored_eldrazi);
        assert!(!can_pay_for_spell(
            &pool,
            &thought_knot_cost,
            Some(&colored_eldrazi_ctx),
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    #[test]
    fn can_pay_any_ability_activation_with_generic_activation_restricted_mana() {
        let mut pool = ManaPool::default();
        pool.add(ManaUnit {
            color: ManaType::Colorless,
            source_id: ObjectId(1),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![ManaRestriction::OnlyForTypeSpellsOrAbilities {
                spell_type: "Colorless".to_string(),
                ability: crate::types::mana::AbilityActivationScope::Any,
            }],
            grants: vec![],
            expiry: None,
        });

        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Colorless],
            generic: 0,
        };
        let source_types = vec!["Creature".to_string()];
        let source_subtypes = vec!["Goblin".to_string()];
        let goblin_activation = PaymentContext::Activation {
            source_types: &source_types,
            source_subtypes: &source_subtypes,
            ability_tag: None,
            granted_mana_spending: None,
            mana_color_constraint: crate::types::mana::ActivationManaColorConstraint::Unrestricted,
        };
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            Some(&goblin_activation),
            crate::types::mana::CostPermissionContext::default(),
        ));

        let colored_spell = SpellMeta {
            types: vec!["Creature".to_string()],
            subtypes: vec![],
            keyword_kinds: vec![],
            cast_origin: None,
            mana_value: None,
            color_count: None,
            colors: vec![],
            has_x_in_cost: false,
            total_cost_x: CostXSymbol::Absent,
            is_face_down: false,
            cant_spend_mana: false,
            spend_only_on_x_colors: None,
            spend_only_on_x_generic_count: 0,
            caster_relation: Default::default(),
            has_no_abilities: false,
            was_kicked: KickerStatus::NotKicked,
        };
        let colored_spell_ctx = PaymentContext::Spell(&colored_spell);
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            Some(&colored_spell_ctx),
            crate::types::mana::CostPermissionContext::default(),
        ));
    }

    /// CR 106.6: Hydraulic Helper restricts casts only. Guidelight Optimizer
    /// names the same spell type and allows any activation. Legacy saved mana
    /// and producer definitions with `Any` retain that positive interpretation.
    #[test]
    fn hydraulic_helper_restricted_mana_pays_artifacts_and_any_ability() {
        use crate::parser::oracle_effect::mana::parse_mana_spend_restriction;
        use crate::types::ability::ManaSpendRestriction;
        use crate::types::mana::{AbilityActivationScope, SpecialAction};

        let state = GameState::new_two_player(42);
        let source = ObjectId(1);
        let legacy_definition: ManaSpendRestriction = serde_json::from_str(
            r#"{"SpellTypeOrAbilityActivation":{"spell_type":"Artifact","ability":"Any"}}"#,
        )
        .unwrap();
        let legacy_unit: ManaUnit = serde_json::from_str(
            r#"{"color":"Blue","source_id":1,"restrictions":[{"OnlyForTypeSpellsOrAbilities":{"spell_type":"Artifact","ability":"Any"}}]}"#,
        )
        .unwrap();
        let mut units = Vec::new();
        for (text, scope) in [
            (
                "this mana can't be spent to cast a nonartifact spell",
                AbilityActivationScope::AnyNonSpellPayment,
            ),
            (
                "spend this mana only to cast an artifact spell or activate an ability",
                AbilityActivationScope::Any,
            ),
        ] {
            let (ast, _) = parse_mana_spend_restriction(text).expect("printed spend restriction");
            assert_eq!(
                ast,
                vec![ManaSpendRestriction::SpellTypeOrAbilityActivation {
                    spell_type: "Artifact".to_string(),
                    ability: scope,
                }],
            );
            let restrictions =
                crate::game::effects::mana::resolve_restrictions(&ast, &state, source);
            let unit = ManaUnit::new(ManaType::Blue, source, false, restrictions);
            let json = serde_json::to_value(&unit).unwrap();
            assert_eq!(
                json["restrictions"][0]["OnlyForTypeSpellsOrAbilities"]["ability"],
                serde_json::to_value(scope).unwrap()
            );
            assert_eq!(serde_json::from_value::<ManaUnit>(json).unwrap(), unit);
            units.push((unit, scope == AbilityActivationScope::AnyNonSpellPayment));
        }
        let restored_restrictions =
            crate::game::effects::mana::resolve_restrictions(&[legacy_definition], &state, source);
        assert_eq!(legacy_unit.restrictions, units[1].0.restrictions);
        assert_eq!(restored_restrictions, units[1].0.restrictions);
        units.push((legacy_unit, false));

        let one_blue = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        };
        let instant = SpellMeta {
            types: vec!["Instant".to_string()],
            subtypes: vec![],
            keyword_kinds: vec![],
            cast_origin: None,
            mana_value: None,
            color_count: None,
            colors: vec![],
            has_x_in_cost: false,
            total_cost_x: CostXSymbol::Absent,
            is_face_down: false,
            cant_spend_mana: false,
            spend_only_on_x_colors: None,
            spend_only_on_x_generic_count: 0,
            caster_relation: Default::default(),
            has_no_abilities: false,
            was_kicked: KickerStatus::NotKicked,
        };
        let artifact = SpellMeta {
            types: vec!["Artifact".to_string()],
            subtypes: vec![],
            keyword_kinds: vec![],
            cast_origin: None,
            mana_value: None,
            color_count: None,
            colors: vec![],
            has_x_in_cost: false,
            total_cost_x: CostXSymbol::Absent,
            is_face_down: false,
            cant_spend_mana: false,
            spend_only_on_x_colors: None,
            spend_only_on_x_generic_count: 0,
            caster_relation: Default::default(),
            has_no_abilities: false,
            was_kicked: KickerStatus::NotKicked,
        };
        let creature_types = ["Creature".to_string()];
        let activation = PaymentContext::Activation {
            source_types: &creature_types,
            source_subtypes: &[],
            ability_tag: None,
            granted_mana_spending: None,
            mana_color_constraint: crate::types::mana::ActivationManaColorConstraint::Unrestricted,
        };
        for (unit, allows_other_payments) in units {
            let mut pool = ManaPool::default();
            pool.add(unit);
            let can_pay = |context: PaymentContext<'_>| {
                can_pay_for_spell(
                    &pool,
                    &one_blue,
                    Some(&context),
                    crate::types::mana::CostPermissionContext::default(),
                )
            };
            assert!(can_pay(PaymentContext::Spell(&artifact)));
            assert!(!can_pay(PaymentContext::Spell(&instant)));
            assert!(can_pay(activation));
            assert_eq!(can_pay(PaymentContext::Effect), allows_other_payments);
            assert_eq!(
                can_pay(PaymentContext::SpecialAction {
                    action: SpecialAction::UnlockDoor,
                    cost_x: CostXSymbol::Absent
                }),
                allows_other_payments,
            );
            assert_eq!(
                can_pay(PaymentContext::SpecialAction {
                    action: SpecialAction::TurnFaceUp,
                    cost_x: CostXSymbol::Absent
                }),
                allows_other_payments,
            );
        }
    }

    /// CR 106.6: Hydraulic Helper end-to-end through GameScenario + GameRunner —
    /// the restricted `{U}` ("can't be spent to cast a nonartifact spell") MUST
    /// remain spendable to ACTIVATE AN ABILITY. The restricted mana is seeded
    /// into the pool and a `{U}`-cost activated ability is driven through the real
    /// activation pipeline: the `AbilityActivation` driver finalizes the cost at
    /// `WaitingFor::ManaPayment` via `PassPriority`, which the engine accepts only
    /// if the pool can pay — i.e. only if the restriction permits ability
    /// activation.
    ///
    /// Discriminating: with the buggy `OnlyForSpellType("Artifact")` lowering,
    /// `allows_activation` returns false, `PassPriority` errors, and the driver's
    /// `.expect("finalizing the ability's mana payment must be accepted")` panics
    /// — the test fails. The legacy `Any` scope used in this fixture still lets
    /// the ability resolve and gain the life this asserts.
    #[test]
    fn hydraulic_helper_restricted_mana_activates_ability_through_pipeline() {
        use crate::game::scenario::GameScenario;
        use crate::types::mana::AbilityActivationScope;
        use crate::types::player::PlayerId;

        let p0 = PlayerId(0);
        let mut scenario = GameScenario::new_n_player(2, 42);
        // A permanent with a {U}-cost activated ability (no tap, no targets).
        let sink = scenario
            .add_creature_from_oracle(p0, "Mana Sink", 1, 1, "{U}: You gain 1 life.")
            .id();
        // Seed the legacy form of Hydraulic Helper's restricted {U} into P0's pool.
        scenario.with_mana_pool(
            p0,
            vec![ManaUnit {
                color: ManaType::Blue,
                source_id: ObjectId(9999),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![ManaRestriction::OnlyForTypeSpellsOrAbilities {
                    spell_type: "Artifact".to_string(),
                    ability: AbilityActivationScope::Any,
                }],
                grants: vec![],
                expiry: None,
            }],
        );

        let mut runner = scenario.build();
        let life_before = runner.life(p0);
        // Drives announce → ManaPayment (PassPriority pays the {U} from the
        // restricted pool) → resolve. Panics if the restricted mana cannot pay.
        runner.activate(sink, 0).resolve();
        assert_eq!(
            runner.life(p0),
            life_before + 1,
            "restricted {{U}} must remain spendable to activate an ability (CR 106.6); \
             the ability resolved only because the mana paid its cost"
        );
    }

    #[test]
    fn can_pay_for_spell_respects_flashback_keyword_restriction() {
        let mut pool = ManaPool::default();
        pool.add(ManaUnit {
            color: ManaType::Colorless,
            source_id: ObjectId(1),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![ManaRestriction::OnlyForSpellWithKeywordKind(
                crate::types::keywords::KeywordKind::Flashback,
            )],
            grants: vec![],
            expiry: None,
        });

        let cost = ManaCost::Cost {
            shards: vec![],
            generic: 1,
        };

        let flashback_spell = SpellMeta {
            types: vec!["Instant".to_string()],
            subtypes: vec![],
            keyword_kinds: vec![crate::types::keywords::KeywordKind::Flashback],
            cast_origin: Some(crate::types::zones::CastProvenance::Zone(
                crate::types::zones::Zone::Graveyard,
            )),
            mana_value: None,
            color_count: None,
            colors: vec![],
            has_x_in_cost: false,
            total_cost_x: CostXSymbol::Absent,
            is_face_down: false,
            cant_spend_mana: false,
            spend_only_on_x_colors: None,
            spend_only_on_x_generic_count: 0,
            caster_relation: Default::default(),
            has_no_abilities: false,
            was_kicked: KickerStatus::NotKicked,
        };
        let flashback_ctx = PaymentContext::Spell(&flashback_spell);
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            Some(&flashback_ctx),
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));

        let normal_spell = SpellMeta {
            types: vec!["Instant".to_string()],
            subtypes: vec![],
            keyword_kinds: vec![],
            cast_origin: Some(crate::types::zones::CastProvenance::Zone(
                crate::types::zones::Zone::Hand,
            )),
            mana_value: None,
            color_count: None,
            colors: vec![],
            has_x_in_cost: false,
            total_cost_x: CostXSymbol::Absent,
            is_face_down: false,
            cant_spend_mana: false,
            spend_only_on_x_colors: None,
            spend_only_on_x_generic_count: 0,
            caster_relation: Default::default(),
            has_no_abilities: false,
            was_kicked: KickerStatus::NotKicked,
        };
        let normal_ctx = PaymentContext::Spell(&normal_spell);
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            Some(&normal_ctx),
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    #[test]
    fn can_pay_for_spell_respects_flashback_zone_restriction() {
        let mut pool = ManaPool::default();
        pool.add(ManaUnit {
            color: ManaType::Colorless,
            source_id: ObjectId(1),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![ManaRestriction::OnlyForSpellWithKeywordKindFromZone(
                crate::types::keywords::KeywordKind::Flashback,
                crate::types::zones::Zone::Graveyard,
            )],
            grants: vec![],
            expiry: None,
        });

        let cost = ManaCost::Cost {
            shards: vec![],
            generic: 1,
        };

        let graveyard_flashback_spell = SpellMeta {
            types: vec!["Instant".to_string()],
            subtypes: vec![],
            keyword_kinds: vec![crate::types::keywords::KeywordKind::Flashback],
            cast_origin: Some(crate::types::zones::CastProvenance::Zone(
                crate::types::zones::Zone::Graveyard,
            )),
            mana_value: None,
            color_count: None,
            colors: vec![],
            has_x_in_cost: false,
            total_cost_x: CostXSymbol::Absent,
            is_face_down: false,
            cant_spend_mana: false,
            spend_only_on_x_colors: None,
            spend_only_on_x_generic_count: 0,
            caster_relation: Default::default(),
            has_no_abilities: false,
            was_kicked: KickerStatus::NotKicked,
        };
        let gy_ctx = PaymentContext::Spell(&graveyard_flashback_spell);
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            Some(&gy_ctx),
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));

        let hand_flashback_spell = SpellMeta {
            types: vec!["Instant".to_string()],
            subtypes: vec![],
            keyword_kinds: vec![crate::types::keywords::KeywordKind::Flashback],
            cast_origin: Some(crate::types::zones::CastProvenance::Zone(
                crate::types::zones::Zone::Hand,
            )),
            mana_value: None,
            color_count: None,
            colors: vec![],
            has_x_in_cost: false,
            total_cost_x: CostXSymbol::Absent,
            is_face_down: false,
            cant_spend_mana: false,
            spend_only_on_x_colors: None,
            spend_only_on_x_generic_count: 0,
            caster_relation: Default::default(),
            has_no_abilities: false,
            was_kicked: KickerStatus::NotKicked,
        };
        let hand_ctx = PaymentContext::Spell(&hand_flashback_spell);
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            Some(&hand_ctx),
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    #[test]
    fn any_type_pays_colorless_with_real_colored_mana_but_any_color_does_not() {
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Colorless],
            generic: 0,
        };
        let pool = pool_with(&[(ManaType::Blue, 1)]);
        for (permission, payable) in [
            (None, false),
            (Some(ManaSpendPermission::AnyColor.into()), false),
            (Some(ManaSpendPermission::AnyTypeOrColor.into()), true),
        ] {
            let permissions = crate::types::mana::CostPermissionContext {
                mana_spend_permission: permission,
                ..Default::default()
            };
            assert_eq!(can_pay_for_spell(&pool, &cost, None, permissions), payable);
            assert_eq!(
                matches!(
                    reduce_cost_by_pool(&pool, &cost, None, permission, None),
                    ManaCost::NoCost
                ),
                payable
            );
            let mut paid_pool = pool.clone();
            let paid = pay_cost_with_demand(&mut paid_pool, &cost, None, None, permission);
            assert_eq!(paid.is_ok(), payable);
            if let Ok((spent, life)) = paid {
                assert_eq!(
                    spent[0].color,
                    ManaType::Blue,
                    "the actual spent type is unchanged"
                );
                assert!(life.is_empty());
                assert!(paid_pool.is_empty());
            } else {
                assert_eq!(paid_pool.total(), 1, "rejected payment remains atomic");
            }
        }
    }

    #[test]
    fn any_type_does_not_supply_snow_or_turn_convoke_into_colorless_mana() {
        let permission = Some(ManaSpendPermission::AnyTypeOrColor.into());
        let mut ordinary = pool_with(&[(ManaType::Blue, 1)]);
        let snow = ManaCost::Cost {
            shards: vec![ManaCostShard::Snow],
            generic: 0,
        };
        assert!(pay_cost_with_demand(&mut ordinary, &snow, None, None, permission).is_err());
        for color in [ManaType::Colorless, ManaType::Blue] {
            let mut convoke = ManaPool::default();
            convoke.add(ManaUnit::convoke_payment(color, ObjectId(1)));
            let cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Colorless],
                generic: 0,
            };
            assert!(pay_cost_with_demand(&mut convoke, &cost, None, None, permission).is_err());
        }
    }

    #[test]
    fn can_pay_any_color_allows_wrong_color_mana() {
        // CR 609.4b: With any_color=true, green mana can pay for a white cost.
        let mut pool = ManaPool::default();
        pool.add(ManaUnit {
            color: ManaType::Green,
            source_id: ObjectId(1),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![],
            grants: vec![],
            expiry: None,
        });
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        };
        // Without any_color, can't pay white with green
        assert!(!can_pay(&pool, &cost));
        // With any_color, can pay white with green
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: Some(ManaSpendPermission::AnyColor.into()),
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    /// CR 106.6: an activation's own chosen-color rider is checked against the
    /// actual unit before any "spend as though" permission. A blue unit cannot
    /// pay Throne of Eldraine's draw ability after red was chosen, even when an
    /// outside effect would otherwise let blue mana pay a red cost.
    #[test]
    fn chosen_color_activation_rider_rejects_off_color_even_with_any_color() {
        let source_types = vec!["Artifact".to_string()];
        let source_subtypes = Vec::new();
        let context = PaymentContext::Activation {
            source_types: &source_types,
            source_subtypes: &source_subtypes,
            ability_tag: None,
            granted_mana_spending: None,
            mana_color_constraint: crate::types::mana::ActivationManaColorConstraint::Only(
                ManaColor::Red,
            ),
        };
        let blue_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        };
        let as_though_any_color = crate::types::mana::CostPermissionContext {
            mana_spend_permission: Some(ManaSpendPermission::AnyColor.into()),
            ..crate::types::mana::CostPermissionContext::default()
        };
        assert!(
            !can_pay_for_spell(
                &pool_with(&[(ManaType::Blue, 1)]),
                &blue_cost,
                Some(&context),
                as_though_any_color,
            ),
            "an as-though permission must not change blue's actual mana color"
        );
        assert!(
            can_pay_for_spell(
                &pool_with(&[(ManaType::Red, 1)]),
                &blue_cost,
                Some(&context),
                as_though_any_color,
            ),
            "a red unit remains eligible before the as-though permission matches the shard"
        );
    }

    #[test]
    fn pay_cost_any_color_spends_available_mana() {
        // CR 609.4b: pay_cost_with_demand with any_color uses available mana for colored costs.
        let mut pool = ManaPool::default();
        pool.add(ManaUnit {
            color: ManaType::Red,
            source_id: ObjectId(1),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![],
            grants: vec![],
            expiry: None,
        });
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        };
        let result = pay_cost_with_demand(
            &mut pool,
            &cost,
            None,
            None,
            Some(ManaSpendPermission::AnyColor.into()),
        );
        assert!(result.is_ok());
        let (spent, _) = result.unwrap();
        assert_eq!(spent.len(), 1);
        assert_eq!(spent[0].color, ManaType::Red);
    }

    #[test]
    fn any_color_does_not_let_generic_convoke_pay_colorless_symbol() {
        let mut pool = ManaPool::default();
        pool.add(ManaUnit::convoke_payment(ManaType::Colorless, ObjectId(1)));
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Colorless],
            generic: 0,
        };

        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: Some(ManaSpendPermission::AnyColor.into()),
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
        assert!(pay_cost_with_demand(
            &mut pool,
            &cost,
            None,
            None,
            Some(ManaSpendPermission::AnyColor.into())
        )
        .is_err());
    }

    #[test]
    fn generic_convoke_payment_still_pays_generic_cost() {
        let mut pool = ManaPool::default();
        pool.add(ManaUnit::convoke_payment(ManaType::Colorless, ObjectId(1)));
        let cost = ManaCost::Cost {
            shards: vec![],
            generic: 1,
        };

        assert!(can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: Some(ManaSpendPermission::AnyColor.into()),
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
        let (spent, _) = pay_cost_with_demand(
            &mut pool,
            &cost,
            None,
            None,
            Some(ManaSpendPermission::AnyColor.into()),
        )
        .unwrap();
        assert_eq!(spent.len(), 1);
        assert!(spent[0].is_convoke_payment());
    }

    #[test]
    fn any_color_does_not_change_colored_convoke_payment_color() {
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        };

        let mut only_convoke = ManaPool::default();
        only_convoke.add(ManaUnit::convoke_payment(ManaType::Green, ObjectId(1)));
        assert!(!can_pay_for_spell(
            &only_convoke,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: Some(ManaSpendPermission::AnyColor.into()),
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));

        let mut pool = ManaPool::default();
        pool.add(ManaUnit::convoke_payment(ManaType::Green, ObjectId(1)));
        pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(2),
            false,
            Vec::new(),
        ));

        assert!(can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: Some(ManaSpendPermission::AnyColor.into()),
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
        let (spent, _) = pay_cost_with_demand(
            &mut pool,
            &cost,
            None,
            None,
            Some(ManaSpendPermission::AnyColor.into()),
        )
        .unwrap();
        assert_eq!(spent.len(), 1);
        assert!(!spent[0].is_convoke_payment());
        assert!(pool.units().any(|unit| unit.is_convoke_payment()));
    }

    /// CR 107.4f + CR 118.3: Phyrexian Metamorph scenario — {3}{U/P} with only
    /// 3 Blue available. Greedy mana-first for the Phyrexian shard would spend 1U
    /// leaving only 2U for generic 3 (fail). The deferred approach recognizes that
    /// paying life for {U/P} leaves the full 3U for generic (success).
    #[test]
    fn can_pay_phyrexian_defers_to_life_when_mana_needed_for_generic() {
        let pool = pool_with(&[(ManaType::Blue, 3)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianBlue],
            generic: 3,
        };
        // With life budget, payable: 3U covers generic, 2 life covers {U/P}.
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 1,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
        // Without life budget and only 3 mana for a 4-mana effective cost: unpayable.
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    /// CR 107.4f: When the pool has surplus mana beyond generic, prefer mana for
    /// Phyrexian shards (preserves life).
    #[test]
    fn can_pay_phyrexian_prefers_mana_when_pool_has_surplus() {
        let pool = pool_with(&[(ManaType::Blue, 4)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianBlue],
            generic: 3,
        };
        // 4U covers both: 1U for {U/P} + 3U for generic. Life not needed.
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    /// CR 107.4f: Dismember scenario — {1}{B/P}{B/P} with 2 Swamps (2B).
    /// One Phyrexian shard can be paid with mana (surplus: 2 > 1), the second
    /// must use life (remaining 1 = generic 1, no surplus).
    #[test]
    fn can_pay_multi_phyrexian_defers_second_shard_to_life() {
        let pool = pool_with(&[(ManaType::Black, 2)]);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianBlack, ManaCostShard::PhyrexianBlack],
            generic: 1,
        };
        // 2B + 2 life: 1B for first {B/P}, life for second {B/P}, 1B for generic.
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 1,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
        // 2B + 0 life: 1B for first {B/P}, no life for second → still needs 1B
        // for generic but only 1B left → can't cover both second shard and generic.
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    /// CR 107.4f: Dismember with 0 mana — needs at least 1 mana for generic
    /// regardless of life budget.
    #[test]
    fn can_pay_multi_phyrexian_still_requires_generic_mana() {
        let pool = ManaPool::default();
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianBlack, ManaCostShard::PhyrexianBlack],
            generic: 1,
        };
        // Even with enough life for both Phyrexian shards, generic 1 is unpayable.
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 5,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    /// CR 107.4f: Gitaxian Probe {U/P} with 0 mana is payable with life alone.
    #[test]
    fn can_pay_phyrexian_no_generic_life_only() {
        let pool = ManaPool::default();
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::PhyrexianBlue],
            generic: 0,
        };
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 1,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            None,
            crate::types::mana::CostPermissionContext {
                mana_spend_permission: None,
                max_life: 0,
                life_colors: crate::types::mana::LifePaymentColors::EMPTY
            }
        ));
    }

    /// `refill_infinite_mana` is the debug "infinite mana" building block. It must
    /// seed every flagged player's pool to `INFINITE_MANA_PER_TYPE` units of each
    /// of the six mana types, restore that cap after a spend without unbounded
    /// growth (idempotent), no-op when no player is flagged, and never touch an
    /// unflagged player.
    #[test]
    fn refill_infinite_mana_seeds_tops_up_and_isolates_players() {
        let mut state = GameState::new_two_player(0);
        let p1 = state.players[1].id;

        // No player flagged → cheap no-op.
        refill_infinite_mana(&mut state);
        assert!(state.players[0].mana_pool.is_empty());

        // A loop's Mana marks alone refill nothing: the pool holds what the repetitions added.
        let p0 = state.players[0].id;
        state.mark_unbounded_loop(p0, &infinite_mana_axes(p0), &infinite_mana_axes(p0));
        refill_infinite_mana(&mut state);
        assert!(state.players[0].mana_pool.is_empty());

        // Flag P0 → seeded to the cap for each of the six types; P1 untouched.
        state.debug_infinite_mana.insert(state.players[0].id);
        refill_infinite_mana(&mut state);
        for color in ManaType::ALL {
            let n = state.players[0]
                .mana_pool
                .units()
                .filter(|u| u.color == color)
                .count();
            assert_eq!(n, INFINITE_MANA_PER_TYPE, "{color:?} seeded to cap");
        }
        let p1_pool = state.players.iter().find(|p| p.id == p1).unwrap();
        assert!(p1_pool.mana_pool.is_empty(), "unflagged player untouched");

        // Spend two units, refill restores to the cap — idempotent, no growth.
        assert!(state.players[0].mana_pool.spend(ManaType::White).is_some());
        assert!(state.players[0].mana_pool.spend(ManaType::Green).is_some());
        refill_infinite_mana(&mut state);
        let total: usize = ManaType::ALL
            .iter()
            .map(|&c| {
                state.players[0]
                    .mana_pool
                    .units()
                    .filter(|u| u.color == c)
                    .count()
            })
            .sum();
        assert_eq!(
            total,
            INFINITE_MANA_PER_TYPE * ManaType::ALL.len(),
            "topped back up to cap with no unbounded growth"
        );
    }

    /// The `SetInfiniteMana` debug handler must record the player's six Mana axes
    /// in `unbounded_resources` and seed the pool immediately on enable (so the
    /// next affordability probe reads full), and clear the entry on disable.
    #[test]
    fn set_infinite_mana_handler_toggles_flag_and_seeds() {
        use crate::game::engine_debug::apply_debug_action;
        use crate::types::actions::DebugAction;

        let mut state = GameState::new_two_player(0);
        let p0 = state.players[0].id;
        let mut events = Vec::new();

        apply_debug_action(
            &mut state,
            p0,
            DebugAction::SetInfiniteMana {
                player_id: p0,
                enabled: true,
            },
            &mut events,
        )
        .expect("enable infinite mana");
        // The toggle records all six Mana axes for P0 (membership read adapted).
        let p0_axes = state
            .unbounded_resources
            .get(&p0)
            .expect("P0 marked unbounded on enable");
        for axis in infinite_mana_axes(p0) {
            assert!(p0_axes.contains(&axis), "{axis:?} recorded on enable");
        }
        for color in ManaType::ALL {
            assert!(
                state.players[0].mana_pool.units().any(|u| u.color == color),
                "{color:?} seeded on enable"
            );
        }
        assert!(
            state.debug_infinite_mana.contains(&p0),
            "SetInfiniteMana enable must record the CR 500.5 debug carve-out marker"
        );

        apply_debug_action(
            &mut state,
            p0,
            DebugAction::SetInfiniteMana {
                player_id: p0,
                enabled: false,
            },
            &mut events,
        )
        .expect("disable infinite mana");
        assert!(!state.unbounded_resources.contains_key(&p0));
        assert!(
            !state.debug_infinite_mana.contains(&p0),
            "SetInfiniteMana disable must remove the marker"
        );
    }

    /// Mana byte-preservation regression (PR-6 lead item #2 + plan tests 2/3).
    ///
    /// The refill gate triggers on the `Mana` axes of the player's own pool, here all six types,
    /// and tops each up to the cap — and a NON-mana axis must NOT cause any top-up.
    ///
    /// REVERT-PROBE (non-mana axis): broaden the gate to `!axes.is_empty()` →
    /// the `TokensCreated`-only player tops up → the empty-pool assertion fails.
    #[test]
    fn refill_infinite_mana_gated_on_mana_axis_only() {
        let mut state = GameState::new_two_player(0);
        let p0 = state.players[0].id;
        let p1 = state.players[1].id;

        // P0 marked with the six Mana axes → all six colors seeded to the cap.
        state.mark_unbounded_loop(p0, &infinite_mana_axes(p0), &infinite_mana_axes(p0));
        // P1 marked with ONLY a non-mana axis → must never receive mana.
        state.mark_unbounded_loop(
            p1,
            &[ResourceAxis::TokensCreated],
            &[ResourceAxis::TokensCreated],
        );
        state.debug_infinite_mana.extend([p0, p1]);

        refill_infinite_mana(&mut state);

        for color in ManaType::ALL {
            let n = state.players[0]
                .mana_pool
                .units()
                .filter(|u| u.color == color)
                .count();
            assert_eq!(n, INFINITE_MANA_PER_TYPE, "{color:?} seeded for mana axis");
        }
        let p1_pool = state.players.iter().find(|p| p.id == p1).unwrap();
        assert!(
            p1_pool.mana_pool.is_empty(),
            "a non-mana unbounded axis must not trigger any mana top-up"
        );
    }

    /// PLAN test 2 — subset-axis refill. An exempt player whose only recorded axis for their own
    /// pool is colorless must be topped up with COLORLESS ONLY (CR 106.1b + CR 106.4).
    ///
    /// REVERT-PROBE: restoring the pre-fix body (iterate `ManaType::ALL`
    /// instead of the recorded `colors`) seeds all six colors → the
    /// "no White/…/Green" assertions below FAIL. This test discriminates the fix.
    #[test]
    fn refill_infinite_mana_subset_axis_refills_only_recorded_color() {
        let mut state = GameState::new_two_player(0);
        let p0 = state.players[0].id;

        state.mark_unbounded_loop(
            p0,
            &[
                ResourceAxis::Mana(p0, ManaType::Colorless),
                ResourceAxis::Mana(state.players[1].id, ManaType::Blue),
            ],
            &[],
        );
        state.debug_infinite_mana.insert(p0);
        refill_infinite_mana(&mut state);

        let count_of = |color: ManaType| {
            state.players[0]
                .mana_pool
                .units()
                .filter(|u| u.color == color)
                .count()
        };
        assert_eq!(
            count_of(ManaType::Colorless),
            INFINITE_MANA_PER_TYPE,
            "colorless topped up to the cap"
        );
        for color in [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ] {
            assert_eq!(
                count_of(color),
                0,
                "{color:?} must NOT be fabricated for a colorless-only loop"
            );
        }
    }

    /// PLAN test 3 — debug-toggle regression guard. Recording all six
    /// `infinite_mana_axes` (the developer infinite-mana toggle) must STILL top up
    /// all six colors to the cap: the subset fix must not over-narrow the toggle.
    ///
    /// REVERT-PROBE: this test PASSES on both the pre-fix and post-fix bodies (both
    /// produce all six for the all-six axis set) — it is the guard that the fix did
    /// not regress the debug path, paired with the discriminating subset test above.
    #[test]
    fn refill_infinite_mana_all_six_axes_still_refills_all_colors() {
        let mut state = GameState::new_two_player(0);
        let p0 = state.players[0].id;

        state.mark_unbounded_loop(p0, &infinite_mana_axes(p0), &infinite_mana_axes(p0));
        state.debug_infinite_mana.insert(p0);
        refill_infinite_mana(&mut state);

        for color in ManaType::ALL {
            let n = state.players[0]
                .mana_pool
                .units()
                .filter(|u| u.color == color)
                .count();
            assert_eq!(
                n, INFINITE_MANA_PER_TYPE,
                "{color:?} still seeded to the cap for the all-six debug toggle"
            );
        }
    }
}

/// PR-7 4d-ii — `select_convoke_taps` is the SINGLE convoke-selection authority shared by
/// `resolve_pin(ConvokeTaps)` and the recast injector. These prove it is deterministic
/// (canonical lowest-ObjectId-per-color, CR 702.51b) and fail-closed (`None` = UnpayableConvoke).
#[cfg(test)]
mod convoke_selection_tests {
    use super::{select_convoke_taps, ConvokeTapOrder};
    use crate::game::scenario::GameScenario;
    use crate::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};
    use crate::types::phase::Phase;
    use crate::types::player::PlayerId;

    const P0: PlayerId = PlayerId(0);

    /// Build P0 with `n` untapped GREEN 1/1 creatures on the battlefield; return their ids
    /// (ascending). Empty pool ⇒ convoke is the only payment source.
    fn green_board(
        n: usize,
    ) -> (
        crate::types::game_state::GameState,
        Vec<crate::types::identifiers::ObjectId>,
    ) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mut ids = Vec::new();
        for _ in 0..n {
            ids.push(scenario.add_creature(P0, "Saproling", 1, 1).id());
        }
        let mut runner = scenario.build();
        for &id in &ids {
            runner.state_mut().objects.get_mut(&id).unwrap().color = vec![ManaColor::Green];
        }
        (runner.state().clone(), ids)
    }

    #[test]
    fn single_green_pip_taps_exactly_one_lowest_id() {
        let (state, ids) = green_board(3);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        };
        let taps = select_convoke_taps(&state, P0, &cost, ConvokeTapOrder::Canonical)
            .expect("payable via convoke");
        assert_eq!(
            taps.len(),
            1,
            "{{G}} needs exactly one tap, not a whole board"
        );
        assert_eq!(
            taps[0].0, ids[0],
            "CR 702.51b: canonical lowest-ObjectId first"
        );
        assert_eq!(
            taps[0].1,
            ManaType::Green,
            "the tapped green creature pays the {{G}} pip"
        );
    }

    #[test]
    fn generic_plus_green_taps_two_deterministically() {
        let (state, ids) = green_board(3);
        // {1}{G}: one green for the pip + one colorless for the generic.
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        };
        let taps = select_convoke_taps(&state, P0, &cost, ConvokeTapOrder::Canonical)
            .expect("payable via convoke");
        assert_eq!(taps.len(), 2, "{{1}}{{G}} needs two taps");
        assert_eq!(
            taps[0],
            (ids[0], ManaType::Green),
            "green pip first, lowest id"
        );
        assert_eq!(
            taps[1],
            (ids[1], ManaType::Colorless),
            "generic paid by next lowest id"
        );
    }

    #[test]
    fn no_untapped_creature_is_unpayable() {
        // Zero creatures ⇒ a colored {G} pip can't be covered ⇒ None (⇒ UnpayableConvoke).
        let (state, _ids) = green_board(0);
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        };
        assert!(
            select_convoke_taps(&state, P0, &cost, ConvokeTapOrder::Canonical).is_none(),
            "no untapped green creature ⇒ fail-closed None (UnpayableConvoke)"
        );
    }

    #[test]
    fn insufficient_creatures_for_generic_is_unpayable() {
        // Cost {2} generic but only one creature ⇒ while-loop exhausts candidates ⇒ None.
        let (state, _ids) = green_board(1);
        let cost = ManaCost::Cost {
            shards: vec![],
            generic: 2,
        };
        assert!(
            select_convoke_taps(&state, P0, &cost, ConvokeTapOrder::Canonical).is_none(),
            "one creature can't cover {{2}} ⇒ fail-closed None"
        );
    }

    /// Build P0 with one NONTOKEN green creature (added first ⇒ lowest ObjectId) plus
    /// `n_tokens` green TOKEN creatures (added after ⇒ higher ids). Returns
    /// `(state, nontoken_id, token_ids ascending)`. The is_token asymmetry is what the two
    /// `ConvokeTapOrder` modes discriminate on.
    fn mixed_token_board(
        n_tokens: usize,
    ) -> (
        crate::types::game_state::GameState,
        crate::types::identifiers::ObjectId,
        Vec<crate::types::identifiers::ObjectId>,
    ) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        // The stable "engine" permanent — added first, so it holds the LOWEST ObjectId.
        let nontoken = scenario.add_creature(P0, "Engine Creature", 1, 1).id();
        let token_ids: Vec<_> = (0..n_tokens)
            .map(|_| scenario.add_creature(P0, "Saproling", 1, 1).id())
            .collect();
        let mut runner = scenario.build();
        {
            let o = runner.state_mut().objects.get_mut(&nontoken).unwrap();
            o.color = vec![ManaColor::Green];
            o.is_token = false;
        }
        for &id in &token_ids {
            let o = runner.state_mut().objects.get_mut(&id).unwrap();
            o.color = vec![ManaColor::Green];
            o.is_token = true;
        }
        (runner.state().clone(), nontoken, token_ids)
    }

    /// The MODE DISCRIMINATOR: on a board with a lower-ObjectId nontoken engine and higher-id
    /// green fodder tokens, `Canonical` taps the nontoken (lowest id) while
    /// `DetectionFodderFirst` taps a token — proving the enum's two variants diverge. This is
    /// the seam that suppresses the CR 733.2a object-growth offer when it picks the engine.
    /// Revert-probe: deleting the `DetectionFodderFirst` sort arm (falling back to lowest-id)
    /// FLIPS `fodder` from the token to the nontoken ⇒ the `assert_ne!` + fodder assertion fail.
    #[test]
    fn fodder_first_prefers_token_over_lower_id_nontoken() {
        let (state, nontoken, tokens) = mixed_token_board(2);
        // Non-vacuity self-check: the nontoken engine is the LOWEST id, so the modes MUST
        // diverge (a same-order fixture would make this discriminator vacuous).
        assert!(
            nontoken.0 < tokens[0].0,
            "fixture: the nontoken engine must hold the lowest ObjectId ({} < {})",
            nontoken.0,
            tokens[0].0
        );
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        };

        // Canonical: lowest ObjectId wins ⇒ taps the NONTOKEN engine (byte-unchanged behavior).
        let canon = select_convoke_taps(&state, P0, &cost, ConvokeTapOrder::Canonical)
            .expect("payable via convoke");
        assert_eq!(
            canon,
            vec![(nontoken, ManaType::Green)],
            "Canonical taps the lowest-id creature (the nontoken engine)"
        );

        // DetectionFodderFirst: newest token first, nontokens by ascending id ⇒ taps the
        // highest-id TOKEN, never the lower-id nontoken engine.
        let fodder = select_convoke_taps(&state, P0, &cost, ConvokeTapOrder::DetectionFodderFirst)
            .expect("payable via convoke");
        assert_eq!(
            fodder,
            vec![(*tokens.last().expect("fixture has tokens"), ManaType::Green)],
            "DetectionFodderFirst prefers a fodder token over the lower-id nontoken engine"
        );
        assert_ne!(
            fodder, canon,
            "the two modes MUST diverge on a mixed board (the mode discriminator)"
        );
    }

    /// Fail-closed / preference-with-fallback: `DetectionFodderFirst` is a preference, not a
    /// requirement. With ONLY a nontoken green creature (no fodder), it still pays via the
    /// engine — no payability regression (CR 702.51a: any legal untapped creature may convoke).
    #[test]
    fn fodder_first_falls_back_to_nontoken_when_no_fodder() {
        let (state, nontoken, tokens) = mixed_token_board(0);
        assert!(tokens.is_empty(), "fixture: no fodder tokens present");
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        };
        let taps = select_convoke_taps(&state, P0, &cost, ConvokeTapOrder::DetectionFodderFirst)
            .expect("fodder-first is preference-with-fallback: the nontoken still pays");
        assert_eq!(
            taps,
            vec![(nontoken, ManaType::Green)],
            "no fodder ⇒ fodder-first falls back to the nontoken (fail-closed, no payability loss)"
        );
    }
}
