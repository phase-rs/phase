//! Fixed alternative life prices for untargeted library spells at priority.
use super::*;
use crate::game::{mana_sources, perf_counters};
use crate::types::mana::ManaSourcePenalty;
use crate::types::replacements::ReplacementEvent;
use std::collections::VecDeque;

// Keep room for long independent sequences. Branching reducer replays
// are expensive, so cap the entire remaining frontier at the first fork.
const TOTAL_WORK: usize = 512;
const BRANCH_WORK: usize = 96;

#[cfg(test)]
thread_local! {
    pub(super) static WORK: std::cell::Cell<(usize, usize, usize)> = const { std::cell::Cell::new((0, 0, 0)) };
}

// CR 601.2f: use the same bound alternative as settlement. Leave targets,
// other declarations and any companion cost to their own checks.
pub(in crate::game) fn fixed_price(
    state: &GameState,
    player: PlayerId,
    pending: &PendingCast,
) -> Option<AbilityCost> {
    let latch = pending.ability.context.top_of_library_cast_latch.as_ref()?;
    let price = latch.alt_cost.as_ref()?;
    let id = pending.object_id;
    let obj = state.objects.get(&id)?;
    if pending.origin_zone != Zone::Library
        || pending.casting_variant != CastingVariant::Normal
        || pending.casting_permission_index.is_some()
        || !matches!(
            pending.cast_timing_permission,
            None | Some(CastTimingRoute::Permission)
        )
        || state.resolving_stack_entry.is_some()
        || obj.modal.is_some()
        || pending.distribute.is_some()
        || !pending.unpaid_spell_costs.is_empty()
        || obj.additional_cost.is_some()
        || obj.strive_cost.is_some()
        || obj.mutate_form.is_some()
        || spell_enchant_filter(obj).is_some()
        || casting_costs::cost_has_x(&obj.mana_cost)
        || casting_costs::cost_has_x(&pending.cost)
        || !mana_payment::native_phyrexian_shards(&pending.cost).is_empty()
        || !casting_costs::build_effective_additional_cost_queue(state, player, id).is_empty()
        || casting_costs::has_defiler_choice(state, player, id)
        || !build_target_slots(state, &pending.ability).ok()?.is_empty()
        || !collect_imposed_additional_cast_costs(state, player, id, &pending.ability).is_empty()
    {
        return None;
    }
    let price = casting_costs::concretize_spell_mana_value_cost(price, obj.spell_mana_value());
    matches!(
        price,
        AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { .. }
        }
    )
    .then_some(price)
}

pub(super) fn evaluate(
    state: &GameState,
    player: PlayerId,
    prepared: &PreparedSpellCast,
) -> Option<Result<CastPaymentMode, EngineError>> {
    prepared.top_of_library_cast_latch.as_ref()?;
    // Successful nested actions merge their observations into this frame.
    // Dropping it discards them on every exit, including an early witness.
    let _frame = crate::game::lifecycle::enter_action_frame();
    let _probe = crate::game::engine::SimulationProbeGuard::enter();
    let mut pending = prepared_declaration_pending(prepared, player);
    stamp_prepared_cast_context(prepared, &mut pending.ability);
    let price = fixed_price(state, player, &pending)?;
    // CR 601.2g-h: only a life shortfall needs this window. Leave a
    // mana-only shortfall to the ordinary offer and submission paths.
    if price.is_payable_for_spell(state, player, prepared.object_id) {
        return None;
    }
    let _take = crate::game::engine_casting::ConfirmedTakeGuard::enter();
    let mut search = Search {
        player,
        prepared,
        work: 0,
        limit: TOTAL_WORK,
        fallback: None,
    };
    let mode = search.walk(state, &price);
    #[cfg(test)]
    {
        let (calls, work, cutoffs) = WORK.get();
        WORK.set((
            calls + 1,
            work + search.work,
            cutoffs + usize::from(mode.is_none() && search.fallback.is_some()),
        ));
    }
    Some(
        mode.or(search.fallback).ok_or_else(|| {
            EngineError::ActionNotAllowed("Cannot pay the spell's total cost".into())
        }),
    )
}

