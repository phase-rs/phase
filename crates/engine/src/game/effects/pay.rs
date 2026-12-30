use crate::game::costs::{self, PaymentFailure, PaymentOutcome};
use crate::game::quantity::resolve_quantity_with_targets;
use crate::game::targeting::resolve_effect_player_ref;
use crate::game::{casting, casting_costs};
use crate::types::ability::{is_pay_any_amount, AbilityCost, Effect};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    GameState, ManaAmountComposition, PayableResource, ResolutionPaymentOrigin, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::mana::{ManaCost, ManaCostShard};
use crate::types::player::PlayerId;

use super::{EffectError, ResolvedAbility};

/// CR 107.1c + CR 107.14: Detect a "pay any amount of X" shape — the parser
/// emits `QuantityExpr::Ref { QuantityRef::Variable { name: "X" } }` for
/// these prompts (Galvanic Discharge, etc.). A fixed or dynamic reference
/// (e.g., `Fixed { 2 }` or `Power { CostPaidObject }`) is paid unconditionally.
/// CR 119.4a + CR 810.9a: max payable for "pay any amount of life" is the
/// TEAM total; guard on team_life (a member may be individually <= 0 while
/// the team is positive, CR 810.9 — life loss lands on each Player::life
/// individually), clamped to 0 when a CantLoseLife / can't-pay-life lock
/// applies. Shared by the resolution prompt below and the pre-entry prompt
/// (`replacement::as_enters_pay_terms`).
pub(crate) fn max_pay_any_life_amount(state: &GameState, payer: PlayerId) -> u32 {
    let team_life = crate::game::players::team_life_total(state, payer);
    if team_life > 0 && crate::game::life_costs::can_pay_life_cost(state, payer, 1) {
        u32::try_from(team_life).unwrap_or(0)
    } else {
        0
    }
}

/// CR 118.1 + CR 119.4b: Resolve the life-payment channel owned by a concrete
/// `PayCost`. `None` means this cost has no life-payment component; `Some(0)`
/// is a completed, always-legal zero-life payment and must remain distinct.
fn paid_life_amount_for_cost(
    state: &GameState,
    ability: &ResolvedAbility,
    cost: &AbilityCost,
) -> Option<u32> {
    match cost {
        AbilityCost::PayLife { amount } => Some(
            u32::try_from(resolve_quantity_with_targets(state, amount, ability).max(0))
                .unwrap_or(0),
        ),
        AbilityCost::Composite { costs } => {
            let mut total: Option<u32> = None;
            for cost in costs {
                if let Some(amount) = paid_life_amount_for_cost(state, ability, cost) {
                    total = Some(total.unwrap_or(0).saturating_add(amount));
                }
            }
            total
        }
        _ => None,
    }
}

/// CR 118.1 + CR 119.4b: Record the resolved life-payment amount before a
/// cost can pause. The cloned ability is the continuation authority for both
/// ordinary cost choices and `ManaAbilityResume::EffectPayCost` roots.
fn prepare_pay_cost_life_amount(
    state: &GameState,
    ability: &mut ResolvedAbility,
    cost: &AbilityCost,
) {
    if ability.context.pay_cost_paid_life_amount.is_none() {
        let paid_life_amount = paid_life_amount_for_cost(state, ability, cost);
        ability.context.pay_cost_paid_life_amount = paid_life_amount;
    }
}

/// CR 118.1 + CR 608.2h: the cost of a `PayCost` whose mana base is paid once
/// per counted object ("pay {1} for each artifact they control"), counted now
/// for `payer`. `None` when there is no such count: no scale, a base that isn't
/// mana, or a scale that still carries the engine's X for an amount the payer
/// chooses (CR 107.1c).
pub(crate) fn counted_payment_cost(
    state: &GameState,
    ability: &ResolvedAbility,
    payer: PlayerId,
) -> Option<AbilityCost> {
    let Effect::PayCost {
        cost: AbilityCost::Mana { cost: base },
        scale: Some(times),
        ..
    } = &ability.effect
    else {
        return None;
    };
    if times.contains_x() {
        return None;
    }
    let mut payment_ability = ability.clone();
    payment_ability.controller = payer;
    let times = resolve_quantity_with_targets(state, times, &payment_ability).max(0);
    Some(AbilityCost::Mana {
        cost: scale_mana_cost(base, u32::try_from(times).unwrap_or(0)),
    })
}

/// CR 608.2g + CR 608.2h: a counted payment is counted once, as it is offered.
/// The payer may activate mana abilities before answering, and sacrificing a
/// Treasure for mana doesn't lower a cost paid "for each artifact they control".
pub(crate) fn fix_counted_payment_cost(state: &GameState, ability: &mut ResolvedAbility) {
    let Effect::PayCost { payer, .. } = &ability.effect else {
        return;
    };
    let Some(counted) = resolve_effect_player_ref(state, ability, payer)
        .and_then(|payer| counted_payment_cost(state, ability, payer))
    else {
        return;
    };
    if let Effect::PayCost { cost, scale, .. } = &mut ability.effect {
        *cost = counted;
        *scale = None;
    }
}

/// CR 118.1: Pay a cost as part of an effect resolution.
/// CR 117.1: Mana payment uses auto-tap + pool deduction.
/// CR 119.4: Paying life IS losing life — replacement effects and the
/// CantLoseLife lock both apply, routed via `life_costs::pay_life_as_cost`.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // CR 118.12: a drained latched remainder or a replayed staged root resumes a
    // choice already made. Taken once, so only this instruction — the chain's
    // head — skips the choice gate.
    let origin = std::mem::take(&mut state.resolving_head_payment_origin);
    let (cost, scale, payer_filter) = match &ability.effect {
        Effect::PayCost { cost, scale, payer } => (cost, scale, payer),
        _ => return Err(EffectError::MissingParam("PayCost".to_string())),
    };
    // CR 118.12 + CR 608.2c: make the failure signal resolution-local to THIS
    // `PayCost` instance. `cost_payment_failed_flag` is only ever SET on
    // failure; without clearing it here, a stale `true` left by an earlier,
    // unrelated resolution's unpayable cost would survive into this payment,
    // suppress the `optional_effect_performed` seed for a payment that
    // SUCCEEDED (`effects/mod.rs`'s mandatory-rider seed guards on
    // `!cost_payment_failed_flag`), and make a `Not { OptionalEffectPerformed }`
    // "If you can't" rider fire despite the cost having been paid (Greenbelt
    // Rampager bouncing after a successful {E}{E} payment, issue #4955 review).
    // Mirrors the established per-iteration clear in the repeated-payment
    // driver ("clear the resolution failure flag before THIS payment so a
    // prior iteration's failure can't be misread as this payment's outcome").
    state.cost_payment_failed_flag = false;
    let Some(payer) = resolve_effect_player_ref(state, ability, payer_filter) else {
        state.cost_payment_failed_flag = true;
        return Ok(());
    };
    let mut payment_ability = ability.clone();
    payment_ability.controller = payer;

    // CR 601.2h + CR 608.2c: a resolution-time Composite is staged before
    // any sub-cost can mutate canonical state. The transaction descriptor owns
    // the untouched base plus a replayable root; the ordinary authority below
    // runs only on its guarded shadow.
    if matches!(cost, AbilityCost::Composite { .. })
        && !state.payment_transaction_replay
        && state.payment_transaction.is_none()
    {
        // CR 118.12: a latched Composite remainder lives only on a transaction
        // shadow (a top-level Composite always stages, and a remainder exists
        // only after its root paused inside that transaction), so it is drained
        // under replay and never reaches `begin`, which would judge it fresh.
        if !origin.is_fresh_choice() {
            tracing::warn!(
                "a latched Composite PayCost head reached payment_transaction::begin; judging it fresh"
            );
        }
        debug_assert!(
            matches!(origin, ResolutionPaymentOrigin::FreshChoice),
            "a latched Composite head never opens a staged transaction"
        );
        return crate::game::payment_transaction::begin(state, ability, events);
    }

    // CR 118.1 + CR 118.5: Per-object scaled mana cost (was
    // `PaymentCost::ScaledMana`). `scale` is resolution-only metadata: the mana
    // `cost` base (which may carry colored pips) is multiplied by `times`; when
    // `times` resolves to 0 the scaled cost is `{0}` — paid trivially as a no-op
    // SUCCESS (the empty selection IS the acknowledgment), never a payment
    // failure. The concrete scaled `Mana` cost routes through the authority.
    if scale.is_some() {
        let AbilityCost::Mana { cost: base } = cost else {
            return Err(EffectError::InvalidParam(
                "PayCost.scale requires a Mana cost base".to_string(),
            ));
        };
        // A scale without X is a count, paid directly: a chosen set's TrackedSetSize
        // (Thelon's Curse, Magnetic Mountain, Mudslide, Dream Tides), or a printed
        // "for each" count (Overencumbered) when a remembered answer skipped the offer.
        let Some(scaled) = counted_payment_cost(state, ability, payer) else {
            // CR 107.1c + CR 118.1: a scale that still carries the engine's internal X
            // ("pay any amount of {R}") is a player-chosen multiplier — offer 0..=max and pay
            // base.scaled(n) on submit (engine_resolution_choices).
            let max = resolution_mana_per_unit_max(state, payer, ability.source_id, base);
            state.set_waiting_for(WaitingFor::PayAmountChoice {
                player: payer,
                resource: PayableResource::Mana {
                    base_cost: base.clone(),
                    composition: ManaAmountComposition::PerUnit,
                    turn_face_up: None,
                },
                min: 0,
                max,
                accumulated: 0,
                source_id: ability.source_id,
                pending_mana_ability: None,
            });
            return Ok(());
        };
        resolve_ability_cost_payment(state, &payment_ability, payer, &scaled, origin, events)?;
        return Ok(());
    }

    match cost {
        // CR 107.3a + CR 601.2b: A resolution-time mana cost with an unannounced
        // X (e.g. Well of Lost Dreams) prompts the payer for an amount before
        // payment. This X-prompt stays adapter-side — the authority pays a
        // concrete `Mana` cost only.
        AbilityCost::Mana { cost: mana_cost }
            if payment_ability.chosen_x.is_none() && casting_costs::cost_has_x(mana_cost) =>
        {
            match resolution_mana_x_max(state, payer, ability.source_id, mana_cost) {
                Some(max) => {
                    let max = trigger_event_amount_for_x_payment(state)
                        .map_or(max, |amount| max.min(amount));
                    state.set_waiting_for(WaitingFor::PayAmountChoice {
                        player: payer,
                        resource: PayableResource::Mana {
                            base_cost: mana_cost.clone(),
                            composition: ManaAmountComposition::ConcretizeX,
                            turn_face_up: None,
                        },
                        min: 0,
                        max,
                        accumulated: 0,
                        source_id: ability.source_id,
                        pending_mana_ability: None,
                    });
                }
                // CR 608.2d + CR 118.12: not even X=0 is payable — the
                // cost's fixed portion (colored/generic pips alongside X,
                // e.g. `{X}{W}` with no white available) can't be paid
                // regardless of what X is chosen, so there is no legal
                // amount to offer. Presenting a `[0, 0]` prompt here would
                // let the player "choose" an impossible option; fail the
                // payment outright instead, exactly like any other
                // unaffordable resolution-time cost.
                None => {
                    state.cost_payment_failed_flag = true;
                }
            }
        }
        // CR 107.1c + CR 107.14: "Pay any amount of {E}" — suspend the chain and
        // surface a `PayAmountChoice` prompt. The sub-ability continuation
        // machinery in `effects::mod` stashes the remainder of the chain; when
        // the player submits the chosen amount (see
        // `engine_resolution_choices::handle_resolution_choice`), the engine
        // deducts energy, records the paid amount on `last_effect_count` (the
        // fallback for `QuantityRef::EventContextAmount`), and drains the
        // continuation so the subsequent "that much damage" effect reads the
        // player's chosen value. This X-prompt stays adapter-side; the authority
        // pays a concrete `PayEnergy` amount only.
        AbilityCost::PayEnergy { amount } if is_pay_any_amount(amount) => {
            // CR 107.14: the maximum is what one CHECKED payment can remove — the reserve AND
            // the per-turn paid-or-lost tally's remaining room — not the bare reserve, so the
            // prompt never offers an amount its own settlement would refuse.
            let max = state
                .players
                .iter()
                .find(|p| p.id == payer)
                .map(crate::game::effects::life::max_representable_energy_spend)
                .unwrap_or(0);
            state.set_waiting_for(WaitingFor::PayAmountChoice {
                player: payer,
                resource: PayableResource::Energy,
                min: 0,
                max,
                accumulated: 0,
                source_id: ability.source_id,
                pending_mana_ability: None,
            });
        }
        // CR 119.4 + CR 118.3 + CR 119.8: "pay any amount of life" — suspend the
        // chain and surface a `PayAmountChoice` prompt (mirrors the energy "any
        // amount" arm above). `max` = payer's current life, clamped to 0 when a
        // CantLoseLife / can't-pay-life lock applies (can_pay_life_cost is false
        // for any amount > 0). On submit the engine deducts life via
        // `life_costs::pay_life_as_cost` and stamps `last_effect_count` so the
        // downstream "draw/look at that many" step reads the chosen amount.
        AbilityCost::PayLife { amount } if is_pay_any_amount(amount) => {
            // CR 119.4a + CR 810.9a: max payable is the TEAM total (see
            // `max_pay_any_life_amount`); the pre-entry prompt shares it.
            let max = max_pay_any_life_amount(state, payer);
            state.set_waiting_for(WaitingFor::PayAmountChoice {
                player: payer,
                resource: PayableResource::Life,
                min: 0,
                max,
                accumulated: 0,
                source_id: ability.source_id,
                pending_mana_ability: None,
            });
        }
        // CR 107.1c + CR 107.14: A fixed-amount energy payment routes through the
        // authority, then stamps `last_effect_count` so downstream chain steps
        // that reference `QuantityRef::EventContextAmount` (e.g. "deals that much
        // damage") read the paid value. The stamping is resolution-scope adapter
        // behavior the authority's `PayEnergy` arm does not carry.
        AbilityCost::PayEnergy { amount } => {
            let resolved = u32::try_from(
                resolve_quantity_with_targets(state, amount, &payment_ability).max(0),
            )
            .unwrap_or(0);
            let outcome =
                resolve_ability_cost_payment(state, &payment_ability, payer, cost, origin, events)?;
            // Gate the stamp on THIS payment's outcome, not the global
            // `cost_payment_failed_flag` — a stale flag from an earlier effect
            // must not suppress the stamp for a payment that succeeded.
            if outcome == PaymentOutcome::Paid {
                state.last_effect_count = Some(resolved as i32);
            }
        }
        // CR 608.2g + CR 605.3a: before a fresh mana payment the payer may
        // activate mana abilities whether or not the pool already covers it.
        // The head of "you may pay {N} and <B>" funds itself the way its
        // conjunction verdict found leaves the conjuncts performable (Pristine
        // Talisman under Nefarious Lich draws the card a conjoined "discard a
        // card" needs), then the payment authority pays the cost. A resumed
        // payment already made that choice.
        AbilityCost::Mana { .. } => {
            if origin.is_fresh_choice() {
                if let casting::EffectManaFunding::ActivatingFirst(mana_source) =
                    super::conjunction_head_funding(state, &payment_ability)
                {
                    let activated = casting::activate_mana_source_first(
                        state,
                        payer,
                        ability.source_id,
                        mana_source,
                        events,
                    );
                    debug_assert!(
                        activated,
                        "the verdict selects only a funding its probe completed"
                    );
                }
            }
            prepare_pay_cost_life_amount(state, &mut payment_ability, cost);
            resolve_ability_cost_payment(state, &payment_ability, payer, cost, origin, events)?;
        }
        // All other resolution-time cost shapes (PayLife, PaySpeed, Composite,
        // Discard, …) route through the single payment authority. CR 119.4:
        // paying life IS losing life; CR 119.8: a CantLoseLife lock therefore
        // blocks the payment (the replacement pipeline + lock both apply inside
        // the authority's `pay_life_as_cost`).
        _ => {
            prepare_pay_cost_life_amount(state, &mut payment_ability, cost);
            resolve_ability_cost_payment(state, &payment_ability, payer, cost, origin, events)?;
        }
    }
    Ok(())
}

/// CR 118.1: Multiply a `ManaCost` by `times` — every shard is repeated
/// `times` times and the generic component scaled. `times == 0` yields `{0}`
/// (`Cost { shards: [], generic: 0 }`), which the existing mana-payment path
/// treats as trivially paid.
pub(crate) fn scale_mana_cost(base: &ManaCost, times: u32) -> ManaCost {
    match base {
        ManaCost::NoCost
        | ManaCost::SelfManaCost
        | ManaCost::SelfManaValue
        | ManaCost::SelfManaCostReduced { .. } => ManaCost::zero(),
        ManaCost::Cost { .. } => base.scaled(times),
    }
}

/// CR 118.12: Pay a resolution-time `AbilityCost` via the single payment
/// authority (`game::costs`). The duplicate
/// Mana/ManaDynamic/PayLife/PayEnergy/Composite/Discard payment arms that used
/// to live here were folded into `costs::pay_ability_cost_for_resolution`
/// (cost-payment unification); the resolution-time payability match
/// that used to live here (`can_pay_resolution_ability_cost`) was folded
/// into `costs::can_pay` with `PaymentScope::Resolution`.
///
/// CR 601.2h: only the multi-cost `Composite` shape is pre-gated through the
/// payability authority — it is the one with cross-sub-cost atomicity
/// ("partial payments are not allowed"), so a `Composite` must never commit one
/// sub-cost before discovering a later sub-cost is unpayable. A *singleton* cost
/// needs no pre-gate: the authority's own internal pre-flight + `Failed` mapping
/// is exactly equivalent, and pre-gating it would re-run the board-scale auto-tap
/// planner and re-resolve the `QuantityExpr` a second time (a deferred
/// perf fix). The authority's outcome maps to the resolution-scope failure
/// channel (`cost_payment_failed_flag`).
///
/// CR 614.17b + CR 121.2b: every fresh payment, including a transaction-staged
/// `Composite`, meets the choice gate at `costs::pay_ability_cost_for_resolution`;
/// this `Composite` pre-gate is bypassed under payment-transaction replay. A
/// latched head (a prepended remainder or the replayed root) pays through
/// `costs::resume_ability_cost_for_resolution`; a latched `Composite` head
/// never reaches the pre-gate, because it drains under
/// `payment_transaction_replay`.
fn resolve_ability_cost_payment(
    state: &mut GameState,
    ability: &ResolvedAbility,
    payer: PlayerId,
    cost: &AbilityCost,
    origin: ResolutionPaymentOrigin,
    events: &mut Vec<GameEvent>,
) -> Result<PaymentOutcome, EffectError> {
    if matches!(cost, AbilityCost::Composite { .. })
        && !state.payment_transaction_replay
        && !costs::can_pay(
            state,
            payer,
            ability.source_id,
            cost,
            &costs::PaymentScope::Resolution {
                ability,
                cost_move_root: costs::ResolutionCostMoveRoot::EffectPayCost,
                origin,
            },
        )
    {
        state.cost_payment_failed_flag = true;
        return Ok(PaymentOutcome::Failed {
            reason: PaymentFailure {
                reason: "resolution-time cost not payable (pre-gate)".to_string(),
            },
        });
    }
    let outcome = match origin {
        ResolutionPaymentOrigin::FreshChoice => {
            costs::pay_ability_cost_for_resolution(state, payer, cost, ability, events)
        }
        ResolutionPaymentOrigin::LatchedSuffix => {
            costs::resume_ability_cost_for_resolution(state, payer, cost, ability, events)
        }
    };
    match outcome {
        Ok(outcome @ PaymentOutcome::Paid) => Ok(outcome),
        // CR 616.1: a replacement-effect choice — or an interactive
        // `DiscardChoice` — interrupted payment. `state.waiting_for` is already
        // set by the authority; the resolution chain resumes from there.
        Ok(PaymentOutcome::Paused { remaining_cost }) => {
            // CR 118.12 + CR 605.3b + CR 616.1: A paused mana-source payment
            // owns its complete unpaid suffix in `ManaAbilityResume`, never in
            // the effect continuation queue.  The queue remains only for
            // ordinary non-mana cost choices such as discard selection.
            if !crate::game::casting::mana_ability_cost_payment_is_paused(state) {
                if let Some(remaining_cost) = remaining_cost.clone() {
                    super::prepend_remaining_pay_cost_continuation(
                        state,
                        ability,
                        payer,
                        remaining_cost,
                    );
                }
            }
            Ok(PaymentOutcome::Paused { remaining_cost })
        }
        Ok(outcome @ PaymentOutcome::Failed { .. }) => {
            state.cost_payment_failed_flag = true;
            Ok(outcome)
        }
        // An engine invariant violation (e.g. missing source object) surfaces
        // as an effect error rather than a silent payment failure.
        Err(e) => Err(EffectError::InvalidParam(format!(
            "resolution-time cost payment failed: {e:?}"
        ))),
    }
}