struct Search<'a> {
    player: PlayerId,
    prepared: &'a PreparedSpellCast,
    work: usize,
    limit: usize,
    fallback: Option<CastPaymentMode>,
}
// CR 605.1a + CR 605.3b: a tap with one fixed output and no other
// activation on its source can only add to this pool. A fixed life rider
// still needs its own activation, but doesn't read other taps or mana.
fn independent_tap(state: &GameState, id: ObjectId, ability: &AbilityDefinition) -> bool {
    use crate::types::ability::ManaProduction;
    if !matches!(ability.cost, Some(AbilityCost::Tap))
        || !ability.activation_restrictions.is_empty()
        || ability.condition.is_some()
        || ability.else_ability.is_some()
        || ability.optional
        || !matches!(&*ability.effect, Effect::Mana {
            produced: ManaProduction::Fixed { .. } | ManaProduction::Mixed { .. }
                | ManaProduction::Colorless { count: QuantityExpr::Fixed { .. } },
            restrictions, grants, expiry: None, target: None,
        } if restrictions.is_empty() && grants.is_empty())
    {
        return false;
    }
    let penalty = mana_sources::object_mana_ability_penalty(state, id, ability);
    match ability.sub_ability.as_deref() {
        None => penalty == ManaSourcePenalty::None,
        Some(rider) => {
            penalty == ManaSourcePenalty::HasIrreversibleContinuation
                && rider.condition.is_none()
                && rider.sub_ability.is_none()
                && rider.else_ability.is_none()
                && !rider.optional
                && matches!(
                    &*rider.effect,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1.. },
                        player: TargetFilter::Controller
                    }
                )
        }
    }
}

// CR 113.6 + CR 605.4a: independence is a property of the whole window. Inspect
// definitions, including a filter that can't yet pay its activation cost.
// An observer, choice or competing use keeps the full search.
fn independent_window(state: &GameState, player: PlayerId) -> bool {
    use crate::game::functioning_abilities::{
        active_replacements, active_trigger_definitions, game_functioning_statics,
        replacement_functions_in_zone,
    };
    use crate::game::triggers::trigger_definition_functions_in_zone;
    use crate::types::triggers::TriggerEventKey;
    if state.players[player.0 as usize]
        .mana_pool
        .units()
        .any(|m| !m.restrictions.is_empty() || !m.grants.is_empty())
        || !state.delayed_triggers.is_empty()
        || !state.transient_continuous_effects.is_empty()
        // CR 614.7: a replacement whose event can't happen here does nothing.
        || active_replacements(state).any(|(_, obj, def)| {
            matches!(
                def.event,
                ReplacementEvent::Tap
                    | ReplacementEvent::ProduceMana
                    | ReplacementEvent::GainLife
                    | ReplacementEvent::LoseLife
                    | ReplacementEvent::PayLife
                    | ReplacementEvent::LifeReduced
            ) && replacement_functions_in_zone(obj, def)
        })
        || game_functioning_statics(state).any(|(_, def)| {
            !matches!(
                def.mode,
                StaticMode::ModifyCost { .. }
                    | StaticMode::TopOfLibraryCastPermission { .. }
                    | StaticMode::MayLookAtTopOfLibrary { .. }
            )
        })
    {
        return false;
    }
    for obj in state.objects.values() {
        if active_trigger_definitions(state, obj).any(|active| {
            if !trigger_definition_functions_in_zone(active.definition, obj.zone) {
                return false;
            }
            let (keys, unknown) =
                crate::game::trigger_index::keys_from_trigger_def(active.definition);
            unknown
                || keys.iter().any(|key| {
                    matches!(
                        key,
                        TriggerEventKey::Taps
                            | TriggerEventKey::TapsForMana
                            | TriggerEventKey::ManaProduced
                            | TriggerEventKey::AbilityOrCopyActivated
                            | TriggerEventKey::LifeChanged
                    )
                })
        }) {
            return false;
        }
        if obj.zone != Zone::Battlefield || obj.controller_or_owner() != player {
            continue;
        }
        let mut abilities = obj.abilities.iter().filter(|a| {
            a.kind == AbilityKind::Activated
                && a.activation_zone.unwrap_or(Zone::Battlefield) == obj.zone
                && crate::game::mana_abilities::is_mana_ability(a)
        });
        if let Some(ability) = abilities.next() {
            if abilities.next().is_some() || !independent_tap(state, obj.id, ability) {
                return false;
            }
        }
    }
    true
}

impl Search<'_> {
    // CR 601.2i: the provisional entry alone isn't a cast. The same
    // announcement must have paid and emitted its one cast event.
    fn committed(&self, state: &GameState, events: &[GameEvent], announcement: u64) -> bool {
        let id = self.prepared.object_id;
        let card = self.prepared.card_id;
        let Some(paid) = state.stack_paid_facts.get(&id) else {
            return false;
        };
        state.objects.get(&id).is_some_and(|o| {
            o.zone == Zone::Stack && o.spell_announcement.is_some_and(|a| a.0 == announcement)
        }) && state
            .active_cast_announcement()
            .is_none_or(|p| p.object_id != id)
            && state.stack.iter().any(|e| {
                e.id == id
                    && e.controller == self.player
                    && matches!(&e.kind,
                StackEntryKind::Spell { card_id, actual_mana_spent, .. }
                if *card_id == card && *actual_mana_spent == paid.actual_mana_spent)
            })
            && events
                .iter()
                .filter(|event| {
                    matches!(event, GameEvent::SpellCast { object_id, card_id, controller, .. }
                    if *object_id == id && *card_id == card && *controller == self.player)
                })
                .count()
                == 1
    }

    fn copy(&mut self, state: &GameState) -> Option<Box<GameState>> {
        if self.work >= self.limit {
            self.fallback = Some(CastPaymentMode::Manual);
            return None;
        }
        self.work += 1;
        perf_counters::record_state_clone_for_legality();
        Some(Box::new(state.clone()))
    }

    fn walk(&mut self, state: &GameState, price: &AbilityCost) -> Option<CastPaymentMode> {
        let announcement = state.next_spell_announcement + 1;
        let mut root = self.copy(state)?;
        let mut prepared = self.prepared.clone();
        prepared.payment_mode = CastPaymentMode::Manual;
        let mut events = Vec::new();
        let wait = continue_with_prepared(&mut root, self.player, prepared, &mut events).ok()?;
        root.set_waiting_for(wait);
        if self.committed(&root, &events, announcement) {
            return Some(CastPaymentMode::Auto);
        }
        let mut frontier = VecDeque::from([root]);
        while let Some(node) = frontier.pop_front() {
            if !matches!(node.waiting_for, WaitingFor::ManaPayment { player, .. } if player == self.player)
                || !node.pending_cast.as_deref().is_some_and(|p| {
                    p.object_id == self.prepared.object_id && p.prepaid_finalization.is_none()
                })
            {
                // A prompt outside this search is not proof of failure.
                self.fallback = Some(CastPaymentMode::Manual);
                continue;
            }
            let mut sources = mana_sources::activatable_mana_source_selections(&node, self.player);
            let tap_mode = spell_tap_payment_mode(&node, self.player, self.prepared.object_id);
            let independent = tap_mode.is_none()
                && sources
                    .windows(2)
                    .all(|pair| pair[0].source != pair[1].source)
                && sources
                    .iter()
                    .all(|s| s.taps_for_mana.is_empty() && s.restrictions.is_empty())
                && independent_window(&node, self.player);
            if !independent {
                // CR 601.2g: tap payments can cover mana, not missing life.
                if tap_mode.is_some()
                    && price.is_payable_for_spell(&node, self.player, self.prepared.object_id)
                {
                    self.fallback = Some(CastPaymentMode::Manual);
                }
                self.limit = self.limit.min(self.work + BRANCH_WORK);
            }
            // A failed pass leaves the node available for activation even
            // when the mana pool already covers the tax.
            let mut trial = self.copy(&node)?;
            let mut events = Vec::new();
            if let Ok(wait) =
                casting_costs::finalize_mana_payment(&mut trial, self.player, &mut events)
            {
                trial.set_waiting_for(wait);
                if self.committed(&trial, &events, announcement) {
                    return Some(CastPaymentMode::Manual);
                }
                if !matches!(
                    trial.waiting_for,
                    WaitingFor::ManaPayment { .. } | WaitingFor::Priority { .. }
                ) {
                    self.fallback = Some(CastPaymentMode::Manual);
                }
            }
            if independent && casting_costs::queued_payment_shortfall(&node, self.player) {
                sources.retain(|s| s.penalty != ManaSourcePenalty::None);
            }
            sources.sort_by_key(|s| {
                s.penalty == ManaSourcePenalty::None && !is_costed_tap_mana_selection(&node, s)
            });
            for selection in sources {
                let Some(action) = exact_mana_action(&node, &selection) else {
                    continue;
                };
                let mut next = self.copy(&node)?;
                next.in_flight_spell_trigger_carrier = None;
                if let Ok(result) = apply_for_seat_with_mode(
                    &mut next,
                    self.player,
                    action,
                    PublicFinalizeMode::RulesOnly,
                ) {
                    if self.committed(&next, &result.events, announcement) {
                        return Some(CastPaymentMode::Manual);
                    }
                    frontier.push_back(next);
                    // CR 605.3b: independent fixed outputs commute. Any
                    // successful subset can be extended to this prefix.
                    if independent {
                        break;
                    }
                }
            }
        }
        None
    }
}

pub(super) fn submit(
    state: &mut GameState,
    player: PlayerId,
    mut prepared: PreparedSpellCast,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if let Some(mode) = evaluate(state, player, &prepared).transpose()? {
        if prepared.payment_mode.is_auto() && mode == CastPaymentMode::Manual {
            prepared.payment_mode = mode;
        }
    }
    continue_with_prepared(state, player, prepared, events)
}