/// CR 608.2d: while resolving, a player can't be offered an illegal or
/// impossible choice. Returns `Some(max)` for the greatest affordable X —
/// `Some(0)` covers both "a pure `{X}` cost with nothing to spend" (paying
/// `{0}` is a trivial no-op, always legal) and "a fixed portion the player
/// can just barely afford at X=0". Returns `None` only when the cost's
/// fixed portion (any colored/generic pips alongside X, e.g. `{X}{W}` with
/// no white available) can't be paid at ANY value of X, including 0 — the
/// caller must treat that as an ordinary payment failure, never open a
/// `[0, 0]` prompt (there is no legal amount to submit).
///
/// Monotonic by construction: `concretize_x` only ever ADDS generic mana as
/// X grows while the fixed shards stay constant, so if some X = V is
/// payable, X = 0 is payable too. The downward search below therefore never
/// needs to re-check 0 separately — reaching `max == 0` and failing there is
/// exactly the "not even 0 works" case.
///
/// The search starts at `casting::effect_payment_ceiling` (the larger of the
/// simulated production and the announcement-time `max_x_value` estimate) and
/// descends to the largest X at or below it that the unchanged single-pass exact
/// check accepts; see `resolution_mana_per_unit_max` for the contract.
fn resolution_mana_x_max(
    state: &GameState,
    payer: PlayerId,
    source_id: crate::types::identifiers::ObjectId,
    cost: &ManaCost,
) -> Option<u32> {
    // Resolution-time X costs are not spell casts — convoke/improvise/waterbend
    // tap-payments do not apply, so no spell object is passed.
    //
    // CR 118.1 + CR 605.3a + CR 106.12b: the starting point is the larger of the
    // simulated production (which counts replacement multipliers such as
    // Nyxbloom Ancient and TapsForMana bonuses) and the announcement-time
    // `max_x_value` estimate, which stays the floor and is itself untouched.
    // The exact check below still gates every candidate, so an over-estimate is
    // never offered.
    let legacy = casting_costs::max_x_value(state, payer, cost, None);
    let mut max = casting::effect_payment_ceiling(state, payer, source_id, legacy, |x| {
        x_concrete_checked(cost, x)
    });
    loop {
        // `None` (X not representable) counts as not payable.
        let concrete = x_concrete_checked(cost, max);
        // CR 605.3b + CR 616.1: the chosen amount is paid through
        // `pay_unless_cost`, which has no resume root, so the offered range must
        // not count a mana source whose own cost would pause.
        if concrete.as_ref().is_some_and(|concrete| {
            casting::can_pay_effect_mana_cost_after_auto_tap(
                state,
                payer,
                source_id,
                concrete,
                casting::PausedManaPayment::Unresumable,
            )
        }) {
            return Some(max);
        }
        if max == 0 {
            return None;
        }
        max -= 1;
    }
}

/// `cost` with every `{X}` concretized to `x` (`ManaCost::concretize_x`), or
/// `None` when the resulting generic amount is not representable in `u32`.
/// `concretize_x` multiplies and adds unchecked, so the width is checked here
/// before the cost is built.
fn x_concrete_checked(cost: &ManaCost, x: u32) -> Option<ManaCost> {
    if let ManaCost::Cost { shards, generic } = cost {
        let x_count = u32::try_from(
            shards
                .iter()
                .filter(|shard| matches!(shard, ManaCostShard::X))
                .count(),
        )
        .ok()?;
        generic.checked_add(x.checked_mul(x_count)?)?;
    }
    let mut concrete = cost.clone();
    concrete.concretize_x(x);
    Some(concrete)
}

/// CR 107.1c + CR 118.1: Largest N for which `per_unit` repeated N times
/// (`ManaCost::scaled`) is payable right now at resolution — the upper bound of
/// a "pay any amount of {R}" prompt (Leyline Tyrant).
///
/// Unlike `resolution_mana_x_max` this never fails: `per_unit.scaled(0)` is
/// `{0}`, which CR 118.5 makes payable by acknowledgment alone, so the search
/// floors at 0 rather than returning `None`.
///
/// The search starts at `casting::effect_payment_ceiling` — the larger of the
/// simulated production (the real effect-context auto-tap and inline-trigger
/// pipeline on an over-sized probe, which counts replacement multipliers such as
/// Nyxbloom Ancient, TapsForMana bonuses and colour rules) and the per-permanent
/// capacity bound `casting::effect_payment_mana_ceiling` — and descends to the
/// largest N at or below it that the unchanged single-pass exact check
/// `casting::can_pay_effect_mana_cost_after_auto_tap` accepts, so colors the
/// unit demands, and sources whose mana may not be spent at resolution, are
/// enforced exactly as on submit. That is the largest accepted N overall
/// whenever no exactly-acceptable N exceeds the starting ceiling; the ceiling
/// is derived from the same pipeline the exact check runs, but this is not
/// proved for every printed producer. Like the X path it builds one probe cost
/// per candidate.
///
/// CR 605.3a + CR 605.3b: the chosen amount is paid through `pay_unless_cost`,
/// which has no resume root, so the offered range must not count a mana source
/// whose own cost would pause.
fn resolution_mana_per_unit_max(
    state: &GameState,
    payer: PlayerId,
    source_id: ObjectId,
    per_unit: &ManaCost,
) -> u32 {
    let legacy = casting::effect_payment_mana_ceiling(state, payer);
    let mut n = casting::effect_payment_ceiling(state, payer, source_id, legacy, |n| {
        per_unit_scaled_checked(per_unit, n)
    });
    loop {
        if n == 0 {
            return 0;
        }
        if per_unit_scaled_checked(per_unit, n).is_some_and(|scaled| {
            casting::can_pay_effect_mana_cost_after_auto_tap(
                state,
                payer,
                source_id,
                &scaled,
                casting::PausedManaPayment::Unresumable,
            )
        }) {
            return n;
        }
        n -= 1;
    }
}

/// `per_unit` repeated `n` times (`ManaCost::scaled`), or `None` when the
/// scaled shard count or generic amount is not representable in `u32`.
/// `ManaCost::scaled` multiplies unchecked, so the width is checked here before
/// any cost is built.
fn per_unit_scaled_checked(per_unit: &ManaCost, n: u32) -> Option<ManaCost> {
    if let ManaCost::Cost { shards, generic } = per_unit {
        let width = u32::try_from(shards.len()).ok()?.checked_add(*generic)?;
        n.checked_mul(width)?;
    }
    Some(per_unit.scaled(n))
}

fn trigger_event_amount(state: &GameState) -> Option<u32> {
    state
        .current_trigger_event
        .as_ref()
        .and_then(crate::game::targeting::extract_amount_from_event)
        .and_then(|amount| u32::try_from(amount.max(0)).ok())
}

/// CR 107.3i + CR 508.1m: Only event amounts that bound pay-{X} via an explicit
/// comparator where-X clause (Well of Lost Dreams class) may cap X announcement.
/// `AttackersDeclared` exposes attacker *count* for "that many" effects, not as
/// a pay-{X} cap — using it capped Elenda and Azor at X=1 (#4226).
fn trigger_event_amount_for_x_payment(state: &GameState) -> Option<u32> {
    let event = state.current_trigger_event.as_ref()?;
    match event {
        GameEvent::AttackersDeclared { .. } => None,
        _ => trigger_event_amount(state),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::object_reads::Reader;
    use std::sync::Arc;

    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ChooseOneOfKind, ManaContribution, ManaProduction,
        ManaSpendRestriction, QuantityExpr, QuantityRef, TargetFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::mana::{
        ManaColor, ManaCost, ManaCostShard, ManaRestriction, ManaType, ManaUnit,
    };
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    fn make_ability(effect: Effect) -> ResolvedAbility {
        ResolvedAbility::new(effect, vec![], ObjectId(1), PlayerId(0))
    }

    fn create_colorless_source(
        state: &mut GameState,
        card_id: CardId,
        name: &str,
        restrictions: Vec<ManaSpendRestriction>,
    ) -> ObjectId {
        let source = create_object(
            state,
            card_id,
            PlayerId(0),
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&source).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Colorless {
                        count: QuantityExpr::Fixed { value: 1 },
                    },
                    restrictions,
                    grants: Vec::new(),
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
        source
    }

    #[test]
    fn mana_payment_deducts_from_pool() {
        let mut state = GameState::new_two_player(42);
        // Give player 0 three colorless mana
        for _ in 0..3 {
            state.players[0].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }
        let cost = ManaCost::Cost {
            shards: vec![],
            generic: 2,
        };
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::Mana { cost },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(!state.cost_payment_failed_flag);
    }

    #[test]
    fn mana_payment_fails_when_insufficient() {
        let mut state = GameState::new_two_player(42);
        // Player 0 has empty mana pool (default)
        let cost = ManaCost::Cost {
            shards: vec![],
            generic: 2,
        };
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::Mana { cost },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(state.cost_payment_failed_flag);
    }

    /// CR 119.4a + CR 810.9a: "pay any amount of life" surfaces a
    /// `PayAmountChoice` whose `max` is the payer's TEAM total in 2HG. Payer P0
    /// individually at -2, teammate P1 at 9 → team total 7, so `max == 7` even
    /// though the payer's individual life is negative (a member may be below 0
    /// while the team is positive, CR 810.9). Reverting Site 9 to the
    /// individual `p.life` read (-2, not > 0) would set `max == 0`.
    #[test]
    fn pay_any_amount_life_max_is_team_total_in_2hg() {
        let mut state =
            GameState::new(crate::types::format::FormatConfig::two_headed_giant(), 4, 0);
        state.players[0].life = -2;
        state.players[1].life = 9; // team total 7

        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        match &state.waiting_for {
            WaitingFor::PayAmountChoice {
                player,
                resource,
                max,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert!(matches!(resource, PayableResource::Life));
                assert_eq!(*max, 7, "max payable is the team total (7), not 0");
            }
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }
    }

    /// Off-team degeneracy sibling for Site 9: in a 1v1 the max is the payer's
    /// own life (5).
    #[test]
    fn pay_any_amount_life_max_off_team_is_individual() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 5;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        assert!(resolve(&mut state, &ability, &mut events).is_ok());
        match &state.waiting_for {
            WaitingFor::PayAmountChoice { max, .. } => assert_eq!(*max, 5),
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }
    }

    #[test]
    fn direct_resolution_mana_payment_rejects_activation_only_mana() {
        let mut state = GameState::new_two_player(42);
        state.players[0].mana_pool.add(ManaUnit {
            color: ManaType::Colorless,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![ManaRestriction::OnlyForActivation],
            grants: vec![],
            expiry: None,
        });
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::Mana {
                cost: ManaCost::generic(1),
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.cost_payment_failed_flag);
        assert_eq!(state.players[0].mana_pool.total(), 1);
    }

    #[test]
    fn resolution_mana_payment_auto_tap_skips_activation_only_source() {
        let mut state = GameState::new_two_player(42);
        let restricted = create_colorless_source(
            &mut state,
            CardId(10),
            "Restricted Source",
            vec![ManaSpendRestriction::ActivateOnly],
        );
        let unrestricted =
            create_colorless_source(&mut state, CardId(11), "Unrestricted Source", Vec::new());
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::Mana {
                cost: ManaCost::generic(1),
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.cost_payment_failed_flag);
        assert_eq!(state.players[0].mana_pool.total(), 0);
        assert!(!state.objects.get(&restricted).unwrap().tapped);
        assert!(state.objects.get(&unrestricted).unwrap().tapped);
    }

    #[test]
    fn resolution_mana_pay_amount_choice_max_rejects_activation_only_sources() {
        let mut state = GameState::new_two_player(42);
        let restricted = create_colorless_source(
            &mut state,
            CardId(10),
            "Restricted Source",
            vec![ManaSpendRestriction::ActivateOnly],
        );
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::X],
                    generic: 0,
                },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match state.waiting_for {
            WaitingFor::PayAmountChoice { max, .. } => assert_eq!(max, 0),
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }
        assert!(!state.objects.get(&restricted).unwrap().tapped);
    }

    #[test]
    fn life_payment_deducts_life() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayLife {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 3 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(!state.cost_payment_failed_flag);
        assert_eq!(state.players[0].life, 17);
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::LifeChanged { player_id, amount, .. }
                if *player_id == PlayerId(0) && *amount == -3
        )));
    }

    #[test]
    fn life_payment_fails_when_insufficient() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 2;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayLife {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 3 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(state.cost_payment_failed_flag);
        assert_eq!(state.players[0].life, 2); // No change
    }

    /// CR 118.12: A resolution-time `PayCost { AbilityCost::PayLife }` routes
    /// through `costs::pay_ability_cost_for_resolution` (the unified authority,
    /// Phase 2) rather than the deleted in-arm duplicate. The visible behavior
    /// — life deducted, `LifeChanged` event, no failure flag — must be
    /// identical to the pre-Phase-2 implementation.
    #[test]
    fn resolution_ability_pay_life_routes_through_authority() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 4 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(!state.cost_payment_failed_flag);
        assert_eq!(state.players[0].life, 16);
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::LifeChanged { player_id, amount, .. }
                if *player_id == PlayerId(0) && *amount == -4
        )));
    }

    /// CR 118.3 + CR 601.2h: An unaffordable resolution-time
    /// `PayCost { AbilityCost::PayLife }` reports failure via
    /// `cost_payment_failed_flag` and commits no partial payment — the
    /// authority's `Failed` outcome maps to the resolution failure channel.
    #[test]
    fn resolution_ability_pay_life_failure_maps_to_flag() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 3;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 4 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(state.cost_payment_failed_flag);
        assert_eq!(state.players[0].life, 3);
    }

    #[test]
    fn composite_mana_and_life_payment_pays_both_costs() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        state.players[0].mana_pool.add(ManaUnit {
            color: ManaType::Colorless,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![],
            grants: vec![],
            expiry: None,
        });
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Mana {
                        cost: ManaCost::Cost {
                            shards: vec![],
                            generic: 1,
                        },
                    },
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 3 },
                    },
                ],
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(!state.cost_payment_failed_flag);
        assert_eq!(state.players[0].mana_pool.total(), 0);
        assert_eq!(state.players[0].life, 17);
    }

    #[test]
    fn resolution_time_ability_mana_cost_rejects_activation_only_mana() {
        let mut state = GameState::new_two_player(42);
        state.players[0].mana_pool.add(ManaUnit {
            color: ManaType::Colorless,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![ManaRestriction::OnlyForActivation],
            grants: vec![],
            expiry: None,
        });
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::Mana {
                cost: ManaCost::generic(1),
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.cost_payment_failed_flag);
        assert_eq!(state.players[0].mana_pool.total(), 1);
    }

    #[test]
    fn resolution_time_dynamic_mana_cost_pays_resolved_amount() {
        let mut state = GameState::new_two_player(42);
        for _ in 0..2 {
            state.players[0].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::ManaDynamic {
                printed: None,
                quantity: QuantityExpr::Fixed { value: 2 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(!state.cost_payment_failed_flag);
        assert_eq!(state.players[0].mana_pool.total(), 0);
    }

    #[test]
    fn composite_mana_and_life_payment_prechecks_before_mutating() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 2;
        state.players[0].mana_pool.add(ManaUnit {
            color: ManaType::Colorless,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![],
            grants: vec![],
            expiry: None,
        });
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Mana {
                        cost: ManaCost::Cost {
                            shards: vec![],
                            generic: 1,
                        },
                    },
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 3 },
                    },
                ],
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(state.cost_payment_failed_flag);
        assert_eq!(state.players[0].mana_pool.total(), 1);
        assert_eq!(state.players[0].life, 2);
    }

    /// CR 118.3 + CR 119.4 + CR 107.14: Composite of `PayLife` and `PayEnergy`.
    /// Pre-H3 fix: `can_pay_resolution_ability_cost` had a `_ => false` arm that
    /// silently rejected `PayEnergy`, causing the composite to fail even when
    /// the player had both 1 life and 1 energy.
    #[test]
    fn composite_life_and_energy_payment_pays_both_costs() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 5;
        state.players[0].energy = 3;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::Composite {
                costs: vec![
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                    },
                    AbilityCost::PayEnergy {
                        amount: QuantityExpr::Fixed { value: 1 },
                    },
                ],
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(!state.cost_payment_failed_flag);
        assert_eq!(state.players[0].life, 4);
        assert_eq!(state.players[0].energy, 2);
    }

    /// CR 107.4f + CR 118.12 + CR 119.4 + CR 616.1: A replacement pause
    /// raised while paying a leading Phyrexian mana component must not let the
    /// outer rider skip a later composite cost component.
    #[test]
    fn deferred_phyrexian_payment_resumes_composite_suffix_before_rider() {
        use crate::game::effects::resolve_ability_chain;
        use crate::types::ability::{
            PlayerFilter, QuantityModification, ReplacementDefinition, SubAbilityLink,
        };
        use crate::types::actions::GameAction;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 2;
        let source = create_object(
            &mut state,
            CardId(904),
            PlayerId(0),
            "Interactive Phyrexian Payment".to_string(),
            Zone::Battlefield,
        );
        let replacement_choice = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Controller,
                branches: vec![AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                )],
                kind: ChooseOneOfKind::Ordinary,
            },
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::LoseLife)
            .quantity_modification(QuantityModification::Plus { value: 0 })
            .execute(replacement_choice)]
        .into();

        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::Mana {
                            cost: ManaCost::Cost {
                                shards: vec![ManaCostShard::PhyrexianBlack],
                                generic: 0,
                            },
                        },
                        AbilityCost::PayEnergy {
                            amount: QuantityExpr::Fixed { value: 1 },
                        },
                    ],
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut rider = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 7 },
                player: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );
        rider.sub_link = SubAbilityLink::SequentialSibling;
        pay.sub_ability = Some(Box::new(rider));

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();

        // R5 keeps the authoritative base untouched while the Phyrexian
        // replacement prompt is open; the projected shadow carries the
        // provisional life loss.
        assert_eq!(state.players[0].life, 20);
        assert_eq!(
            crate::game::payment_transaction::project(&state).players[0].life,
            18
        );
        assert_eq!(
            state.players[0].energy, 2,
            "the later energy cost must remain unpaid during the replacement choice"
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ChooseOneOfBranch { .. }
        ));

        crate::game::engine::apply_as_current(&mut state, GameAction::ChooseBranch { index: 0 })
            .unwrap();

        assert_eq!(
            state.players[0].energy, 1,
            "the suffix cost must be paid after the replacement settles"
        );
        assert_eq!(
            state.players[0].life, 26,
            "the replacement branch resolves before the parked +7-life rider"
        );
        assert!(state.pending_deferred_life_cost_resume.is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    /// CR 118.3: Composite of `PayLife` + `PayEnergy` fails when the energy
    /// component is unaffordable, and the pre-flight check prevents the life
    /// portion from being committed (no partial payment).
    #[test]
    fn composite_life_and_energy_payment_fails_when_energy_insufficient() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 5;
        state.players[0].energy = 0;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::Composite {
                costs: vec![
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                    },
                    AbilityCost::PayEnergy {
                        amount: QuantityExpr::Fixed { value: 1 },
                    },
                ],
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(state.cost_payment_failed_flag);
        // CR 118.3: pre-flight rejected the composite — life total is unchanged.
        assert_eq!(state.players[0].life, 5);
        assert_eq!(state.players[0].energy, 0);
    }

    /// CR 107.14: `AbilityCost::PayEnergy` carries a `QuantityExpr` amount.
    /// A `Fixed` amount deducts when affordable and trips
    /// `cost_payment_failed_flag` when the payer lacks enough energy — the
    /// building-block contract for the widened field.
    #[test]
    fn resolution_pay_energy_fixed_amount_pays_when_affordable() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 5;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayEnergy {
                amount: QuantityExpr::Fixed { value: 5 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(!state.cost_payment_failed_flag);
        assert_eq!(state.players[0].energy, 0);
    }

    /// A stale `cost_payment_failed_flag` left by an EARLIER effect must not
    /// suppress the `last_effect_count` stamp for an energy payment that
    /// succeeds — the stamp is gated on this payment's own `PaymentOutcome`,
    /// not the global flag.
    #[test]
    fn resolution_pay_energy_stamps_count_despite_stale_failed_flag() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 5;
        state.cost_payment_failed_flag = true;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayEnergy {
                amount: QuantityExpr::Fixed { value: 5 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert_eq!(state.players[0].energy, 0);
        assert_eq!(state.last_effect_count, Some(5));
        assert!(
            !state.cost_payment_failed_flag,
            "a successful payment must REPLACE the stale failure signal, not keep it"
        );
    }

    /// Maintainer review on PR #5869: the failure signal is resolution-local
    /// to each `PayCost` instance. A stale `cost_payment_failed_flag` left by
    /// an EARLIER, unrelated resolution must be cleared at this payment's
    /// chain handoff, so a SUCCESSFUL mandatory payment reads as performed —
    /// otherwise the mandatory-rider seed (guarded on
    /// `!cost_payment_failed_flag`) skips `optional_effect_performed` and a
    /// `Not { OptionalEffectPerformed }` "If you can't" rider fires despite
    /// the cost having been paid (Greenbelt Rampager, issue #4955).
    #[test]
    fn resolution_pay_success_clears_stale_failed_flag() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 2;
        state.cost_payment_failed_flag = true;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayEnergy {
                amount: QuantityExpr::Fixed { value: 2 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert_eq!(
            state.players[0].energy, 0,
            "the payment itself must succeed"
        );
        assert!(
            !state.cost_payment_failed_flag,
            "a stale pre-set failure flag must not survive a successful PayCost"
        );
    }

    #[test]
    fn resolution_pay_energy_fixed_amount_fails_when_insufficient() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 4;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayEnergy {
                amount: QuantityExpr::Fixed { value: 5 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(state.cost_payment_failed_flag);
        // No partial payment — energy unchanged.
        assert_eq!(state.players[0].energy, 4);
        // CR 118.12: an unpaid cost must not feed "that much" downstream.
        assert_eq!(state.last_effect_count, None);
    }

    #[test]
    fn energy_payment_deducts_energy() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 3;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayEnergy {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 2 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(!state.cost_payment_failed_flag);
        assert_eq!(state.players[0].energy, 1);
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EnergyChanged { player, delta }
                if *player == PlayerId(0) && *delta == -2
        )));
    }

    #[test]
    fn energy_payment_fails_when_insufficient() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 1;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayEnergy {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 2 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(state.cost_payment_failed_flag);
        assert_eq!(state.players[0].energy, 1); // No change
    }

    #[test]
    fn ability_cost_discard_payment_enters_discard_choice() {
        use crate::game::zones::create_object;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let first = create_object(&mut state, CardId(10), PlayerId(0), "A".into(), Zone::Hand);
        let second = create_object(&mut state, CardId(11), PlayerId(0), "B".into(), Zone::Hand);
        let ability = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                    self_scope: crate::types::ability::DiscardSelfScope::FromHand,
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            ObjectId(500),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::DiscardChoice {
                player,
                count,
                cards,
                effect_kind,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 1);
                assert_eq!(*effect_kind, crate::types::ability::EffectKind::PayCost);
                assert!(cards.contains(&first));
                assert!(cards.contains(&second));
            }
            other => panic!("expected DiscardChoice, got {other:?}"),
        }
    }

    #[test]
    fn composite_discard_choice_does_not_pay_following_cost_before_choice() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let first = crate::game::zones::create_object(
            &mut state,
            crate::types::identifiers::CardId(10),
            PlayerId(0),
            "A".into(),
            crate::types::zones::Zone::Hand,
        );
        let second = crate::game::zones::create_object(
            &mut state,
            crate::types::identifiers::CardId(11),
            PlayerId(0),
            "B".into(),
            crate::types::zones::Zone::Hand,
        );
        let gain_life = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 5 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(500),
            PlayerId(0),
        );
        let mut ability = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::Discard {
                            count: QuantityExpr::Fixed { value: 1 },
                            filter: None,
                            selection: crate::types::ability::CardSelectionMode::Chosen,
                            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
                        },
                        AbilityCost::PayLife {
                            amount: QuantityExpr::Fixed { value: 3 },
                        },
                    ],
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            ObjectId(500),
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(gain_life));
        let mut events = Vec::new();

        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        match &state.waiting_for {
            WaitingFor::DiscardChoice { cards, .. } => {
                assert!(cards.contains(&first));
                assert!(cards.contains(&second));
            }
            other => panic!("expected DiscardChoice, got {other:?}"),
        }
        assert_eq!(
            state.players[0].life, 20,
            "following PayLife component must not be paid before discard choice"
        );

        let waiting_for = state.waiting_for.clone();
        crate::game::engine_resolution_choices::handle_resolution_choice(
            &mut state,
            waiting_for,
            crate::types::actions::GameAction::SelectCards { cards: vec![first] },
            &mut events,
        )
        .unwrap();

        assert_eq!(
            state.players[0].life, 22,
            "after the discard choice, the remaining PayLife cost must run before the rider"
        );
    }

    /// CR 118.3 + CR 601.2h: a resolution-time cost shape the authority cannot
    /// execute (random discard is not auto-payable) must fail the payment —
    /// never silently report `Paid` while discarding nothing. Discriminates the
    /// Resolution-scope guard on the authority's interactive pass-through arm:
    /// without it, this shape falls through to `Paid` with the hand untouched
    /// and the flag unset.
    #[test]
    fn ability_cost_random_discard_fails_instead_of_silent_paid() {
        use crate::game::zones::create_object;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let first = create_object(&mut state, CardId(10), PlayerId(0), "A".into(), Zone::Hand);
        let second = create_object(&mut state, CardId(11), PlayerId(0), "B".into(), Zone::Hand);
        let ability = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: None,
                    selection: crate::types::ability::CardSelectionMode::Random,
                    self_scope: crate::types::ability::DiscardSelfScope::FromHand,
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            ObjectId(500),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            state.cost_payment_failed_flag,
            "unexecutable resolution cost shape must set the failed flag, not fake Paid"
        );
        assert_eq!(
            state.objects[&first].zone,
            Zone::Hand,
            "no card may be discarded by a failed payment"
        );
        assert_eq!(state.objects[&second].zone, Zone::Hand);
    }

    #[test]
    fn ability_cost_discard_choice_drains_continuation() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_resolution_choices::{
            handle_resolution_choice, ResolutionChoiceOutcome,
        };
        use crate::game::zones::create_object;
        use crate::types::actions::GameAction;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let first = create_object(&mut state, CardId(10), PlayerId(0), "A".into(), Zone::Hand);
        create_object(&mut state, CardId(11), PlayerId(0), "B".into(), Zone::Hand);
        state.players[0].life = 20;

        let gain_life = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            ObjectId(500),
            PlayerId(0),
        );
        let mut pay_ability = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Discard {
                    count: QuantityExpr::Fixed { value: 1 },
                    filter: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                    self_scope: crate::types::ability::DiscardSelfScope::FromHand,
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            ObjectId(500),
            PlayerId(0),
        );
        pay_ability.sub_ability = Some(Box::new(gain_life));

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay_ability, &mut events, 0).unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::DiscardChoice { .. }
        ));

        let waiting_for = state.waiting_for.clone();
        let outcome = handle_resolution_choice(
            &mut state,
            waiting_for,
            GameAction::SelectCards { cards: vec![first] },
            &mut events,
        )
        .unwrap();

        assert!(matches!(
            outcome,
            ResolutionChoiceOutcome::WaitingFor(_)
                | ResolutionChoiceOutcome::WaitingForWithInlineTriggers(_)
                | ResolutionChoiceOutcome::ActionResult(_)
        ));
        assert_eq!(state.players[0].life, 23);
        assert_eq!(state.last_effect_count, Some(1));
    }

    /// CR 107.14: A fixed-amount energy payment stamps `last_effect_count`
    /// so downstream chain steps like "deals that much damage" can read the
    /// paid value through `QuantityRef::EventContextAmount`.
    #[test]
    fn energy_payment_stamps_last_effect_count() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 5;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayEnergy {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 3 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert_eq!(state.last_effect_count, Some(3));
    }

    /// CR 107.1c + CR 107.14: "Pay any amount of {E}" — the resolver pauses
    /// on a `PayAmountChoice` prompt with `max` bounded by the player's
    /// current energy. No energy is deducted until `SubmitPayAmount` fires.
    #[test]
    fn pay_any_amount_of_energy_pauses_for_choice() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 3;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayEnergy {
                amount: crate::types::ability::QuantityExpr::Ref {
                    qty: crate::types::ability::QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::PayAmountChoice {
                player,
                resource,
                min,
                max,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*resource, PayableResource::Energy);
                assert_eq!(*min, 0);
                assert_eq!(*max, 3);
            }
            other => panic!("expected PayAmountChoice, got {:?}", other),
        }
        assert_eq!(
            state.players[0].energy, 3,
            "energy must not be deducted yet"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::EnergyChanged { .. })),
            "no EnergyChanged event until the player commits an amount"
        );
    }

    /// CR 107.14 + CR 107.1c: the "pay any amount of {E}" prompt publishes the maximum ONE
    /// checked payment can remove, not the bare reserve: the same edit advances the per-turn
    /// paid-or-lost tally, so a reserve larger than that tally's remaining room is not payable.
    /// The Harnessed Lightning shape (pay any amount, then deal that much damage) is driven
    /// through the prompt, the settlement guard, the payment and the damage on the same bound.
    #[test]
    fn pay_any_amount_of_energy_publishes_only_the_representable_maximum() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::game::zones::create_object;
        use crate::types::ability::{QuantityExpr, QuantityRef, TargetRef};
        use crate::types::actions::GameAction;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(777),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let target = state.objects.get_mut(&target_id).unwrap();
        target.card_types.core_types.push(CoreType::Creature);
        target.set_toughness(Some(6));
        target.set_power(Some(2));

        state.players[0].energy = 9;
        state.players[0].energy_paid_or_lost_this_turn = u32::MAX - 4;

        let damage = ResolvedAbility::new(
            Effect::DealDamage {
                damage_source: None,
                excess: None,
                target: TargetFilter::Any,
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
            },
            vec![TargetRef::Object(target_id)],
            ObjectId(500),
            PlayerId(0),
        );
        let mut pay_ability = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::PayEnergy {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Variable {
                            name: "X".to_string(),
                        },
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![TargetRef::Object(target_id)],
            ObjectId(500),
            PlayerId(0),
        );
        pay_ability.sub_ability = Some(Box::new(damage));

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay_ability, &mut events, 0).unwrap();
        match &state.waiting_for {
            WaitingFor::PayAmountChoice { max, .. } => {
                assert_eq!(*max, 4, "only four more pays fit the paid-or-lost tally")
            }
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }

        // One past the published maximum is outside the prompt's own legal range.
        let mut over = state.clone();
        let over_waiting_for = over.waiting_for.clone();
        let over_events = handle_resolution_choice(
            &mut over,
            over_waiting_for,
            GameAction::SubmitPayAmount { amount: 5 },
            &mut events,
        );
        assert!(
            matches!(
                over_events,
                Err(crate::game::engine::EngineError::InvalidAction(_))
            ),
            "an amount past the published maximum is outside the legal range"
        );

        // A STALE prompt (published before the tally moved) is refused at the same shared
        // bound the checked edit enforces, rather than paid past it.
        let mut stale = state.clone();
        if let WaitingFor::PayAmountChoice { max, .. } = &mut stale.waiting_for {
            *max = 9;
        }
        let stale_waiting_for = stale.waiting_for.clone();
        let stale_events = handle_resolution_choice(
            &mut stale,
            stale_waiting_for,
            GameAction::SubmitPayAmount { amount: 9 },
            &mut events,
        );
        assert!(
            matches!(
                stale_events,
                Err(crate::game::engine::EngineError::LifeChangeUnrepresentable { player })
                    if player == PlayerId(0)
            ),
            "a stale prompt's over-bound amount must be the engine-capacity refusal"
        );

        // The published maximum is admitted, pays the energy and deals that much damage.
        let waiting_for = state.waiting_for.clone();
        handle_resolution_choice(
            &mut state,
            waiting_for,
            GameAction::SubmitPayAmount { amount: 4 },
            &mut events,
        )
        .expect("the published maximum is payable");
        assert_eq!(state.players[0].energy, 5, "four energy consumed");
        assert_eq!(
            state.players[0].energy_paid_or_lost_this_turn,
            u32::MAX,
            "the payment exactly fills the tally"
        );
        assert_eq!(
            state
                .objects
                .get(&target_id)
                .map(|o| o.damage_marked(Reader::Outside)),
            Some(4),
            "the printed shape deals the chosen amount"
        );
    }

    /// CR 107.1c + CR 107.14 + CR 603.7c: Galvanic Discharge chain shape —
    /// GainEnergy(3) → PayCost{Energy, Variable X} → DealDamage{EventContextAmount}.
    /// The player picks 2 out of 3 energy; damage equals the chosen amount.
    #[test]
    fn pay_any_amount_then_deal_that_much_damage_flow() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_resolution_choices::{
            handle_resolution_choice, ResolutionChoiceOutcome,
        };
        use crate::game::zones::create_object;
        use crate::types::ability::{QuantityExpr, QuantityRef, TargetFilter, TargetRef};
        use crate::types::actions::GameAction;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        // Target creature owned by player 1.
        let target_id = create_object(
            &mut state,
            CardId(777),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let target = state.objects.get_mut(&target_id).unwrap();
        target.card_types.core_types.push(CoreType::Creature);
        target.set_toughness(Some(2));
        target.set_power(Some(2));

        // Player 0 starts with 3 energy (after a prior GainEnergy step in the chain).
        state.players[0].energy = 3;

        // PayCost { Energy, Variable("X") } followed by DealDamage { EventContextAmount, target }.
        let damage = ResolvedAbility::new(
            Effect::DealDamage {
                damage_source: None,
                excess: None,
                target: TargetFilter::Any,
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
            },
            vec![TargetRef::Object(target_id)],
            ObjectId(500),
            PlayerId(0),
        );
        let mut pay_ability = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::PayEnergy {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Variable {
                            name: "X".to_string(),
                        },
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![TargetRef::Object(target_id)],
            ObjectId(500),
            PlayerId(0),
        );
        pay_ability.sub_ability = Some(Box::new(damage));

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay_ability, &mut events, 0).unwrap();

        // Chain paused on PayAmountChoice.
        match &state.waiting_for {
            WaitingFor::PayAmountChoice { max, .. } => assert_eq!(*max, 3),
            other => panic!("expected PayAmountChoice, got {:?}", other),
        }

        // Player commits 2.
        let wf = state.waiting_for.clone();
        let outcome = handle_resolution_choice(
            &mut state,
            wf,
            GameAction::SubmitPayAmount { amount: 2 },
            &mut events,
        )
        .unwrap();
        match outcome {
            ResolutionChoiceOutcome::WaitingFor(_) => {}
            ResolutionChoiceOutcome::WaitingForWithInlineTriggers(_) => {}
            ResolutionChoiceOutcome::ActionResult(_) => {}
        }

        assert_eq!(state.players[0].energy, 1, "two energy consumed");
        assert_eq!(
            state
                .objects
                .get(&target_id)
                .map(|o| o.damage_marked(Reader::Outside)),
            Some(2),
            "Galvanic Discharge dealt 2 damage (the chosen amount)"
        );
    }

    #[test]
    fn pay_x_mana_from_life_gain_trigger_draws_chosen_x_cards() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_resolution_choices::{
            handle_resolution_choice, ResolutionChoiceOutcome,
        };
        use crate::game::zones::create_object;
        use crate::types::actions::GameAction;
        use crate::types::events::GameEvent;
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaCostShard;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Well of Lost Dreams".to_string(),
            Zone::Battlefield,
        );
        for n in 0..5 {
            create_object(
                &mut state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
        for _ in 0..3 {
            state.players[0].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }
        state.current_trigger_event = Some(GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: 3,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        });

        let draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::X],
                        generic: 0,
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        pay.sub_ability = Some(Box::new(draw));

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        match &state.waiting_for {
            WaitingFor::PayAmountChoice { resource, max, .. } => {
                assert_eq!(
                    *resource,
                    PayableResource::Mana {
                        base_cost: ManaCost::Cost {
                            shards: vec![ManaCostShard::X],
                            generic: 0,
                        },
                        composition: ManaAmountComposition::ConcretizeX,
                        turn_face_up: None,
                    }
                );
                assert_eq!(*max, 3);
            }
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }

        let waiting_for = state.waiting_for.clone();
        let outcome = handle_resolution_choice(
            &mut state,
            waiting_for,
            GameAction::SubmitPayAmount { amount: 2 },
            &mut events,
        )
        .unwrap();
        assert!(matches!(
            outcome,
            ResolutionChoiceOutcome::WaitingFor(_)
                | ResolutionChoiceOutcome::WaitingForWithInlineTriggers(_)
                | ResolutionChoiceOutcome::ActionResult(_)
        ));
        assert_eq!(state.players[0].hand.len(), 2);
        assert_eq!(state.players[0].mana_pool.total(), 1);
    }

    /// CR 107.3f + CR 118.12: Elenda and Azor's attack trigger resolves
    /// `Effect::PayCost` for `{X}{W}{U}{B}`, not a pure X cost — this is a
    /// resolution-time cost on a triggered ability's effect text ("you may
    /// pay ... If you do, ..."), not a spell/activated-ability cost
    /// announced at cast/activation time (CR 601 doesn't apply here). #6410:
    /// the player attacked, paid an amount, and drew that many cards
    /// WITHOUT ever being charged {W}{U}{B}. The resolution-time X-payment
    /// prompt must concretize X into the FULL original cost — colored pips
    /// included — not substitute a synthetic all-generic cost that silently
    /// drops them.
    #[test]
    fn pay_x_plus_colored_mana_requires_the_colored_pips() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_resolution_choices::{
            handle_resolution_choice, ResolutionChoiceOutcome,
        };
        use crate::game::zones::create_object;
        use crate::types::actions::GameAction;
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaCostShard;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Elenda and Azor".to_string(),
            Zone::Battlefield,
        );
        for n in 0..5 {
            create_object(
                &mut state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
        // Exactly {W}{U}{B} plus 4 colorless — enough to pay X=4 ({4}{W}{U}{B})
        // and no more, so a fix that ever drops the colored requirement would
        // still pass a naive "enough total mana" check but leave W/U/B
        // untapped in the pool.
        for color in [ManaType::White, ManaType::Blue, ManaType::Black] {
            state.players[0].mana_pool.add(ManaUnit {
                color,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }
        for _ in 0..4 {
            state.players[0].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }

        let draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![
                            ManaCostShard::X,
                            ManaCostShard::White,
                            ManaCostShard::Blue,
                            ManaCostShard::Black,
                        ],
                        generic: 0,
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        pay.sub_ability = Some(Box::new(draw));

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        match &state.waiting_for {
            WaitingFor::PayAmountChoice { resource, max, .. } => {
                assert_eq!(
                    *resource,
                    PayableResource::Mana {
                        base_cost: ManaCost::Cost {
                            shards: vec![
                                ManaCostShard::X,
                                ManaCostShard::White,
                                ManaCostShard::Blue,
                                ManaCostShard::Black
                            ],
                            generic: 0,
                        },
                        composition: ManaAmountComposition::ConcretizeX,
                        turn_face_up: None,
                    },
                    "base_cost must carry the colored pips alongside X, not just per_x"
                );
                // 4 colorless available for the X portion after W/U/B are spoken for.
                assert_eq!(*max, 4);
            }
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }

        let waiting_for = state.waiting_for.clone();
        let outcome = handle_resolution_choice(
            &mut state,
            waiting_for,
            GameAction::SubmitPayAmount { amount: 4 },
            &mut events,
        )
        .unwrap();
        assert!(matches!(
            outcome,
            ResolutionChoiceOutcome::WaitingFor(_)
                | ResolutionChoiceOutcome::WaitingForWithInlineTriggers(_)
                | ResolutionChoiceOutcome::ActionResult(_)
        ));
        // All 7 mana units (4 colorless for X + W + U + B) must be spent —
        // the pre-fix code paid only 4 generic and left W/U/B untapped.
        assert!(
            state.players[0].mana_pool.is_empty(),
            "W/U/B must be paid alongside the X-derived generic, pool: {:?}",
            state.players[0].mana_pool
        );
        assert_eq!(state.players[0].hand.len(), 4, "drew X=4 cards");
    }

    /// CR 608.2d + CR 118.12: a cost of `{X}{W}` with NO white mana available
    /// can't be paid at any value of X, including 0 — there is no legal
    /// amount to offer. Pre-fix, `max_resolution_mana_x_value` collapsed
    /// "genuinely payable at X=0" and "not payable at all" into the same
    /// `max = 0`, so this shape opened a `[0, 0]` `PayAmountChoice` that let
    /// the player "choose" an impossible option, then failed with an
    /// internal `InvalidAction` on submit instead of the ordinary
    /// payment-failure path. Accepting the optional cost must instead fail
    /// immediately: no `PayAmountChoice` ever appears, `cost_payment_failed_flag`
    /// is set, and the `IfYouDo` Draw rider (gated on
    /// `!cost_payment_failed_flag`) does not fire. Sibling control case:
    /// `pay_x_plus_colored_mana_with_payable_fixed_pip_offers_zero_max_choice`
    /// below covers the genuinely-payable `X=0` shape, which must still
    /// present the prompt.
    #[test]
    fn pay_x_plus_colored_mana_with_unpayable_fixed_pip_fails_without_impossible_choice() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_payment_choices::handle_optional_effect_choice;
        use crate::game::zones::create_object;
        use crate::types::ability::{AbilityCondition, SubAbilityLink};
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaCostShard;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Elenda and Azor".to_string(),
            Zone::Battlefield,
        );
        for n in 0..5 {
            create_object(
                &mut state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
        assert!(
            state.players[0].mana_pool.is_empty(),
            "controller must have no mana at all, so not even {{W}} at X=0 is payable"
        );

        let mut draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        draw.condition = Some(AbilityCondition::effect_performed());
        draw.sub_link = SubAbilityLink::SequentialSibling;

        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::X, ManaCostShard::White],
                        generic: 0,
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        pay.sub_ability = Some(Box::new(draw));
        pay.optional = true;

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ));

        let waiting = handle_optional_effect_choice(&mut state, true, &mut events).unwrap();
        assert!(
            !matches!(waiting, WaitingFor::PayAmountChoice { .. }),
            "an unpayable fixed pip must never open a PayAmountChoice prompt \
             (CR 608.2d forbids offering an impossible choice), got {waiting:?}"
        );
        assert!(
            state.cost_payment_failed_flag,
            "PayCost with an unpayable fixed {{W}} pip must set cost_payment_failed_flag, \
             exactly like any other unaffordable resolution-time cost"
        );
        assert_eq!(
            state.players[0].hand.len(),
            0,
            "the IfYouDo Draw rider must not fire when the cost payment failed"
        );
        assert!(state.players[0].mana_pool.is_empty());
    }

    /// Control case for the above: `{X}{W}` where the player has EXACTLY one
    /// white mana and nothing else. X=0 (paying just `{W}`) IS genuinely
    /// payable, so — unlike the unpayable-fixed-pip case — accepting the
    /// optional cost MUST still present a `PayAmountChoice { min: 0, max: 0 }`
    /// prompt, and submitting 0 must pay the `{W}` (not silently no-op).
    #[test]
    fn pay_x_plus_colored_mana_with_payable_fixed_pip_offers_zero_max_choice() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_payment_choices::handle_optional_effect_choice;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::game::zones::create_object;
        use crate::types::ability::{AbilityCondition, SubAbilityLink};
        use crate::types::actions::GameAction;
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaCostShard;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Elenda and Azor".to_string(),
            Zone::Battlefield,
        );
        for n in 0..5 {
            create_object(
                &mut state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
        // Exactly {W} — enough for X=0 ({W}), nothing left over for X>0.
        state.players[0].mana_pool.add(ManaUnit {
            color: ManaType::White,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: vec![],
            grants: vec![],
            expiry: None,
        });

        let mut draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        draw.condition = Some(AbilityCondition::effect_performed());
        draw.sub_link = SubAbilityLink::SequentialSibling;

        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::X, ManaCostShard::White],
                        generic: 0,
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        pay.sub_ability = Some(Box::new(draw));
        pay.optional = true;

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ));

        let waiting = handle_optional_effect_choice(&mut state, true, &mut events).unwrap();
        match &waiting {
            WaitingFor::PayAmountChoice {
                resource, min, max, ..
            } => {
                assert_eq!(
                    *resource,
                    PayableResource::Mana {
                        base_cost: ManaCost::Cost {
                            shards: vec![ManaCostShard::X, ManaCostShard::White],
                            generic: 0,
                        },
                        composition: ManaAmountComposition::ConcretizeX,
                        turn_face_up: None,
                    }
                );
                assert_eq!(*min, 0);
                assert_eq!(*max, 0, "no spare mana beyond the {{W}} pip for X>0");
            }
            other => {
                panic!("a genuinely payable X=0 cost must still present the choice, got {other:?}")
            }
        }

        handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SubmitPayAmount { amount: 0 },
            &mut events,
        )
        .unwrap();

        assert!(
            state.players[0].mana_pool.is_empty(),
            "the {{W}} pip must be paid even though X=0"
        );
        assert_eq!(
            state.players[0].hand.len(),
            0,
            "X=0 draws zero cards, but the IfYouDo rider still fires (payment succeeded)"
        );
        assert!(!state.cost_payment_failed_flag);
    }

    /// CR 603.2 + CR 603.5 + CR 107.3a + CR 608.2c + CR 119.3 + CR 121.1:
    /// Well of Lost Dreams production-shape end-to-end. Triggered ability shape
    /// `optional PayCost { Mana { X } } → IfYouDo SequentialSibling Draw { X }`
    /// where X is capped by the life-gained amount (CR 118.1). Reproduces issue
    /// #270: clicking "Yes" then submitting X=3 must (a) deduct 3 mana,
    /// (b) draw 3 cards, (c) leave no residual `waiting_for`. The existing
    /// `pay_x_mana_from_life_gain_trigger_draws_chosen_x_cards` test
    /// intentionally elides the `optional=true` + `IfYouDo` + `SequentialSibling`
    /// wrappers, so it cannot catch regressions in the optional-Yes →
    /// PayAmountChoice → continuation glue path.
    #[test]
    fn pay_x_optional_may_pay_with_if_you_do_draw_full_chain() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_payment_choices::handle_optional_effect_choice;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::game::zones::create_object;
        use crate::types::ability::{AbilityCondition, SubAbilityLink};
        use crate::types::actions::GameAction;
        use crate::types::events::GameEvent;
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaCostShard;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Well of Lost Dreams".to_string(),
            Zone::Battlefield,
        );
        // CR 121.1: Five library cards available to draw.
        for n in 0..5 {
            create_object(
                &mut state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
        // CR 107.3a: Five generic mana to spend (X is capped by life gained,
        // not by mana — verifying max=3 not max=5 distinguishes link (b) from
        // link (a) in the four-link diagnostic ladder).
        for _ in 0..5 {
            state.players[0].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }
        // CR 119.3: Three life gained — this is the `EventContextAmount` cap.
        state.current_trigger_event = Some(GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: 3,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        });

        // CR 608.2c: Build the IfYouDo SequentialSibling Draw rider — exact
        // production AST shape from `card-data.json` for Well of Lost Dreams.
        let mut draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        draw.condition = Some(AbilityCondition::effect_performed());
        draw.sub_link = SubAbilityLink::SequentialSibling;

        // CR 603.5 + CR 107.3a: Outer optional PayCost{Mana{X}} with the
        // IfYouDo Draw attached as `sub_ability`.
        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::X],
                        generic: 0,
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        pay.sub_ability = Some(Box::new(draw));
        pay.optional = true;

        let mut events = Vec::new();

        // Step A: resolve_ability_chain → OptionalEffectChoice.
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        assert!(
            matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "expected OptionalEffectChoice (link a — optional prompt), got {:?}",
            state.waiting_for
        );

        // Step B: Accept "Yes" → PayAmountChoice with max=3 (capped by
        // life-gained=3, NOT mana=5). Fingerprint distinguishes:
        //   max=5  → trigger_event_amount() lost the cap (link b);
        //   max=3  → cap intact, continue;
        //   Priority → cost_has_x not detected (link b alt).
        let waiting = handle_optional_effect_choice(&mut state, true, &mut events).unwrap();
        match &waiting {
            WaitingFor::PayAmountChoice { resource, max, .. } => {
                assert_eq!(
                    *resource,
                    PayableResource::Mana {
                        base_cost: ManaCost::Cost {
                            shards: vec![ManaCostShard::X],
                            generic: 0,
                        },
                        composition: ManaAmountComposition::ConcretizeX,
                        turn_face_up: None,
                    }
                );
                assert_eq!(
                    *max, 3,
                    "PayAmountChoice max must be capped by life gained (3), got {max} \
                     — regression in trigger_event_amount cap or X detection"
                );
            }
            other => panic!(
                "expected PayAmountChoice after Yes (link c — deferred-stash sub_ability), \
                 got {other:?}"
            ),
        }

        // Step C: pending_continuation must hold the Draw rider with
        // optional_effect_performed=true. Link (c) regression: continuation None.
        // Link (d) regression: continuation present but performed flag false.
        let cont = state
            .active_ability_continuation()
            .expect("pending_continuation must be stashed (link c)");
        assert!(
            matches!(cont.chain.effect, Effect::Draw { .. }),
            "pending continuation must wrap the Draw rider, got {:?}",
            cont.chain.effect
        );
        assert!(
            cont.chain.context.optional_effect_performed,
            "pending_continuation.chain.context.optional_effect_performed must be true \
             after Yes (link d — set_optional_effect_performed_recursive regression)"
        );

        // Step D: Submit X=3 → 3 mana spent, 3 cards drawn, no residue.
        handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SubmitPayAmount { amount: 3 },
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state.players[0].hand.len(),
            3,
            "IfYouDo Draw{{X=3}} must draw 3 cards after Yes + Submit 3"
        );
        assert_eq!(
            state.players[0].mana_pool.total(),
            2,
            "3 of 5 mana must be spent on X cost"
        );
        // (c) No residual choice: the chain fully resolved back to priority.
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "after the Draw resolves, no residual waiting_for must remain, got {:?}",
            state.waiting_for
        );
    }

    /// CR 608.2c: Declining the outer "may pay {X}" leaves the
    /// `IfYouDo`-gated Draw sub-ability with `optional_effect_performed=false`;
    /// the gate evaluates false and nothing happens — no mana spent, no cards
    /// drawn, no residual `waiting_for`.
    #[test]
    fn pay_x_optional_may_pay_decline_does_not_draw_or_pay() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_payment_choices::handle_optional_effect_choice;
        use crate::game::zones::create_object;
        use crate::types::ability::{AbilityCondition, SubAbilityLink};
        use crate::types::events::GameEvent;
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaCostShard;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Well of Lost Dreams".to_string(),
            Zone::Battlefield,
        );
        for n in 0..5 {
            create_object(
                &mut state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
        for _ in 0..5 {
            state.players[0].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }
        state.current_trigger_event = Some(GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: 3,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        });

        let mut draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        draw.condition = Some(AbilityCondition::effect_performed());
        draw.sub_link = SubAbilityLink::SequentialSibling;

        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::X],
                        generic: 0,
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        pay.sub_ability = Some(Box::new(draw));
        pay.optional = true;

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ));

        handle_optional_effect_choice(&mut state, false, &mut events).unwrap();

        assert_eq!(
            state.players[0].hand.len(),
            0,
            "decline must not draw any cards"
        );
        assert_eq!(
            state.players[0].mana_pool.total(),
            5,
            "decline must not spend any mana"
        );
    }

    /// Shared Power-Leak-shaped fixture: an Aura controlled by P0 whose
    /// beginning-of-upkeep trigger fires for the enchanted permanent's
    /// controller P1 (the active player). The chain is
    /// `optional PayCost { Mana {X}, payer: TriggeringPlayer }`
    /// → SequentialSibling `DealDamage { target: TriggeringPlayer, 2 }`.
    /// `ability.controller` is P0 and `TriggeringPlayer` is P1 — the asymmetry
    /// that discriminates the CR 608.2 trigger-context-across-pause fix.
    #[cfg(test)]
    fn power_leak_fixture() -> (GameState, ResolvedAbility, ObjectId) {
        use crate::game::zones::create_object;
        use crate::types::ability::{QuantityExpr, SubAbilityLink, TargetFilter};
        use crate::types::events::GameEvent;
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaCostShard;
        use crate::types::phase::Phase;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        // CR 500.2 + CR 603.7c: the upkeep belongs to the enchanted permanent's
        // controller (P1) — the active player — so `TriggeringPlayer` on the
        // PhaseChanged event resolves to P1, never the Aura controller P0.
        state.active_player = PlayerId(1);

        let source_id = create_object(
            &mut state,
            CardId(600),
            PlayerId(0),
            "Power Leak".to_string(),
            Zone::Battlefield,
        );

        // CR 107.3a: give the payer (P1) mana so the {X} pay-amount prompt has a
        // positive max and `SubmitPayAmount { amount: 1 }` is legal.
        for _ in 0..5 {
            state.players[1].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }

        // CR 603.7c: the triggering event — a beginning-of-upkeep phase change.
        state.current_trigger_event = Some(GameEvent::PhaseChanged {
            phase: Phase::Upkeep,
        });

        // CR 120.1: "Power Leak deals X damage to that player" — the damage
        // recipient is `TriggeringPlayer` (P1). Fixed(2) is used in place of the
        // production ClampMin(X) shape; the recipient, not the magnitude, is
        // under test.
        let mut damage = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::TriggeringPlayer,
                damage_source: None,
                excess: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        damage.sub_link = SubAbilityLink::SequentialSibling;

        // CR 601.2c: "you may pay {X}" — optional cost paid by the triggering
        // player (P1), NOT the Aura controller.
        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::X],
                        generic: 0,
                    },
                },
                scale: None,
                payer: TargetFilter::TriggeringPlayer,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        pay.sub_ability = Some(Box::new(damage));
        pay.optional = true;

        (state, pay, source_id)
    }

    /// CR 608.2 + CR 603.7c: the primary regression discriminator. When the
    /// resolution pauses on the victim's `PayAmountChoice` and the live trigger
    /// context is cleared (as `stack::resolve_top` does once the trigger's stack
    /// entry has left the stack), the drained `DealDamage { TriggeringPlayer }`
    /// MUST still hit P1 — the player the trigger fired for — not fall back to
    /// the Aura controller P0 via `resolve_player_for_context_ref`'s bare
    /// `ability.controller` fallback. Reverting the `drain_pending_continuation`
    /// push/restore wrap flips this to P0 losing life.
    #[test]
    fn power_leak_pattern_deals_damage_to_correct_player_across_pay_amount_pause() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_payment_choices::handle_optional_effect_choice;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::types::actions::GameAction;

        let (mut state, pay, _source_id) = power_leak_fixture();
        let mut events = Vec::new();

        // Step A: optional "may pay" prompt.
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        assert!(
            matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "expected OptionalEffectChoice, got {:?}",
            state.waiting_for
        );

        // Step B: Accept → PayAmountChoice, prompting the TRIGGERING player P1.
        let waiting = handle_optional_effect_choice(&mut state, true, &mut events).unwrap();
        match &waiting {
            WaitingFor::PayAmountChoice { player, .. } => assert_eq!(
                *player,
                PlayerId(1),
                "the {{X}} payer is the triggering player P1, not the Aura controller P0"
            ),
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }

        // Reach guard: the stashed continuation is a REAL DealDamage node (never
        // Effect::Unimplemented), and it snapshotted the trigger context.
        let cont = state
            .active_ability_continuation()
            .expect("DealDamage continuation must be stashed on the pause");
        assert!(
            matches!(cont.chain.effect, Effect::DealDamage { .. }),
            "continuation must wrap the DealDamage node, got {:?}",
            cont.chain.effect
        );
        assert!(
            cont.trigger_context.is_some(),
            "pending_continuation must snapshot the trigger context at stash time \
             (CR 608.2 capture) — without it the drain cannot restore TriggeringPlayer"
        );

        // Simulate stack::resolve_top's CR 603.7c cleanup: the trigger's stack
        // entry has left the stack while the resolution is paused, so the LIVE
        // trigger context is cleared. From here only the snapshotted
        // pending_continuation.trigger_context can restore TriggeringPlayer.
        state.current_trigger_event = None;
        state.current_trigger_events.clear();
        state.current_trigger_match_count = None;
        state.current_trigger_damage_total = None;
        state.die_result_this_resolution = None;

        let p0_before = state.players[0].life;
        let p1_before = state.players[1].life;

        // Step C: submit the pay amount → drains the DealDamage continuation.
        handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SubmitPayAmount { amount: 1 },
            &mut events,
        )
        .unwrap();

        assert_eq!(
            state.players[1].life,
            p1_before - 2,
            "TriggeringPlayer (P1) must take the 2 damage after the paused drain"
        );
        assert_eq!(
            state.players[0].life, p0_before,
            "the Aura controller (P0) must NOT take damage — reverting the drain \
             push/restore wrap reproduces the bug by damaging P0 here"
        );
    }

    /// CR 601.2c + CR 608.2: declining the optional payment still runs the
    /// SequentialSibling `DealDamage` (a separate printed instruction), and it
    /// damages the triggering player P1 — never the Aura controller P0. Sibling
    /// coverage for the decline branch; the decline resolves synchronously
    /// inside `handle_optional_effect_choice`, so its trigger context is kept
    /// live by the optional-effect frame's trigger-context mechanism
    /// rather than by the drain-time snapshot under test. It guards that the
    /// `PendingContinuation::new` signature change did not regress the decline
    /// path's damage recipient.
    #[test]
    fn power_leak_pattern_declining_payment_still_damages_correct_player() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_payment_choices::handle_optional_effect_choice;

        let (mut state, pay, _source_id) = power_leak_fixture();
        let mut events = Vec::new();

        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        assert!(
            matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "expected OptionalEffectChoice, got {:?}",
            state.waiting_for
        );

        let p0_before = state.players[0].life;
        let p1_before = state.players[1].life;

        handle_optional_effect_choice(&mut state, false, &mut events).unwrap();

        // Reach guard + positive assertion: the DealDamage DID run (P1 lost
        // life), so the P0-unchanged assertion is not vacuous.
        assert_eq!(
            state.players[1].life,
            p1_before - 2,
            "declining the pay still deals the SequentialSibling damage to P1"
        );
        assert_eq!(
            state.players[0].life, p0_before,
            "the Aura controller (P0) must NOT take damage on the decline path"
        );
    }

    /// CR 120.1: baseline control — a bare `DealDamage { TriggeringPlayer }`
    /// with NO PayCost, so the chain never pauses and the live trigger context
    /// is never cleared. P1 takes the damage in one shot. This must pass
    /// identically before and after the fix, proving the no-pause path is
    /// untouched.
    #[test]
    fn warp_artifact_pattern_baseline_unaffected_by_fix() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::zones::create_object;
        use crate::types::ability::{QuantityExpr, TargetFilter};
        use crate::types::events::GameEvent;
        use crate::types::identifiers::CardId;
        use crate::types::phase::Phase;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(1);
        let source_id = create_object(
            &mut state,
            CardId(601),
            PlayerId(0),
            "Warp Artifact".to_string(),
            Zone::Battlefield,
        );
        state.current_trigger_event = Some(GameEvent::PhaseChanged {
            phase: Phase::Upkeep,
        });

        let damage = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::TriggeringPlayer,
                damage_source: None,
                excess: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );

        let p0_before = state.players[0].life;
        let p1_before = state.players[1].life;

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &damage, &mut events, 0).unwrap();

        // Reach guard: no residual pending continuation — the DealDamage fully
        // resolved in one shot (positive P1 life-loss confirms it ran).
        assert!(
            state.active_ability_continuation().is_none(),
            "the no-pause path must not stash a continuation"
        );
        assert_eq!(
            state.players[1].life,
            p1_before - 1,
            "TriggeringPlayer (P1) takes 1 damage with no pause"
        );
        assert_eq!(
            state.players[0].life, p0_before,
            "the Aura controller (P0) is never the recipient"
        );
    }

    /// CR 608.2: nested-pause carry-over discriminator for
    /// `prepend_to_pending_continuation`'s "a continuation already exists"
    /// branch. When a SECOND pause splices a new head onto a continuation that a
    /// FIRST pause already stashed, the merged continuation must keep the FIRST
    /// pause's snapshotted trigger context — an ability's resolution is anchored
    /// to its earliest pause (CR 608.2), so it must NOT re-latch to whatever
    /// trigger context happens to be live at splice time.
    ///
    /// This is a direct-call unit test on the helper rather than a full
    /// production drive. No production seam flips `current_trigger_event` (or its
    /// siblings) BETWEEN two nested stash points inside one `stack::resolve_top`:
    /// the live trigger context is set once at resolution start and cleared once
    /// at resolution end, never mid-resolution. So every currently-reachable
    /// production nested-pause has IDENTICAL live context at both stash points,
    /// and a production-path fixture therefore cannot make the two pauses' live
    /// contexts DIFFER — without a difference the test cannot tell "carried over"
    /// apart from "re-captured", which is exactly the behavior under test.
    /// Driving the helper directly with a deliberately-mutated live context is
    /// the only way to make the assertion discriminating; reverting the
    /// carry-over line to `ResolvingTriggerContext::capture(state)` flips this
    /// assertion red (it would then observe context B, the second-pause live
    /// state, instead of context A).
    #[test]
    fn nested_pause_prepend_carries_first_pause_trigger_context() {
        use crate::types::ability::QuantityExpr;
        use crate::types::events::GameEvent;
        use crate::types::game_state::{PendingContinuation, ResolvingTriggerContext};
        use crate::types::phase::Phase;

        let mut state = GameState::new_two_player(42);

        // First pause happens under live trigger context A (beginning-of-upkeep
        // phase change). Capturing here exercises the real `capture` path.
        let event_a = GameEvent::PhaseChanged {
            phase: Phase::Upkeep,
        };
        state.current_trigger_event = Some(event_a.clone());
        let context_a = ResolvingTriggerContext::capture(&state)
            .expect("context A must capture — current_trigger_event is Some");

        // Stash the FIRST pause's continuation, snapshotting context A via the
        // real constructor.
        let first_chain = make_ability(Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        });
        state.park_ability_continuation(PendingContinuation::new(Box::new(first_chain), &state));
        assert_eq!(
            state
                .active_ability_continuation()
                .and_then(|c| c.trigger_context.clone()),
            Some(context_a.clone()),
            "sanity: the first pause stashed context A"
        );

        // Between the two pauses the live context is DELIBERATELY changed to a
        // DISTINCT context B (a life change for a different player). In
        // production these would be identical; forcing a difference is what makes
        // the carry-over assertion below able to discriminate.
        let event_b = GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: 3,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        };
        state.current_trigger_event = Some(event_b.clone());
        let context_b = ResolvingTriggerContext::capture(&state)
            .expect("context B must capture — current_trigger_event is Some");
        assert_ne!(
            context_a, context_b,
            "the fixture is only discriminating if the two contexts differ"
        );

        // SECOND pause: splice a new head onto the already-stashed continuation.
        // This reaches the "existing" branch of prepend_to_pending_continuation.
        let second_head = make_ability(Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        });
        crate::game::effects::prepend_to_pending_continuation(&mut state, second_head);

        // The merged continuation must retain context A (the earliest pause),
        // NOT re-capture context B from the live state at splice time.
        let merged = state
            .active_ability_continuation()
            .expect("merge must leave a continuation stashed");
        assert_eq!(
            merged.trigger_context,
            Some(context_a),
            "CR 608.2: the spliced continuation must carry the FIRST pause's \
             trigger context (A), not re-latch to the live context (B) at splice \
             time — reverting the carry-over line to capture(state) makes this A→B"
        );
    }

    /// CR 107.3a: Accepting the optional, then submitting amount=0, is a
    /// legal payment of zero mana (the controller chooses X for the {X} cost,
    /// and 0 is legal since the trigger sets no positive lower bound). The `IfYouDo` Draw fires — the effect WAS
    /// performed (the optional was accepted and the X cost was satisfied at
    /// zero mana) — but with X=0 the Draw quantity is 0, so no cards are
    /// drawn. The performed signal must NOT be conflated with "X > 0".
    #[test]
    fn pay_x_optional_may_pay_submit_zero_pays_zero_draws_zero() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_payment_choices::handle_optional_effect_choice;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::game::zones::create_object;
        use crate::types::ability::{AbilityCondition, SubAbilityLink};
        use crate::types::actions::GameAction;
        use crate::types::events::GameEvent;
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaCostShard;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Well of Lost Dreams".to_string(),
            Zone::Battlefield,
        );
        for n in 0..5 {
            create_object(
                &mut state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
        for _ in 0..5 {
            state.players[0].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }
        state.current_trigger_event = Some(GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: 3,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        });

        let mut draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        draw.condition = Some(AbilityCondition::effect_performed());
        draw.sub_link = SubAbilityLink::SequentialSibling;

        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::X],
                        generic: 0,
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        pay.sub_ability = Some(Box::new(draw));
        pay.optional = true;

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        let waiting = handle_optional_effect_choice(&mut state, true, &mut events).unwrap();
        let _ = handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SubmitPayAmount { amount: 0 },
            &mut events,
        )
        .unwrap();

        assert_eq!(
            state.players[0].hand.len(),
            0,
            "X=0 must draw 0 cards (the Draw count IS X)"
        );
        assert_eq!(
            state.players[0].mana_pool.total(),
            5,
            "X=0 must spend 0 mana"
        );
    }

    /// CR 118.1 + CR 107.3a: PayAmountChoice `max` for the Well of Lost
    /// Dreams shape is the MIN of (player mana, life-gained). With 10 mana
    /// and only 2 life gained, max must be 2 — not 10. This pins the
    /// trigger-event-amount cap independently from the X-payable cap, so a
    /// regression that drops the event cap surfaces as max=10 here even when
    /// the basic mana check still passes.
    #[test]
    fn trigger_event_amount_for_x_payment_ignores_attackers_declared_count() {
        let mut state = GameState::new_two_player(42);
        state.current_trigger_event = Some(GameEvent::AttackersDeclared {
            attacker_ids: vec![ObjectId(99)],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        });
        assert_eq!(
            trigger_event_amount_for_x_payment(&state),
            None,
            "attack-batch attacker count must not cap pay-{{X}} (#4226)"
        );
        assert_eq!(
            trigger_event_amount(&state),
            Some(1),
            "extract_amount_from_event still exposes attacker count for other readers"
        );
    }

    #[test]
    fn pay_x_optional_max_capped_by_event_amount_not_player_mana() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_payment_choices::handle_optional_effect_choice;
        use crate::game::zones::create_object;
        use crate::types::ability::{AbilityCondition, SubAbilityLink};
        use crate::types::events::GameEvent;
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaCostShard;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Well of Lost Dreams".to_string(),
            Zone::Battlefield,
        );
        for n in 0..3 {
            create_object(
                &mut state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
        // Plenty of mana — 10 generic available.
        for _ in 0..10 {
            state.players[0].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }
        // Only 2 life gained.
        state.current_trigger_event = Some(GameEvent::LifeChanged {
            position: Default::default(),
            player_id: PlayerId(0),
            amount: 2,
            new_total: crate::types::events::LifeTotalReading::default(),
            damage_source: Default::default(),
        });

        let mut draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        draw.condition = Some(AbilityCondition::effect_performed());
        draw.sub_link = SubAbilityLink::SequentialSibling;

        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::X],
                        generic: 0,
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        pay.sub_ability = Some(Box::new(draw));
        pay.optional = true;

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        handle_optional_effect_choice(&mut state, true, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::PayAmountChoice { max, .. } => assert_eq!(
                *max, 2,
                "max must be capped by life gained (2), NOT player mana (10)"
            ),
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }
    }

    #[test]
    fn player_scope_pay_any_mana_accumulates_chosen_x_for_tail() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::game::zones::create_object;
        use crate::types::actions::GameAction;
        use crate::types::identifiers::CardId;
        use crate::types::mana::ManaCostShard;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Join Forces Source".to_string(),
            Zone::Battlefield,
        );
        for n in 0..5 {
            create_object(
                &mut state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
        for _ in 0..2 {
            state.players[0].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }
        for _ in 0..3 {
            state.players[1].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }

        let draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::X],
                        generic: 0,
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        pay.player_scope = Some(crate::types::ability::PlayerFilter::All);
        pay.sub_ability = Some(Box::new(draw));

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        match &state.waiting_for {
            WaitingFor::PayAmountChoice {
                player,
                max,
                accumulated,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*max, 2);
                assert_eq!(*accumulated, 0);
            }
            other => panic!("expected first PayAmountChoice, got {other:?}"),
        }

        let waiting_for = state.waiting_for.clone();
        handle_resolution_choice(
            &mut state,
            waiting_for,
            GameAction::SubmitPayAmount { amount: 2 },
            &mut events,
        )
        .unwrap();
        match &state.waiting_for {
            WaitingFor::PayAmountChoice {
                player,
                max,
                accumulated,
                ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert_eq!(*max, 3);
                assert_eq!(*accumulated, 2);
            }
            other => panic!("expected second PayAmountChoice, got {other:?}"),
        }

        let waiting_for = state.waiting_for.clone();
        handle_resolution_choice(
            &mut state,
            waiting_for,
            GameAction::SubmitPayAmount { amount: 1 },
            &mut events,
        )
        .unwrap();
        assert_eq!(state.players[0].hand.len(), 3);
        assert_eq!(state.players[0].mana_pool.total(), 0);
        assert_eq!(state.players[1].mana_pool.total(), 2);
    }

    /// CR 107.1c: "Pay any amount" with zero energy still pauses with
    /// `max = 0` — the player can only pick 0 (the "may" branch).
    #[test]
    fn pay_any_amount_with_zero_energy_max_is_zero() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 0;
        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayEnergy {
                amount: crate::types::ability::QuantityExpr::Ref {
                    qty: crate::types::ability::QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::PayAmountChoice { max, .. } => assert_eq!(*max, 0),
            other => panic!("expected PayAmountChoice, got {:?}", other),
        }
    }

    /// CR 119.8: An `Effect::PayCost { Life }` under CantLoseLife is unpayable —
    /// `cost_payment_failed_flag` is set and life total does not change.
    #[test]
    fn life_payment_blocked_by_cant_lose_life() {
        use crate::game::zones::create_object;
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        use crate::types::identifiers::CardId;
        use crate::types::statics::StaticMode;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(900),
            PlayerId(0),
            "Life Lock".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().static_definitions.push(
            StaticDefinition::new(StaticMode::CantLoseLife).affected(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::You),
            )),
        );

        let ability = make_ability(Effect::PayCost {
            cost: AbilityCost::PayLife {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 3 },
            },
            scale: None,
            payer: TargetFilter::Controller,
        });
        let mut events = Vec::new();
        let result = resolve(&mut state, &ability, &mut events);

        assert!(result.is_ok());
        assert!(state.cost_payment_failed_flag);
        assert_eq!(state.players[0].life, 20, "life total must not change");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::LifeChanged { .. })),
            "no LifeChanged event should be emitted"
        );
    }

    // -----------------------------------------------------------------------
    // Join Forces — CR 101.4 + CR 800.4 + CR 107.3i + CR 117.1 + CR 121.1
    //
    // Multi-player payment loop:
    //   * Each player in turn order (starting with the controller) is prompted
    //     to pay any amount of mana via `PayAmountChoice`.
    //   * The accumulated total threads through as `chosen_x` on the chained
    //     sub-effect so `Variable("X")` resolves to the total at resolution.
    //   * `state.last_effect_count` matches the running total (read by
    //     `QuantityRef::EventContextAmount` for "that much" patterns).
    // -----------------------------------------------------------------------

    /// Builds the join-forces resolution chain that the parser produces for
    /// Minds Aglow: `PayCost { Mana { X } }` with `player_scope: All` and
    /// `starting_with: Some(You)`, threading into `Draw { Variable("X") }`.
    fn build_minds_aglow_chain(source_id: ObjectId, controller: PlayerId) -> ResolvedAbility {
        use crate::types::ability::{ControllerRef, PlayerFilter};
        use crate::types::mana::ManaCostShard;

        let draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            controller,
        );
        let mut pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::X],
                        generic: 0,
                    },
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            controller,
        );
        pay.player_scope = Some(PlayerFilter::All);
        pay.starting_with = Some(ControllerRef::You.into());
        // The sub_ability inherits player_scope: All from the parser; mirror
        // that so each iteration's draw is scoped per-player.
        let mut draw = draw;
        draw.player_scope = Some(PlayerFilter::All);
        pay.sub_ability = Some(Box::new(draw));
        pay
    }

    /// Add `n` colorless mana to `player`'s mana pool.
    fn add_colorless(state: &mut GameState, player: PlayerId, n: u32) {
        for _ in 0..n {
            state.players[player.0 as usize].mana_pool.add(ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }
    }

    /// Create `n` library cards owned by `player` so Draw has cards to draw.
    fn seed_library(state: &mut GameState, player: PlayerId, n: u32) {
        use crate::game::zones::create_object;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;
        // Use a per-player CardId base offset so libraries don't collide.
        let base: u64 = 1000 + 100 * (player.0 as u64);
        for i in 0..n {
            create_object(
                state,
                CardId(base + i as u64),
                player,
                format!("P{} Card {i}", player.0),
                Zone::Library,
            );
        }
    }

    /// 4-player Minds Aglow with P0=controller, varied payments per player.
    /// P0 pays 3, P1 pays 2, P2 pays 1, P3 pays 0. The total X = 6 should
    /// flow through to each player's Draw, so all four players draw 6 cards.
    /// CR 107.3i: X has one value per resolution.
    #[test]
    fn minds_aglow_four_player_loop_each_draws_total() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::game::zones::create_object;
        use crate::types::actions::GameAction;
        use crate::types::format::FormatConfig;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        let mut state = GameState::new(FormatConfig::commander(), 4, 42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Minds Aglow".to_string(),
            Zone::Battlefield,
        );
        // 10 library cards per player so Draw 6 is safe.
        for pid in 0..4 {
            seed_library(&mut state, PlayerId(pid), 10);
        }
        // Mana budgets: P0=3, P1=2, P2=1, P3=0.
        add_colorless(&mut state, PlayerId(0), 3);
        add_colorless(&mut state, PlayerId(1), 2);
        add_colorless(&mut state, PlayerId(2), 1);

        let pay = build_minds_aglow_chain(source_id, PlayerId(0));

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();

        // First prompt: P0 (starting_with=You overrides APNAP).
        let payments: &[(PlayerId, u32)] = &[
            (PlayerId(0), 3),
            (PlayerId(1), 2),
            (PlayerId(2), 1),
            (PlayerId(3), 0),
        ];
        for (expected_player, amount) in payments {
            match &state.waiting_for {
                WaitingFor::PayAmountChoice { player, .. } => {
                    assert_eq!(*player, *expected_player, "wrong player prompted");
                }
                other => panic!("expected PayAmountChoice for {expected_player:?}, got {other:?}"),
            }
            let waiting_for = state.waiting_for.clone();
            handle_resolution_choice(
                &mut state,
                waiting_for,
                GameAction::SubmitPayAmount { amount: *amount },
                &mut events,
            )
            .unwrap();
        }

        // All four players draw 6 cards each (= total X across the loop).
        // CR 107.3i: every Variable("X") in the chain resolves to the same
        // accumulated total.
        for (pid, player) in state.players.iter().enumerate().take(4) {
            assert_eq!(
                player.hand.len(),
                6,
                "Player {} should have drawn 6 cards (total mana paid = 6)",
                pid
            );
        }
    }

    /// CR 101.4 + CR 800.4: "Starting with you" must override APNAP. In this
    /// test the active player is P2 but the spell is cast by P0; the prompt
    /// order is P0 → P1 → P2 (controller first), NOT P2 → P0 → P1.
    #[test]
    fn minds_aglow_starting_with_you_overrides_apnap() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::game::zones::create_object;
        use crate::types::actions::GameAction;
        use crate::types::format::FormatConfig;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        let mut state = GameState::new(FormatConfig::commander(), 3, 7);
        state.active_player = PlayerId(2);
        let source_id = create_object(
            &mut state,
            CardId(700),
            PlayerId(0),
            "Minds Aglow".to_string(),
            Zone::Battlefield,
        );
        for pid in 0..3 {
            seed_library(&mut state, PlayerId(pid), 5);
        }
        // Everyone pays 0 for simplicity — we only care about prompt order.
        // 0 mana available is enough since pay-any-amount allows min=0.

        let pay = build_minds_aglow_chain(source_id, PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();

        // Expected prompt sequence under "starting with you": P0, P1, P2.
        // (Without the override the order would be P2, P0, P1.)
        let expected_sequence: &[PlayerId] = &[PlayerId(0), PlayerId(1), PlayerId(2)];
        for expected_player in expected_sequence {
            match &state.waiting_for {
                WaitingFor::PayAmountChoice { player, .. } => {
                    assert_eq!(
                        *player, *expected_player,
                        "prompt order violated CR 101.4 + CR 800.4 (starting_with override)"
                    );
                }
                other => panic!("expected PayAmountChoice for {expected_player:?}, got {other:?}"),
            }
            let waiting_for = state.waiting_for.clone();
            handle_resolution_choice(
                &mut state,
                waiting_for,
                GameAction::SubmitPayAmount { amount: 0 },
                &mut events,
            )
            .unwrap();
        }

        // CR 121.1: Drawing 0 cards is a legal no-op. All players should
        // have empty hands.
        for (pid, player) in state.players.iter().enumerate().take(3) {
            assert_eq!(
                player.hand.len(),
                0,
                "Player {} should have drawn 0 cards (no mana paid)",
                pid
            );
        }
    }

    /// CR 121.1: Drawing 0 cards (and `Variable("X") = 0`) is a legal no-op.
    /// 4-player game where everyone pays 0 — no errors, all hands empty.
    #[test]
    fn minds_aglow_refusal_path_zero_total_zero_draws() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::game::zones::create_object;
        use crate::types::actions::GameAction;
        use crate::types::format::FormatConfig;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        let mut state = GameState::new(FormatConfig::commander(), 4, 11);
        let source_id = create_object(
            &mut state,
            CardId(900),
            PlayerId(0),
            "Minds Aglow".to_string(),
            Zone::Battlefield,
        );
        for pid in 0..4 {
            seed_library(&mut state, PlayerId(pid), 3);
        }

        let pay = build_minds_aglow_chain(source_id, PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();

        for _ in 0..4 {
            assert!(matches!(
                state.waiting_for,
                WaitingFor::PayAmountChoice { .. }
            ));
            let waiting_for = state.waiting_for.clone();
            handle_resolution_choice(
                &mut state,
                waiting_for,
                GameAction::SubmitPayAmount { amount: 0 },
                &mut events,
            )
            .unwrap();
        }

        for (pid, player) in state.players.iter().enumerate().take(4) {
            assert_eq!(
                player.hand.len(),
                0,
                "Player {} should have drawn 0 cards on refusal path",
                pid
            );
        }
    }

    /// 4-player game where only the caster (P0) has mana. P0 pays 5, the
    /// other three pay 0. Total X = 5 → all four players draw 5 cards.
    #[test]
    fn minds_aglow_caster_alone_pays_all() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::game::zones::create_object;
        use crate::types::actions::GameAction;
        use crate::types::format::FormatConfig;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        let mut state = GameState::new(FormatConfig::commander(), 4, 13);
        let source_id = create_object(
            &mut state,
            CardId(1100),
            PlayerId(0),
            "Minds Aglow".to_string(),
            Zone::Battlefield,
        );
        for pid in 0..4 {
            seed_library(&mut state, PlayerId(pid), 10);
        }
        // Only P0 has mana; P1/P2/P3 pay 0.
        add_colorless(&mut state, PlayerId(0), 5);

        let pay = build_minds_aglow_chain(source_id, PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();

        // P0 pays 5, others pay 0.
        let payments: &[u32] = &[5, 0, 0, 0];
        for amount in payments {
            assert!(matches!(
                state.waiting_for,
                WaitingFor::PayAmountChoice { .. }
            ));
            let waiting_for = state.waiting_for.clone();
            handle_resolution_choice(
                &mut state,
                waiting_for,
                GameAction::SubmitPayAmount { amount: *amount },
                &mut events,
            )
            .unwrap();
        }

        for (pid, player) in state.players.iter().enumerate().take(4) {
            assert_eq!(
                player.hand.len(),
                5,
                "Player {} should have drawn 5 cards (total mana paid = 5)",
                pid
            );
        }
    }

    // CR 118.1: ScaledMana base-cost multiplication — colored-pip and
    // generic-only bases scale uniformly; `times == 0` yields `{0}`.
    #[test]
    fn scale_mana_cost_repeats_colored_pip() {
        // Thelon's Curse: {U} × 3 → {U}{U}{U}.
        let base = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        };
        let scaled = scale_mana_cost(&base, 3);
        assert_eq!(
            scaled,
            ManaCost::Cost {
                shards: vec![
                    ManaCostShard::Blue,
                    ManaCostShard::Blue,
                    ManaCostShard::Blue
                ],
                generic: 0,
            }
        );
    }

    #[test]
    fn scale_mana_cost_scales_generic() {
        // Magnetic Mountain: {4} × 2 → {8}.
        let scaled = scale_mana_cost(&ManaCost::generic(4), 2);
        assert_eq!(scaled, ManaCost::generic(8));
    }

    #[test]
    fn scale_mana_cost_zero_times_is_empty() {
        // CR 118.5: {4} × 0 → {0} — trivially paid (no resources required).
        let scaled = scale_mana_cost(&ManaCost::generic(4), 0);
        assert_eq!(scaled, ManaCost::zero());
        // Colored base × 0 also collapses to {0}.
        let colored = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        };
        assert_eq!(scale_mana_cost(&colored, 0), ManaCost::zero());
    }

    // ---- "pay any amount of {R}" (per-unit mana prompt) -------------------
    //
    // No printed card parses to the per-unit shape yet (the parser leaf lands
    // separately), so these tests build Leyline Tyrant's resolution-time
    // payment directly: `PayCost { {R}, scale: Some(X) }`, the encoding of
    // "you may pay any amount of {R}. When you do, it deals that much
    // damage to any target." The source objects carry the real card names.

    fn add_pool_mana(state: &mut GameState, color: ManaType, count: usize) {
        for _ in 0..count {
            state.players[0].mana_pool.add(ManaUnit {
                color,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
            });
        }
    }

    /// A land whose only ability is `{T}: Add {R}.` (Mountain).
    fn create_red_source(
        state: &mut GameState,
        card_id: CardId,
        name: &str,
        restrictions: Vec<ManaSpendRestriction>,
    ) -> ObjectId {
        let source = create_object(
            state,
            card_id,
            PlayerId(0),
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&source).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![ManaColor::Red],
                        contribution: ManaContribution::Base,
                    },
                    restrictions,
                    grants: Vec::new(),
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );
        source
    }

    fn create_leyline_tyrant(state: &mut GameState) -> ObjectId {
        create_object(
            state,
            CardId(600),
            PlayerId(0),
            "Leyline Tyrant".to_string(),
            Zone::Battlefield,
        )
    }

    fn variable_x() -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        }
    }

    fn red_unit() -> ManaCost {
        ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        }
    }

    /// `PayCost { base, scale }` paid by the controller of `source_id`.
    fn scaled_pay(source_id: ObjectId, base: ManaCost, scale: QuantityExpr) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana { cost: base },
                scale: Some(scale),
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        )
    }

    /// Leyline Tyrant's payment followed by a "that much" rider. The rider is
    /// `Draw { EventContextAmount }` so the bound amount is observable as a
    /// hand-size delta.
    fn per_unit_red_pay_then_draw_that_many(source_id: ObjectId) -> ResolvedAbility {
        let draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut pay = scaled_pay(source_id, red_unit(), variable_x());
        pay.sub_ability = Some(Box::new(draw));
        pay
    }

    fn fill_library(state: &mut GameState, count: u64) {
        for n in 0..count {
            create_object(
                state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
    }

    fn pay_amount_prompt(state: &GameState) -> (PayableResource, u32, u32) {
        match &state.waiting_for {
            WaitingFor::PayAmountChoice {
                resource, min, max, ..
            } => (resource.clone(), *min, *max),
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }
    }

    fn submit_pay_amount(
        state: &mut GameState,
        amount: u32,
        events: &mut Vec<GameEvent>,
    ) -> Result<
        crate::game::engine_resolution_choices::ResolutionChoiceOutcome,
        crate::game::engine::EngineError,
    > {
        let waiting_for = state.waiting_for.clone();
        crate::game::engine_resolution_choices::handle_resolution_choice(
            state,
            waiting_for,
            crate::types::actions::GameAction::SubmitPayAmount { amount },
            events,
        )
    }

    /// CR 107.1c + CR 118.1 + CR 603.12a: "pay any amount of {R}" offers
    /// 0..=available red, pays `{R}` × N, and binds "that much" to N.
    #[test]
    fn pay_any_amount_per_unit_red_mana_prompts_and_pays_scaled_cost() {
        use crate::game::effects::resolve_ability_chain;

        let mut state = GameState::new_two_player(42);
        let source_id = create_leyline_tyrant(&mut state);
        fill_library(&mut state, 5);
        add_pool_mana(&mut state, ManaType::Red, 3);

        let pay = per_unit_red_pay_then_draw_that_many(source_id);
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();

        let (resource, min, max) = pay_amount_prompt(&state);
        assert_eq!(
            resource,
            PayableResource::Mana {
                base_cost: red_unit(),
                composition: ManaAmountComposition::PerUnit,
                turn_face_up: None,
            }
        );
        assert_eq!(min, 0);
        assert_eq!(max, 3);

        submit_pay_amount(&mut state, 2, &mut events).unwrap();
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Red),
            1,
            "{{R}} paid twice, not once"
        );
        assert_eq!(state.last_effect_count, Some(2));
        assert_eq!(state.players[0].hand.len(), 2, "drew that many (2)");
    }

    /// CR 107.1c + CR 118.1: `{R}` can't be paid with colorless mana, so the
    /// per-unit `max` counts only red.
    #[test]
    fn pay_any_amount_per_unit_ignores_colorless_mana_in_max() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_leyline_tyrant(&mut state);
        add_pool_mana(&mut state, ManaType::Red, 1);
        add_pool_mana(&mut state, ManaType::Colorless, 3);

        let pay = scaled_pay(source_id, red_unit(), variable_x());
        let mut events = Vec::new();
        resolve(&mut state, &pay, &mut events).unwrap();

        let (_, _, max) = pay_amount_prompt(&state);
        assert_eq!(max, 1);
    }

    /// CR 605.3b + CR 616.1: a red source whose mana may only be spent to
    /// activate abilities can't fund a resolution-time payment, so it is not
    /// counted toward `max`; the same board with an unrestricted Mountain
    /// counts it (paired reach-guard).
    #[test]
    fn pay_any_amount_per_unit_max_rejects_activation_only_red_source() {
        let mut restricted_state = GameState::new_two_player(42);
        let source_id = create_leyline_tyrant(&mut restricted_state);
        add_pool_mana(&mut restricted_state, ManaType::Red, 1);
        let restricted_land = create_red_source(
            &mut restricted_state,
            CardId(10),
            "Mountain",
            vec![ManaSpendRestriction::ActivateOnly],
        );
        let pay = scaled_pay(source_id, red_unit(), variable_x());
        let mut events = Vec::new();
        resolve(&mut restricted_state, &pay, &mut events).unwrap();
        let (_, _, max) = pay_amount_prompt(&restricted_state);
        assert_eq!(max, 1, "the activation-only red source must not count");
        assert!(!restricted_state.objects[&restricted_land].tapped);

        let mut open_state = GameState::new_two_player(42);
        let source_id = create_leyline_tyrant(&mut open_state);
        add_pool_mana(&mut open_state, ManaType::Red, 1);
        create_red_source(&mut open_state, CardId(10), "Mountain", Vec::new());
        let pay = scaled_pay(source_id, red_unit(), variable_x());
        resolve(&mut open_state, &pay, &mut events).unwrap();
        let (_, _, max) = pay_amount_prompt(&open_state);
        assert_eq!(max, 2, "an unrestricted Mountain counts toward max");
    }

    /// CR 605.3a: an untapped Mountain ("{T}: Add {R}.") counts toward `max`
    /// and is tapped when the chosen amount needs it.
    #[test]
    fn pay_any_amount_per_unit_counts_and_taps_auto_tappable_red_source() {
        use crate::game::effects::resolve_ability_chain;

        let mut state = GameState::new_two_player(42);
        let source_id = create_leyline_tyrant(&mut state);
        fill_library(&mut state, 5);
        add_pool_mana(&mut state, ManaType::Red, 1);
        let mountain = create_red_source(&mut state, CardId(10), "Mountain", Vec::new());

        let pay = per_unit_red_pay_then_draw_that_many(source_id);
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        let (_, _, max) = pay_amount_prompt(&state);
        assert_eq!(max, 2);

        submit_pay_amount(&mut state, 2, &mut events).unwrap();
        assert!(state.objects[&mountain].tapped, "Mountain tapped for {{R}}");
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 0);
        assert_eq!(state.players[0].hand.len(), 2);
    }

    /// CR 107.1c + CR 118.5: zero is always a legal amount — `{R}` × 0 is
    /// `{0}`, paid by acknowledgment — so the prompt opens even with no mana,
    /// and choosing 0 binds "that much" to 0 (CR 120.8: 0 damage is not dealt).
    #[test]
    fn pay_any_amount_per_unit_zero_is_always_offered() {
        use crate::game::effects::resolve_ability_chain;

        let mut state = GameState::new_two_player(42);
        let source_id = create_leyline_tyrant(&mut state);
        fill_library(&mut state, 5);

        let pay = per_unit_red_pay_then_draw_that_many(source_id);
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        assert!(
            !state.cost_payment_failed_flag,
            "an empty pool must not fail the payment"
        );
        let (_, min, max) = pay_amount_prompt(&state);
        assert_eq!((min, max), (0, 0));

        submit_pay_amount(&mut state, 0, &mut events).unwrap();
        assert_eq!(state.last_effect_count, Some(0));
        assert!(state.players[0].hand.is_empty(), "drew 0 cards");
    }

    /// The shared range guard rejects an amount above `max` before anything
    /// is paid; the same board accepts `max` itself (paired positive).
    #[test]
    fn pay_any_amount_per_unit_submit_above_max_is_rejected_without_payment() {
        use crate::game::effects::resolve_ability_chain;

        let mut state = GameState::new_two_player(42);
        let source_id = create_leyline_tyrant(&mut state);
        fill_library(&mut state, 5);
        add_pool_mana(&mut state, ManaType::Red, 3);
        let pay = per_unit_red_pay_then_draw_that_many(source_id);
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        let (_, _, max) = pay_amount_prompt(&state);
        assert_eq!(max, 3);
        let last_effect_count_before = state.last_effect_count;

        assert!(submit_pay_amount(&mut state, 4, &mut events).is_err());
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 3);
        assert_eq!(state.last_effect_count, last_effect_count_before);

        let mut fresh = GameState::new_two_player(42);
        let source_id = create_leyline_tyrant(&mut fresh);
        fill_library(&mut fresh, 5);
        add_pool_mana(&mut fresh, ManaType::Red, 3);
        let pay = per_unit_red_pay_then_draw_that_many(source_id);
        resolve_ability_chain(&mut fresh, &pay, &mut events, 0).unwrap();
        submit_pay_amount(&mut fresh, 3, &mut events).unwrap();
        assert_eq!(fresh.players[0].mana_pool.count_color(ManaType::Red), 0);
        assert_eq!(fresh.players[0].hand.len(), 3);
    }

    /// CR 118.1: Thelon's Curse ("pay {U} for each creature chosen this way")
    /// scales by an already-chosen tracked-set size, not by a prompt — no
    /// `PayAmountChoice`, exactly two `{U}` paid.
    #[test]
    fn per_object_tracked_set_size_payment_mints_no_prompt() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(601),
            PlayerId(0),
            "Thelon's Curse".to_string(),
            Zone::Battlefield,
        );
        let a = create_object(
            &mut state,
            CardId(602),
            PlayerId(0),
            "Creature A".to_string(),
            Zone::Battlefield,
        );
        let b = create_object(
            &mut state,
            CardId(603),
            PlayerId(0),
            "Creature B".to_string(),
            Zone::Battlefield,
        );
        crate::game::effects::publish_tracked_set(&mut state, vec![a, b]);
        add_pool_mana(&mut state, ManaType::Blue, 3);
        let blue_unit = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        };
        let pay = scaled_pay(
            source_id,
            blue_unit,
            QuantityExpr::Ref {
                qty: QuantityRef::TrackedSetSize,
            },
        );
        let mut events = Vec::new();
        resolve(&mut state, &pay, &mut events).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::PayAmountChoice { .. }),
            "a TrackedSetSize scale must not mint a prompt"
        );
        assert!(!state.cost_payment_failed_flag);
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Blue),
            1,
            "exactly two {{U}} paid"
        );
    }

    /// The per-unit prompt is gated on the scale carrying X, not on the
    /// scale being present: the same board mints the prompt for `X` and pays
    /// directly for `TrackedSetSize`.
    #[test]
    fn per_unit_scale_prompt_is_gated_on_x_not_on_scale() {
        let board = |scale: QuantityExpr| {
            let mut state = GameState::new_two_player(42);
            let source_id = create_leyline_tyrant(&mut state);
            let a = create_object(
                &mut state,
                CardId(602),
                PlayerId(0),
                "Creature A".to_string(),
                Zone::Battlefield,
            );
            let b = create_object(
                &mut state,
                CardId(603),
                PlayerId(0),
                "Creature B".to_string(),
                Zone::Battlefield,
            );
            crate::game::effects::publish_tracked_set(&mut state, vec![a, b]);
            add_pool_mana(&mut state, ManaType::Red, 3);
            let pay = scaled_pay(source_id, red_unit(), scale);
            let mut events = Vec::new();
            resolve(&mut state, &pay, &mut events).unwrap();
            state
        };

        let x_state = board(variable_x());
        let (resource, _, max) = pay_amount_prompt(&x_state);
        assert_eq!(
            resource,
            PayableResource::Mana {
                base_cost: red_unit(),
                composition: ManaAmountComposition::PerUnit,
                turn_face_up: None,
            }
        );
        assert_eq!(max, 3);

        let tracked_state = board(QuantityExpr::Ref {
            qty: QuantityRef::TrackedSetSize,
        });
        assert!(!matches!(
            tracked_state.waiting_for,
            WaitingFor::PayAmountChoice { .. }
        ));
        assert_eq!(
            tracked_state.players[0]
                .mana_pool
                .count_color(ManaType::Red),
            1
        );
    }

    /// F1 gate exclusion (CR 608.2d + CR 118.5): a *scaled* optional mana
    /// payment is never feasibility-gated, even with nothing payable — times=0
    /// pays {0} trivially, so the offer is always possible and must surface.
    /// Leyline Tyrant shape (base {R}, scale X) with an empty pool and no
    /// permanents but the source. Paired negative: the unfunded extort row in
    /// `super::tests` proves the same gate *does* suppress unscaled fixed-mana
    /// offers, so only the `scale: None` guard flips this assertion.
    #[test]
    fn scaled_optional_pay_cost_is_never_feasibility_gated() {
        use crate::game::effects::resolve_ability_chain;

        let mut state = GameState::new_two_player(42);
        let source_id = create_leyline_tyrant(&mut state);
        assert!(
            state.players[0].mana_pool.is_empty(),
            "reach-guard: the payer has no mana at all"
        );
        let mut pay = scaled_pay(source_id, red_unit(), variable_x());
        pay.optional = true;
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        assert!(
            matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "an unfunded pay-any-amount offer must still surface, got {:?}",
            state.waiting_for
        );
    }

    /// CR 107.3a + CR 107.3f: Elenda and Azor's `{X}{W}{U}{B}` still opens the
    /// X prompt with `ConcretizeX` and still demands the colored pips on submit.
    #[test]
    fn mana_x_path_still_concretizes_composition() {
        use crate::game::effects::resolve_ability_chain;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Elenda and Azor".to_string(),
            Zone::Battlefield,
        );
        add_pool_mana(&mut state, ManaType::White, 1);
        add_pool_mana(&mut state, ManaType::Blue, 1);
        add_pool_mana(&mut state, ManaType::Black, 1);
        add_pool_mana(&mut state, ManaType::Colorless, 2);
        let base_cost = ManaCost::Cost {
            shards: vec![
                ManaCostShard::X,
                ManaCostShard::White,
                ManaCostShard::Blue,
                ManaCostShard::Black,
            ],
            generic: 0,
        };
        let pay = ResolvedAbility::new(
            Effect::PayCost {
                cost: AbilityCost::Mana {
                    cost: base_cost.clone(),
                },
                scale: None,
                payer: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        let (resource, _, max) = pay_amount_prompt(&state);
        assert_eq!(
            resource,
            PayableResource::Mana {
                base_cost,
                composition: ManaAmountComposition::ConcretizeX,
                turn_face_up: None,
            }
        );
        assert_eq!(max, 2);

        submit_pay_amount(&mut state, 2, &mut events).unwrap();
        assert!(
            state.players[0].mana_pool.is_empty(),
            "{{2}}{{W}}{{U}}{{B}} paid in full, pool: {:?}",
            state.players[0].mana_pool
        );
    }

    /// CR 107.3i: Well of Lost Dreams caps its X by the life gained through a
    /// where-X clause; "pay any amount of {R}" has no such clause, so a
    /// trigger event amount must not cap the per-unit `max`.
    #[test]
    fn pay_any_amount_per_unit_max_is_not_capped_by_trigger_event_amount() {
        let max_with_event = |event: Option<GameEvent>| {
            let mut state = GameState::new_two_player(42);
            let source_id = create_leyline_tyrant(&mut state);
            add_pool_mana(&mut state, ManaType::Red, 3);
            state.current_trigger_event = event;
            let pay = scaled_pay(source_id, red_unit(), variable_x());
            let mut events = Vec::new();
            resolve(&mut state, &pay, &mut events).unwrap();
            pay_amount_prompt(&state).2
        };

        assert_eq!(max_with_event(None), 3);
        assert_eq!(
            max_with_event(Some(GameEvent::LifeChanged {
                position: Default::default(),
                player_id: PlayerId(0),
                amount: 1,
                new_total: crate::types::events::LifeTotalReading::default(),
                damage_source: Default::default(),
            })),
            3,
            "the trigger event's amount must not cap a per-unit payment"
        );
    }

    /// CR 107.3f + CR 118.12: both mana compositions announce the amount
    /// paid to the parked rider; Counters/Speed do not.
    #[test]
    fn paused_payment_x_announcement_classifies_both_mana_compositions_as_paid_amount() {
        use crate::game::engine_resolution_choices::paused_payment_x_announcement;
        use crate::types::game_state::ContinuationXAnnouncement;

        let paying = scaled_pay(ObjectId(1), red_unit(), variable_x());
        let prompt = |resource: PayableResource| WaitingFor::PayAmountChoice {
            player: PlayerId(0),
            resource,
            min: 0,
            max: 3,
            accumulated: 0,
            source_id: ObjectId(1),
            pending_mana_ability: None,
        };

        // Reach-guard: the classifier is entered for this paying ability.
        assert_eq!(
            paused_payment_x_announcement(&paying, &prompt(PayableResource::Energy)),
            Some(ContinuationXAnnouncement::PaidAmount)
        );
        for composition in [
            ManaAmountComposition::ConcretizeX,
            ManaAmountComposition::PerUnit,
        ] {
            assert_eq!(
                paused_payment_x_announcement(
                    &paying,
                    &prompt(PayableResource::Mana {
                        base_cost: red_unit(),
                        composition,
                        turn_face_up: None,
                    })
                ),
                Some(ContinuationXAnnouncement::PaidAmount),
                "{composition:?}"
            );
        }
        for resource in [PayableResource::Counters, PayableResource::Speed] {
            assert_eq!(
                paused_payment_x_announcement(&paying, &prompt(resource.clone())),
                None,
                "{resource:?}"
            );
        }
    }

    /// CR 119.4 + CR 118.3: Install a CantLoseLife permanent for `owner`, used
    /// to verify the "pay any amount of life" prompt clamps `max` to 0 (CR 119.8).
    fn add_cant_lose_life_permanent(state: &mut GameState, owner: PlayerId) {
        use crate::game::zones::create_object;
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        use crate::types::statics::StaticMode;
        use crate::types::zones::Zone;

        let id = create_object(
            state,
            CardId(900),
            owner,
            "Life Lock".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().static_definitions.push(
            StaticDefinition::new(StaticMode::CantLoseLife).affected(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::You),
            )),
        );
    }

    fn pay_any_life_ability() -> Effect {
        Effect::PayCost {
            cost: AbilityCost::PayLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
            },
            scale: None,
            payer: crate::types::ability::TargetFilter::Controller,
        }
    }

    /// CR 119.4 + CR 118.3: "pay any amount of life" suspends on a
    /// PayAmountChoice with `max` = current life and no life deducted yet
    /// (mirrors `pay_any_amount_of_energy_pauses_for_choice`).
    #[test]
    fn pay_any_amount_of_life_pauses_for_choice() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        let ability = make_ability(pay_any_life_ability());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::PayAmountChoice {
                player,
                resource,
                min,
                max,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*resource, PayableResource::Life);
                assert_eq!(*min, 0);
                assert_eq!(*max, 20);
            }
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }
        assert_eq!(state.players[0].life, 20, "life must not be deducted yet");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::LifeChanged { .. })),
            "no LifeChanged event until the player commits an amount"
        );
    }

    /// CR 119.8: Under a CantLoseLife lock the "pay any amount of life" prompt
    /// clamps `max` to 0 — the player can only decline (pay 0).
    #[test]
    fn pay_any_amount_of_life_clamps_max_under_cant_lose_life() {
        let mut state = GameState::new_two_player(42);
        state.players[0].life = 20;
        add_cant_lose_life_permanent(&mut state, PlayerId(0));
        let ability = make_ability(pay_any_life_ability());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::PayAmountChoice { resource, max, .. } => {
                assert_eq!(*resource, PayableResource::Life);
                assert_eq!(*max, 0, "CantLoseLife clamps the payable life to 0");
            }
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }
    }

    /// CR 119.4 + CR 603.7c + CR 608.2c: Necrodominance / Plunge into Darkness
    /// shape — optional `PayCost { PayLife, Variable X } → IfYouDo Draw
    /// { EventContextAmount }`. Accept the optional, submit 3 life: 3 life lost
    /// AND 3 cards drawn (the chosen amount binds the downstream count).
    ///
    /// Fail-on-revert: with the prompt removed the PayLife{Variable X} resolves
    /// to 0 (no prompt), `last_effect_count` is never stamped, the Draw reads 0,
    /// and life is unchanged.
    #[test]
    fn pay_any_amount_of_life_optional_then_draw_that_many() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_payment_choices::handle_optional_effect_choice;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::game::zones::create_object;
        use crate::types::ability::{AbilityCondition, SubAbilityLink, TargetFilter};
        use crate::types::actions::GameAction;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Necrodominance".to_string(),
            Zone::Battlefield,
        );
        // Five library cards available to draw.
        for n in 0..5 {
            create_object(
                &mut state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
        state.players[0].life = 20;

        // IfYouDo SequentialSibling Draw { EventContextAmount } rider.
        let mut draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        draw.condition = Some(AbilityCondition::effect_performed());
        draw.sub_link = SubAbilityLink::SequentialSibling;

        let mut pay = ResolvedAbility::new(pay_any_life_ability(), vec![], source_id, PlayerId(0));
        pay.sub_ability = Some(Box::new(draw));
        pay.optional = true;

        let mut events = Vec::new();

        // Step A: optional prompt.
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        assert!(
            matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
            "expected OptionalEffectChoice, got {:?}",
            state.waiting_for
        );

        // Step B: accept → PayAmountChoice { resource: Life, max: 20 }.
        let waiting = handle_optional_effect_choice(&mut state, true, &mut events).unwrap();
        match &waiting {
            WaitingFor::PayAmountChoice { resource, max, .. } => {
                assert_eq!(*resource, PayableResource::Life);
                assert_eq!(*max, 20);
            }
            other => panic!("expected PayAmountChoice after Yes, got {other:?}"),
        }

        // Step C: submit 3 → 3 life lost, 3 cards drawn, no residue.
        handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SubmitPayAmount { amount: 3 },
            &mut events,
        )
        .unwrap();
        assert_eq!(
            state.players[0].life, 17,
            "3 life paid via the life-loss authority"
        );
        assert_eq!(
            state.players[0].hand.len(),
            3,
            "IfYouDo Draw{{EventContextAmount=3}} draws the chosen count"
        );
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "chain must fully resolve, got {:?}",
            state.waiting_for
        );
    }

    /// CR 118.3b + CR 119.4 + CR 616.1: Public GameAction regression for a
    /// life payment whose replacement has an interactive post-effect. The
    /// submitted payment commits, but the PayAmount outer chain must remain
    /// parked until that replacement choice resolves.
    #[test]
    fn pay_amount_game_action_waits_for_interactive_life_replacement() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::zones::create_object;
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, PlayerFilter, QuantityModification,
            ReplacementDefinition, SubAbilityLink, TargetFilter,
        };
        use crate::types::actions::GameAction;
        use crate::types::replacements::ReplacementEvent;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let replacement_source = create_object(
            &mut state,
            CardId(501),
            PlayerId(0),
            "Interactive Life-Loss Modifier".to_string(),
            Zone::Battlefield,
        );
        let replacement_choice = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Controller,
                branches: vec![AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                )],
                kind: ChooseOneOfKind::Ordinary,
            },
        );
        state
            .objects
            .get_mut(&replacement_source)
            .unwrap()
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::LoseLife)
            .quantity_modification(QuantityModification::Plus { value: 0 })
            .execute(replacement_choice)]
        .into();

        let mut pay = ResolvedAbility::new(
            pay_any_life_ability(),
            vec![],
            replacement_source,
            PlayerId(0),
        );
        let mut rider = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 7 },
                player: TargetFilter::Controller,
            },
            vec![],
            replacement_source,
            PlayerId(0),
        );
        rider.sub_link = SubAbilityLink::SequentialSibling;
        pay.sub_ability = Some(Box::new(rider));

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::PayAmountChoice { .. }
        ));

        crate::game::engine::apply_as_current(
            &mut state,
            GameAction::SubmitPayAmount { amount: 3 },
        )
        .unwrap();

        assert_eq!(state.players[0].life, 17, "only the payment has committed");
        assert!(
            matches!(state.waiting_for, WaitingFor::ChooseOneOfBranch { .. }),
            "replacement choice must remain visible, got {:?}",
            state.waiting_for
        );
        assert!(
            matches!(
                state.pending_deferred_life_cost_resume,
                Some(crate::types::game_state::DeferredLifeCostResume::PayAmount { total: 3, .. })
            ),
            "the outer pay-amount action must have a typed resume owner"
        );
        assert_ne!(
            state.last_effect_count,
            Some(3),
            "the outer payment result must not publish before the replacement child"
        );

        crate::game::engine::apply_as_current(&mut state, GameAction::ChooseBranch { index: 0 })
            .unwrap();

        assert_eq!(
            state.players[0].life, 25,
            "replacement branch (+1) resolves before the parked outer rider (+7)"
        );
        assert_eq!(state.last_effect_count, Some(3));
        assert!(state.pending_deferred_life_cost_resume.is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    /// CR 119.8: Under CantLoseLife the prompt clamps max=0; submitting 0
    /// declines the payment — no life lost, the IfYouDo Draw reads 0.
    #[test]
    fn pay_any_amount_of_life_under_lock_submit_zero_draws_zero() {
        use crate::game::effects::resolve_ability_chain;
        use crate::game::engine_payment_choices::handle_optional_effect_choice;
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::game::zones::create_object;
        use crate::types::ability::{AbilityCondition, SubAbilityLink, TargetFilter};
        use crate::types::actions::GameAction;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Necrodominance".to_string(),
            Zone::Battlefield,
        );
        for n in 0..5 {
            create_object(
                &mut state,
                CardId(100 + n),
                PlayerId(0),
                format!("Card {n}"),
                Zone::Library,
            );
        }
        state.players[0].life = 20;
        add_cant_lose_life_permanent(&mut state, PlayerId(0));

        let mut draw = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                target: TargetFilter::Controller,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        draw.condition = Some(AbilityCondition::effect_performed());
        draw.sub_link = SubAbilityLink::SequentialSibling;

        let mut pay = ResolvedAbility::new(pay_any_life_ability(), vec![], source_id, PlayerId(0));
        pay.sub_ability = Some(Box::new(draw));
        pay.optional = true;

        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &pay, &mut events, 0).unwrap();
        let waiting = handle_optional_effect_choice(&mut state, true, &mut events).unwrap();
        match &waiting {
            WaitingFor::PayAmountChoice { resource, max, .. } => {
                assert_eq!(*resource, PayableResource::Life);
                assert_eq!(*max, 0, "CantLoseLife clamps max to 0");
            }
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }
        handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SubmitPayAmount { amount: 0 },
            &mut events,
        )
        .unwrap();
        assert_eq!(state.players[0].life, 20, "no life lost under the lock");
        assert_eq!(
            state.players[0].hand.len(),
            0,
            "paying 0 life draws 0 cards"
        );
    }

    // -----------------------------------------------------------------------
    // CR 118.12: a prepended `PayCost` remainder pays through the authority's
    // latched entry, and the latch belongs to its head alone.
    // -----------------------------------------------------------------------

    mod latched_remainder {
        use super::*;
        use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
        use crate::types::ability::{
            AbilityCondition, Comparator, ForwardedResultContext, PlayerFilter, RepeatContinuation,
            SubAbilityLink,
        };
        use crate::types::actions::GameAction;
        use crate::types::game_state::PendingContinuation;
        use crate::types::phase::Phase;

        /// Maralen of the Mornsong, verbatim Oracle text: a CR 121.3 can't-draw effect.
        const MARALEN_ORACLE: &str = "Players can't draw cards.\n\
            At the beginning of each player's draw step, that player loses 3 life, searches \
            their library for a card, puts it into their hand, then shuffles.";

        /// Spirit of the Labyrinth, verbatim Oracle text: a CR 121.2b one-card-per-turn limit.
        const SPIRIT_OF_THE_LABYRINTH_ORACLE: &str =
            "Each player can't draw more than one card each turn.";

        /// Stinkweed Imp, verbatim Oracle text: Dredge 5 makes each of P0's draws a replacement choice.
        const STINKWEED_IMP_ORACLE: &str = "Flying\n\
            Whenever this creature deals combat damage to a creature, destroy that creature.\n\
            Dredge 5 (If you would draw a card, you may mill five cards instead. If you do, \
            return this card from your graveyard to your hand.)";

        enum Restriction {
            Maralen,
            Spirit,
        }

        fn draw_cost(count: i32) -> AbilityCost {
            AbilityCost::EffectCost {
                effect: Box::new(Effect::Draw {
                    count: QuantityExpr::Fixed { value: count },
                    target: TargetFilter::Controller,
                }),
            }
        }

        fn pay_cost(cost: AbilityCost) -> Effect {
            Effect::PayCost {
                cost,
                scale: None,
                payer: TargetFilter::Controller,
            }
        }

        fn gain_life(amount: i32) -> Effect {
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: amount },
                player: TargetFilter::Controller,
            }
        }

        fn two_draw_legs() -> AbilityCost {
            AbilityCost::Composite {
                costs: vec![draw_cost(1), draw_cost(1)],
            }
        }

        /// "P0 has at least `count` opponents": true on these two-player boards for 1, false for 5.
        fn at_least_opponents(count: i32) -> AbilityCondition {
            AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::PlayerCount {
                        filter: PlayerFilter::Opponent,
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: count },
            }
        }

        /// PreCombatMain, P0's library staged, the restriction under P1, and (when `dredge`) Stinkweed Imp in
        /// P0's graveyard. Layers are evaluated after `build()` so every static is live.
        fn board(restriction: Restriction, dredge: bool) -> (GameRunner, ObjectId) {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.with_library_top(P0, &["L1", "L2", "L3", "L4", "L5", "L6", "L7", "L8"]);
            let source = scenario.add_creature(P0, "Draw Cost Source", 1, 1).id();
            if dredge {
                scenario
                    .add_creature_to_graveyard(P0, "Stinkweed Imp", 1, 2)
                    .from_oracle_text(STINKWEED_IMP_ORACLE);
            }
            match restriction {
                Restriction::Maralen => {
                    scenario.add_creature_from_oracle(
                        P1,
                        "Maralen of the Mornsong",
                        2,
                        3,
                        MARALEN_ORACLE,
                    );
                }
                Restriction::Spirit => {
                    scenario.add_creature_from_oracle(
                        P1,
                        "Spirit of the Labyrinth",
                        3,
                        1,
                        SPIRIT_OF_THE_LABYRINTH_ORACLE,
                    );
                }
            }
            let mut runner = scenario.build();
            crate::game::layers::evaluate_layers(runner.state_mut());
            (runner, source)
        }

        fn hand_size(state: &GameState) -> usize {
            state.players[P0.0 as usize].hand.len()
        }

        fn is_dredge_prompt_for_p0(state: &GameState) -> bool {
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { player, .. } if player == P0)
        }

        /// CR 614.17c + CR 702.52a: under Maralen each draw can't happen, so Stinkweed Imp's Dredge (a
        /// continuous replacement, never a self-replacement) is not offered for it: no prompt, nothing milled,
        /// and the Imp stays in P0's graveyard. A latched draw leg still reaches the Draw arm and is clamped.
        fn assert_dredge_not_offered(state: &GameState) {
            assert!(
                !is_dredge_prompt_for_p0(state),
                "Dredge can't replace a draw that can't happen"
            );
            let graveyard = &state.players[P0.0 as usize].graveyard;
            assert_eq!(graveyard.len(), 1, "nothing was milled");
            assert_eq!(
                state.objects[&graveyard[0]].name, "Stinkweed Imp",
                "the Imp was not returned"
            );
        }

        /// CR 118.12 + CR 118.11: the remainder a paused PayCost
        /// queues pays latched. Under Maralen the draw still reaches the Draw arm, is clamped (no Dredge:
        /// CR 614.17c), and the remainder settles paid.
        ///
        /// Revert probe: queueing the remainder `FreshChoice` refuses it before the Draw arm (flag true).
        #[test]
        fn a_prepended_pay_cost_remainder_is_latched() {
            let (mut runner, source) = board(Restriction::Maralen, true);
            let root = ResolvedAbility::new(pay_cost(two_draw_legs()), vec![], source, P0);
            let state = runner.state_mut();
            let hand_before = hand_size(state);
            crate::game::effects::prepend_remaining_pay_cost_continuation(
                state,
                &root,
                P0,
                draw_cost(1),
            );
            // Pre-seeded, so a final `false` is a positive clear by `pay::resolve`.
            state.cost_payment_failed_flag = true;
            crate::game::effects::drain_pending_continuation(state, &mut Vec::new());
            assert_dredge_not_offered(state);
            assert!(
                !state.cost_payment_failed_flag,
                "the latched remainder is paid"
            );
            assert_eq!(
                hand_size(state),
                hand_before,
                "the draw is clamped by Maralen"
            );
            assert!(state.active_ability_continuation().is_none());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));

            // Reach guard: the same board refuses a fresh choice before the Draw arm.
            let (mut runner, source) = board(Restriction::Maralen, true);
            let fresh = ResolvedAbility::new(pay_cost(draw_cost(1)), vec![], source, P0);
            let state = runner.state_mut();
            crate::game::effects::resolve_ability_chain(state, &fresh, &mut Vec::new(), 0).unwrap();
            assert!(
                state.cost_payment_failed_flag,
                "the fresh PayCost is refused"
            );
            assert!(
                !is_dredge_prompt_for_p0(state),
                "the fresh gate refuses before the Draw arm"
            );
        }

        /// CR 614.17c control + CR 702.52a: where the latched draw CAN happen (Spirit of the Labyrinth, P0's
        /// first draw this turn), Stinkweed Imp's Dredge is a legal replacement of it. Accepting mills five
        /// and returns the Imp, and the remainder settles paid.
        ///
        /// Revert probe: a can't-happen filter that ignored the per-turn allowance (refusing every draw
        /// under a limit) withholds this prompt.
        #[test]
        fn a_latched_draw_that_can_happen_offers_a_legal_dredge() {
            let (mut runner, source) = board(Restriction::Spirit, true);
            let root = ResolvedAbility::new(pay_cost(two_draw_legs()), vec![], source, P0);
            let state = runner.state_mut();
            let library_before = state.players[P0.0 as usize].library.len();
            crate::game::effects::prepend_remaining_pay_cost_continuation(
                state,
                &root,
                P0,
                draw_cost(1),
            );
            state.cost_payment_failed_flag = true;
            crate::game::effects::drain_pending_continuation(state, &mut Vec::new());
            assert!(
                is_dredge_prompt_for_p0(state),
                "the latched draw offers Dredge"
            );
            crate::game::engine::apply(state, P0, GameAction::ChooseReplacement { index: 0 })
                .expect("accepting Dredge is legal");
            let p0 = &state.players[P0.0 as usize];
            assert!(
                p0.hand
                    .iter()
                    .any(|id| state.objects[id].name == "Stinkweed Imp"),
                "Dredge returned the Imp"
            );
            assert_eq!(p0.library.len(), library_before - 5, "Dredge milled five");
            assert!(!state.cost_payment_failed_flag, "the latched draw is paid");
            assert!(state.active_ability_continuation().is_none());
        }

        /// CR 118.12 + CR 121.2b (multi-authority): the latch binds the queued head only.
        /// The head draws P0's one card; the fresh `PayCost` in its tail is then a separate choice, which
        /// Spirit of the Labyrinth refuses. Scope: on this board the head's fresh verdict is also false, so
        /// this row proves the tail is not latched; `a_prepended_pay_cost_remainder_is_latched` owns
        /// "the head pays latched".
        ///
        /// Revert probe: reading the transient without taking it lets the tail pay latched (flag false).
        #[test]
        fn a_latched_head_does_not_latch_a_fresh_pay_cost_in_its_tail() {
            let (mut runner, source) = board(Restriction::Spirit, false);
            let mut root = ResolvedAbility::new(pay_cost(two_draw_legs()), vec![], source, P0);
            root.sub_ability = Some(Box::new(ResolvedAbility::new(
                pay_cost(draw_cost(1)),
                vec![],
                source,
                P0,
            )));
            let state = runner.state_mut();
            let hand_before = hand_size(state);
            crate::game::effects::prepend_remaining_pay_cost_continuation(
                state,
                &root,
                P0,
                draw_cost(1),
            );
            crate::game::effects::drain_pending_continuation(state, &mut Vec::new());
            assert_eq!(
                hand_size(state),
                hand_before + 1,
                "the latched head reached the Draw arm and drew"
            );
            assert!(
                state.cost_payment_failed_flag,
                "the tail's fresh PayCost is refused: P0 already drew this turn (CR 121.2b)"
            );
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            assert!(state.active_ability_continuation().is_none());
        }

        /// CR 118.12 + CR 608.2c: the queued head is unconditional. The root's condition held when
        /// payment began, so a condition that no longer holds does not skip the latched head, and the
        /// independent tail stays a fresh choice.
        ///
        /// Revert probe: keeping the root's condition on the remainder skips the head. The skipped head
        /// takes its latch with it, so the tail is still a fresh choice, but it is now P0's first draw this
        /// turn and Spirit admits it (flag false).
        #[test]
        fn an_unconditional_latched_head_runs_even_if_its_root_condition_no_longer_holds() {
            let (mut runner, source) = board(Restriction::Spirit, false);
            let mut root = ResolvedAbility::new(pay_cost(two_draw_legs()), vec![], source, P0);
            root.condition = Some(at_least_opponents(5));
            let mut tail = ResolvedAbility::new(pay_cost(draw_cost(1)), vec![], source, P0);
            // An unconditional next instruction, so a skipped head would not also skip it.
            tail.sub_link = SubAbilityLink::SequentialSibling;
            root.sub_ability = Some(Box::new(tail));
            let state = runner.state_mut();
            let hand_before = hand_size(state);
            crate::game::effects::prepend_remaining_pay_cost_continuation(
                state,
                &root,
                P0,
                draw_cost(1),
            );
            crate::game::effects::drain_pending_continuation(state, &mut Vec::new());
            assert_eq!(
                hand_size(state),
                hand_before + 1,
                "the head paid latched and drew"
            );
            assert!(
                state.cost_payment_failed_flag,
                "the independent tail is a fresh choice and is refused"
            );
        }

        /// CR 118.12 + CR 608.2c: `prepend_remaining_pay_cost_before_parked_rider` queues its suffix
        /// latched ahead of an already-parked fresh rider. The rider record is fresh, so the suffix is spliced
        /// onto it, and the rider still runs exactly once.
        ///
        /// Revert probe: queueing the suffix `FreshChoice` refuses it before the Draw arm.
        #[test]
        fn a_remainder_before_a_parked_rider_is_latched_and_the_rider_runs_once() {
            let (mut runner, source) = board(Restriction::Maralen, true);
            let ability = ResolvedAbility::new(pay_cost(two_draw_legs()), vec![], source, P0);
            let life_before = runner.life(P0);
            let state = runner.state_mut();
            let hand_before = hand_size(state);
            let rider = ResolvedAbility::new(gain_life(3), vec![], source, P0);
            let parked = PendingContinuation::new(Box::new(rider), state);
            state.park_ability_continuation(parked);
            crate::game::effects::prepend_remaining_pay_cost_before_parked_rider(
                state,
                &ability,
                P0,
                draw_cost(1),
            );

            let records: Vec<&PendingContinuation> =
                state.resolution_stack.ability_continuations().collect();
            assert_eq!(
                records.len(),
                1,
                "the suffix is spliced onto the fresh rider record"
            );
            assert_eq!(
                records[0].head_payment_origin,
                ResolutionPaymentOrigin::LatchedSuffix
            );
            assert_eq!(records[0].chain.effect, pay_cost(draw_cost(1)));
            assert_eq!(
                records[0]
                    .chain
                    .sub_ability
                    .as_ref()
                    .map(|rider| &rider.effect),
                Some(&gain_life(3))
            );

            state.cost_payment_failed_flag = true;
            let mut events = Vec::new();
            crate::game::effects::drain_pending_continuation(state, &mut events);
            assert_dredge_not_offered(state);
            assert!(
                !state.cost_payment_failed_flag,
                "the latched suffix is paid"
            );
            assert_eq!(
                hand_size(state),
                hand_before,
                "the draw is clamped by Maralen"
            );
            assert!(state.active_ability_continuation().is_none());
            assert_eq!(
                runner.life(P0),
                life_before + 3,
                "the parked rider runs exactly once"
            );
        }

        /// CR 118.12 + CR 608.2c: a latched head survives the forwarded-result prune. The
        /// remainder inherits the root's empty forwarded result, and its tail depends on it, so the drain
        /// prunes the tail; the head itself does not depend on it, so the latch travels with it.
        ///
        /// Revert probe: not installing the latch in the prune arm gates the head fresh (no prompt, flag
        /// true).
        #[test]
        fn a_latched_head_survives_the_forwarded_result_prune() {
            let (mut runner, source) = board(Restriction::Maralen, true);
            let mut root = ResolvedAbility::new(pay_cost(two_draw_legs()), vec![], source, P0);
            root.context.forwarded_result_context = Some(Box::new(ForwardedResultContext {
                targets: vec![],
                object_incarnations: vec![],
                battlefield_arrivals: None,
                phase_population: false,
            }));
            root.sub_ability = Some(Box::new(ResolvedAbility::new(
                Effect::Destroy {
                    target: TargetFilter::ParentTarget,
                    cant_regenerate: false,
                },
                vec![],
                source,
                P0,
            )));
            let state = runner.state_mut();
            let hand_before = hand_size(state);
            crate::game::effects::prepend_remaining_pay_cost_continuation(
                state,
                &root,
                P0,
                draw_cost(1),
            );

            // Reach guard: the drain takes the prune arm, and the head survives the prune.
            let chain = state
                .active_ability_continuation()
                .expect("the remainder is queued")
                .chain
                .clone();
            assert!(crate::game::effects::bound_result_is_empty(&chain));
            assert!(crate::game::effects::ability_chain_depends_on_missing_forward_result(&chain));
            assert!(
                !crate::game::effects::effect_chain_depends_on_missing_forward_result(
                    &chain.effect,
                    crate::game::effects::MissingParentReferent::ForwardResult,
                )
            );

            state.cost_payment_failed_flag = true;
            crate::game::effects::drain_pending_continuation(state, &mut Vec::new());
            assert_dredge_not_offered(state);
            assert!(!state.cost_payment_failed_flag, "the latched head is paid");
            assert_eq!(
                hand_size(state),
                hand_before,
                "the draw is clamped by Maralen"
            );
            assert!(state.active_ability_continuation().is_none());
        }

        /// CR 118.12 + CR 608.2c: a later instruction prepended while a latched record is the
        /// active continuation is parked as its own record above it, never spliced ahead of the latched head.
        /// It still resolves first; the latched record drains right after it, still latched.
        ///
        /// Revert probe: splicing onto the latched record hands its latch to the new head, so the PayCost
        /// tail is gated fresh (flag true).
        #[test]
        fn a_later_prepend_parks_above_a_latched_record() {
            let (mut runner, source) = board(Restriction::Maralen, true);
            let ability = ResolvedAbility::new(pay_cost(two_draw_legs()), vec![], source, P0);
            let life_before = runner.life(P0);
            let state = runner.state_mut();
            let hand_before = hand_size(state);
            crate::game::effects::prepend_remaining_pay_cost_continuation(
                state,
                &ability,
                P0,
                draw_cost(1),
            );
            crate::game::effects::prepend_to_pending_continuation(
                state,
                ResolvedAbility::new(gain_life(10), vec![], source, P0),
            );

            let records: Vec<&PendingContinuation> =
                state.resolution_stack.ability_continuations().collect();
            assert_eq!(records.len(), 2, "the later head is its own record");
            let (latched, later) = (records[0], records[1]);
            assert_eq!(later.chain.effect, gain_life(10));
            assert_eq!(
                later.head_payment_origin,
                ResolutionPaymentOrigin::FreshChoice
            );
            assert_eq!(latched.chain.effect, pay_cost(draw_cost(1)));
            assert_eq!(
                latched.head_payment_origin,
                ResolutionPaymentOrigin::LatchedSuffix
            );

            state.cost_payment_failed_flag = true;
            let mut events = Vec::new();
            crate::game::effects::drain_pending_continuation(state, &mut events);
            let first_life_change = events
                .iter()
                .find(|event| matches!(event, GameEvent::LifeChanged { .. }));
            assert!(
                matches!(
                    first_life_change,
                    Some(GameEvent::LifeChanged { amount: 10, .. })
                ),
                "the later head resolves first, got {first_life_change:?}"
            );
            assert_dredge_not_offered(state);
            assert!(!state.cost_payment_failed_flag, "the latched head is paid");
            assert_eq!(
                hand_size(state),
                hand_before,
                "the draw is clamped by Maralen"
            );
            assert_eq!(runner.life(P0), life_before + 10);
            assert!(runner.state().active_ability_continuation().is_none());
        }

        /// A latched remainder whose root carries an "instead" override that holds on this board: the
        /// override resolves `override_effect` in place of the head, then its own `override_tail`.
        fn queue_remainder_replaced_by_an_override(
            state: &mut GameState,
            source: ObjectId,
            override_effect: Effect,
            override_tail: Effect,
        ) {
            let mut root = ResolvedAbility::new(pay_cost(two_draw_legs()), vec![], source, P0);
            let mut override_clause = ResolvedAbility::new(override_effect, vec![], source, P0);
            override_clause.condition = Some(AbilityCondition::ConditionInstead {
                inner: Box::new(at_least_opponents(1)),
            });
            override_clause.sub_ability = Some(Box::new(ResolvedAbility::new(
                override_tail,
                vec![],
                source,
                P0,
            )));
            root.sub_ability = Some(Box::new(override_clause));
            crate::game::effects::prepend_remaining_pay_cost_continuation(
                state,
                &root,
                P0,
                draw_cost(1),
            );
        }

        /// CR 118.12 + CR 614.17b (skipped head): the latch binds to the queued head node, not to
        /// the first `PayCost` the walker reaches. Here the walker's live "instead" swap replaces the head,
        /// so the head pays nothing, and the `PayCost` in the override's tail is a separate, fresh choice
        /// that Maralen refuses. Scope: the root's own not-swap verdict is not carried onto the remainder
        /// (a recorded gap); this row pins only that a head the walker replaces keeps its latch from the
        /// tail.
        ///
        /// Revert probe: reading the latch at chain-body entry without taking it leaves it for the tail,
        /// which then pays latched: the draw is clamped and the flag stays false.
        #[test]
        fn a_replaced_latched_head_does_not_latch_the_pay_cost_in_its_tail() {
            // Reach guard: the walker swaps the head and reaches the tail. P0 has not drawn this turn, so
            // Spirit admits the tail's fresh choice.
            let (mut runner, source) = board(Restriction::Spirit, false);
            let life_before = runner.life(P0);
            let state = runner.state_mut();
            let hand_before = hand_size(state);
            queue_remainder_replaced_by_an_override(
                state,
                source,
                gain_life(3),
                pay_cost(draw_cost(1)),
            );
            crate::game::effects::drain_pending_continuation(state, &mut Vec::new());
            assert_eq!(hand_size(state), hand_before + 1, "the tail drew");
            assert!(!state.cost_payment_failed_flag);
            assert_eq!(
                runner.life(P0),
                life_before + 3,
                "the override replaced the head"
            );

            let (mut runner, source) = board(Restriction::Maralen, false);
            let life_before = runner.life(P0);
            let state = runner.state_mut();
            let hand_before = hand_size(state);
            queue_remainder_replaced_by_an_override(
                state,
                source,
                gain_life(3),
                pay_cost(draw_cost(1)),
            );
            crate::game::effects::drain_pending_continuation(state, &mut Vec::new());
            assert!(
                state.cost_payment_failed_flag,
                "the tail's PayCost is a fresh choice, and Maralen refuses it"
            );
            assert_eq!(hand_size(state), hand_before);
            assert!(state.active_ability_continuation().is_none());
            assert_eq!(
                runner.life(P0),
                life_before + 3,
                "the override replaced the head"
            );
        }

        /// CR 118.12 + CR 614.17b (paying override; helper-contract fixture mirroring
        /// `a_replaced_latched_head_does_not_latch_the_pay_cost_in_its_tail`): when the "instead" override
        /// that replaces a latched head pays a cost itself, that payment takes the head's place in the node
        /// but not its latch. Nobody chose to pay it, so it is a fresh choice that Maralen refuses.
        ///
        /// Revert probe: dropping `!head_was_swapped` from the effect loop's hand-back hands the latch to
        /// the swapped-in `PayCost`, which then pays latched: the draw is clamped and the flag stays false.
        #[test]
        fn a_paying_override_of_a_latched_head_does_not_inherit_its_latch() {
            // Reach guard: the walker swaps the head for the paying override and runs its tail. P0 has not
            // drawn this turn, so Spirit admits the override's fresh choice.
            let (mut runner, source) = board(Restriction::Spirit, false);
            let life_before = runner.life(P0);
            let state = runner.state_mut();
            let hand_before = hand_size(state);
            queue_remainder_replaced_by_an_override(
                state,
                source,
                pay_cost(draw_cost(1)),
                gain_life(3),
            );
            crate::game::effects::drain_pending_continuation(state, &mut Vec::new());
            assert_eq!(hand_size(state), hand_before + 1, "the override drew");
            assert!(!state.cost_payment_failed_flag);
            assert_eq!(runner.life(P0), life_before + 3, "the override's tail ran");

            let (mut runner, source) = board(Restriction::Maralen, false);
            let life_before = runner.life(P0);
            let state = runner.state_mut();
            let hand_before = hand_size(state);
            queue_remainder_replaced_by_an_override(
                state,
                source,
                pay_cost(draw_cost(1)),
                gain_life(3),
            );
            crate::game::effects::drain_pending_continuation(state, &mut Vec::new());
            assert!(
                state.cost_payment_failed_flag,
                "the override's PayCost is a fresh choice, and Maralen refuses it"
            );
            assert_eq!(hand_size(state), hand_before);
            assert!(state.active_ability_continuation().is_none());
            assert_eq!(
                runner.life(P0),
                life_before + 3,
                "the override replaced the head and its tail ran"
            );
        }

        /// CR 118.12 + CR 608.2c (root-only gates): the remainder is one already-admitted
        /// instruction. The root's repeat count and repeat-until loop belong to their own parked frames, so
        /// the drained remainder resolves once: its latched draw is P0's only draw, and nothing re-runs it.
        ///
        /// Revert probe: keeping either repeat on the remainder re-runs it; each repeat is a fresh choice
        /// Spirit refuses (flag true).
        #[test]
        fn a_remainder_does_not_inherit_its_roots_repeat() {
            type AddRepeat = fn(&mut ResolvedAbility);
            let repeats: [(&str, AddRepeat); 2] = [
                ("repeat_for", |root| {
                    root.repeat_for = Some(QuantityExpr::Fixed { value: 3 });
                }),
                ("repeat_until", |root| {
                    root.repeat_until = Some(RepeatContinuation::WhileCondition {
                        condition: Box::new(at_least_opponents(1)),
                        max_iterations: Some(2),
                    });
                }),
            ];
            for (label, add_repeat) in repeats {
                let (mut runner, source) = board(Restriction::Spirit, false);
                let mut root = ResolvedAbility::new(pay_cost(two_draw_legs()), vec![], source, P0);
                add_repeat(&mut root);
                let state = runner.state_mut();
                let hand_before = hand_size(state);
                crate::game::effects::prepend_remaining_pay_cost_continuation(
                    state,
                    &root,
                    P0,
                    draw_cost(1),
                );
                crate::game::effects::drain_pending_continuation(state, &mut Vec::new());
                assert_eq!(
                    hand_size(state),
                    hand_before + 1,
                    "{label}: the head drew once"
                );
                assert!(
                    !state.cost_payment_failed_flag,
                    "{label}: the remainder was not re-run as a fresh choice"
                );
                assert!(state.active_ability_continuation().is_none());
            }
        }

        /// CR 118.12 + CR 608.2c (root-only gates): the root's player fan-out is not inherited. The
        /// remainder is the head node itself, so it pays latched and reaches the Draw arm under Maralen.
        ///
        /// Revert probe: keeping `player_scope` fans the remainder out into per-player legs, each a node of
        /// its own; the head's latch stays with the head, so the leg is gated fresh (flag true).
        #[test]
        fn a_remainder_does_not_inherit_its_roots_player_fan_out() {
            let (mut runner, source) = board(Restriction::Maralen, true);
            let mut root = ResolvedAbility::new(pay_cost(two_draw_legs()), vec![], source, P0);
            root.player_scope = Some(PlayerFilter::Controller);
            let state = runner.state_mut();
            let hand_before = hand_size(state);
            crate::game::effects::prepend_remaining_pay_cost_continuation(
                state,
                &root,
                P0,
                draw_cost(1),
            );
            state.cost_payment_failed_flag = true;
            crate::game::effects::drain_pending_continuation(state, &mut Vec::new());
            assert_dredge_not_offered(state);
            assert!(!state.cost_payment_failed_flag, "the latched head is paid");
            assert_eq!(
                hand_size(state),
                hand_before,
                "the draw is clamped by Maralen"
            );
            assert!(state.active_ability_continuation().is_none());
        }
    }
}

/// Tests for the resolution-time per-unit payment ceiling
/// (`casting::effect_payment_ceiling`) against printed mana producers.
#[cfg(test)]
mod ceiling_tests {
    use super::*;
    use crate::game::game_object::AttachTarget;
    use crate::game::scenario::{GameScenario, P0};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::ability::ChosenAttribute;
    use crate::types::mana::{ManaColor, ManaCostShard};
    use crate::types::phase::Phase;
    use crate::types::zones::Zone;

    const VIRTUE_OF_STRENGTH: &str =
        "If you tap a basic land for mana, it produces three times as much of that mana instead.";

    fn red_unit() -> ManaCost {
        ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        }
    }

    /// Builds a P0 board of `cards` (printed cards from the shared fixture;
    /// "Mountain" / "Island" are the scenario basics; "Virtue of Strength" is
    /// absent from the fixture and is built from its verbatim Oracle text).
    /// Caged Sun's chosen colour is Red and Fertile Ground is attached to the
    /// first Mountain. Returns the state and a source object for the payment.
    fn board(cards: &[&str], sun_color: ManaColor) -> (GameState, ObjectId) {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mut first_mountain = None;
        let mut sun = None;
        let mut aura = None;
        for &name in cards {
            match name {
                "Mountain" => {
                    let id = scenario.add_basic_land(P0, ManaColor::Red);
                    first_mountain.get_or_insert(id);
                }
                "Island" => {
                    scenario.add_basic_land(P0, ManaColor::Blue);
                }
                "Virtue of Strength" => {
                    scenario.add_enchantment_from_oracle(P0, name, VIRTUE_OF_STRENGTH);
                }
                _ => {
                    let id = scenario.add_real_card(P0, name, Zone::Battlefield, db);
                    match name {
                        "Caged Sun" => sun = Some(id),
                        "Fertile Ground" => aura = Some(id),
                        _ => {}
                    }
                }
            }
        }
        let source = scenario.add_creature(P0, "Payment Source", 1, 1).id();
        let mut runner = scenario.build();
        let state = runner.state_mut();
        if let Some(sun) = sun {
            // The as-enters choice is abandoned by `add_real_card`; set it.
            let obj = state.objects.get_mut(&sun).expect("Caged Sun");
            obj.chosen_attributes
                .retain(|a| !matches!(a, ChosenAttribute::Color(_)));
            obj.chosen_attributes
                .push(ChosenAttribute::Color(sun_color));
        }
        if let (Some(aura), Some(land)) = (aura, first_mountain) {
            state
                .objects
                .get_mut(&aura)
                .expect("Fertile Ground")
                .attached_to = Some(AttachTarget::Object(land));
            state
                .objects
                .get_mut(&land)
                .expect("Mountain")
                .attachments
                .push(aura);
        }
        state.layers_dirty.mark_full();
        (runner.state().clone(), source)
    }

    fn exact(state: &GameState, source: ObjectId, n: u32) -> bool {
        per_unit_scaled_checked(&red_unit(), n).is_some_and(|cost| {
            casting::can_pay_effect_mana_cost_after_auto_tap(
                state,
                P0,
                source,
                &cost,
                casting::PausedManaPayment::Unresumable,
            )
        })
    }

    /// The BASE algorithm: largest N <= the capacity bound the exact check
    /// accepts.
    fn base_offer(state: &GameState, source: ObjectId) -> u32 {
        let mut n = casting::effect_payment_mana_ceiling(state, P0);
        while n > 0 && !exact(state, source, n) {
            n -= 1;
        }
        n
    }

    fn offered(state: &GameState, source: ObjectId) -> u32 {
        resolution_mana_per_unit_max(state, P0, source, &red_unit())
    }

    fn simulated(state: &GameState, source: ObjectId) -> Option<u32> {
        casting::effect_payment_simulated_ceiling(state, P0, source, |n| {
            per_unit_scaled_checked(&red_unit(), n)
        })
    }

    const TABLE: &[&[&str]] = &[
        &["Mountain"],
        &["Nyxbloom Ancient", "Mountain"],
        &["Nyxbloom Ancient", "Mountain", "Mountain"],
        &["Virtue of Strength", "Mountain"],
        &["Virtue of Strength", "Great Furnace"],
        &["Mana Flare", "Mountain"],
        &["Caged Sun", "Mountain"],
        &["Lotus Petal", "Mountain"],
        &["Nyxbloom Ancient", "Mountain", "Fertile Ground"],
        &["Rugged Prairie", "Mountain"],
        &["Prophetic Prism", "Mountain"],
        &["Mountain", "Arena of Glory"],
        &["Nyxbloom Ancient", "Prophetic Prism", "Mountain"],
        &["Nyxbloom Ancient", "Rugged Prairie", "Mountain"],
        &["Island"],
    ];

    /// K1: the offered maximum is never below what the capacity-only (BASE)
    /// algorithm offered. Asserts the floor property only.
    #[test]
    fn offered_max_is_never_below_the_capacity_floor() {
        for cards in TABLE {
            let (state, source) = board(cards, ManaColor::Red);
            let base = base_offer(&state, source);
            let now = offered(&state, source);
            assert!(now >= base, "{cards:?}: offered {now} < BASE offer {base}");
        }
    }

    /// K2: on the table boards the offered maximum is the largest N the exact
    /// check accepts (completeness), with reach guards.
    #[test]
    fn offered_max_is_the_largest_exactly_payable_amount_on_table_boards() {
        for cards in TABLE {
            let (state, source) = board(cards, ManaColor::Red);
            let legacy = casting::effect_payment_mana_ceiling(&state, P0);
            let scan_to = simulated(&state, source).unwrap_or(0).max(legacy) + 8;
            let largest = (0..=scan_to)
                .rev()
                .find(|&n| n == 0 || exact(&state, source, n))
                .expect("zero is always payable");
            assert!(largest < scan_to, "{cards:?}: the scan was truncated");
            assert_eq!(offered(&state, source), largest, "{cards:?}");
            if !matches!(cards, ["Island"]) {
                assert!(largest >= 1, "{cards:?}: reach guard, a red source exists");
            }
            let plain_multiplier_board = matches!(
                cards,
                [
                    "Nyxbloom Ancient",
                    "Mountain",
                    "Mountain" | "Fertile Ground"
                ] | ["Nyxbloom Ancient", "Mountain"]
            );
            if plain_multiplier_board {
                assert!(
                    largest > legacy,
                    "{cards:?}: reach guard, the multiplier is beyond the capacity bound \
                     (largest {largest}, legacy {legacy})"
                );
            }
        }
    }

    /// K3: the simulation fires and sees the Nyxbloom multiplier.
    #[test]
    fn simulated_ceiling_sees_the_nyxbloom_multiplier() {
        let (state, source) = board(&["Nyxbloom Ancient", "Mountain"], ManaColor::Red);
        let legacy = casting::effect_payment_mana_ceiling(&state, P0);
        let v = simulated(&state, source).expect("the probe completes");
        assert!(v >= 3, "Mountain taps for three red under Nyxbloom: {v}");
        assert!(
            v > legacy,
            "simulated {v} exceeds the capacity bound {legacy}"
        );
    }

    /// K4: `max_payable_units` is the threshold of a monotone predicate;
    /// scaling overflow is `None` rather than a wrapped or huge cost.
    #[test]
    fn max_payable_units_finds_the_threshold_and_scaling_is_checked() {
        for threshold in [0u32, 1, 7, 20] {
            assert_eq!(
                casting::max_payable_units(20, |n| n <= threshold),
                threshold
            );
        }
        assert_eq!(casting::max_payable_units(0, |_| false), 0);
        assert_eq!(casting::max_payable_units(u32::MAX, |n| n <= 5), 5);

        let wide = ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        };
        assert!(per_unit_scaled_checked(&wide, u32::MAX).is_none());
        assert!(per_unit_scaled_checked(&wide, 3).is_some());
    }

    /// K4b: `x_concrete_checked` concretizes every `{X}` like
    /// `ManaCost::concretize_x`, and returns `None` rather than a wrapped or
    /// panicking cost when the generic amount does not fit in `u32`.
    #[test]
    fn x_concrete_checked_scales_every_x_and_detects_overflow() {
        let double_x = ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::X, ManaCostShard::Red],
            generic: 1,
        };
        assert_eq!(
            x_concrete_checked(&double_x, 3),
            Some(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 7,
            })
        );
        assert!(x_concrete_checked(&double_x, u32::MAX).is_none());
        // The multiplication fits but the added fixed generic does not.
        let single_x = ManaCost::Cost {
            shards: vec![ManaCostShard::X],
            generic: 1,
        };
        assert!(x_concrete_checked(&single_x, u32::MAX).is_none());
        assert_eq!(
            x_concrete_checked(&single_x, u32::MAX - 1),
            Some(ManaCost::Cost {
                shards: vec![],
                generic: u32::MAX,
            })
        );
        // No `{X}`: the cost is unchanged whatever `x` is.
        let fixed = red_unit();
        assert_eq!(x_concrete_checked(&fixed, u32::MAX), Some(fixed));
    }
}
