//! Fixed alternative life prices for untargeted library spells at priority.
use super::*;
use crate::game::functioning_abilities::{
    active_replacements, active_trigger_definitions, game_functioning_statics,
    replacement_functions_in_zone,
};
use crate::game::triggers::trigger_definition_functions_in_zone;
use crate::game::{mana_sources, perf_counters};
use crate::types::ability::ManaProduction;
use crate::types::game_state::state_copies_made;
use crate::types::mana::{ManaPool, ManaSourcePenalty};
use crate::types::replacements::ReplacementEvent;
use crate::types::triggers::TriggerEventKey;
use std::collections::VecDeque;

// Keep room for long independent sequences. Branching reducer replays
// are expensive, so cap the entire remaining frontier at the first fork.
// The limit is checked before each trial. Listing one board's sources isn't
// cut short, so its copies can run past the limit once.
const TOTAL_WORK: usize = 512;
const BRANCH_WORK: usize = 96;
// Steps that the payment checks and the mana options of one offer's search may take. They
// copy no game state, but checks grow with the price and the kinds of floating mana, and
// options with the Auras on a land and the mana it adds.
const PAYMENT_STEPS: usize = 1 << 20;

#[cfg(all(test, feature = "test-support"))]
thread_local! {
    pub(super) static PAYMENT_LIMIT: Cell<usize> = const { Cell::new(PAYMENT_STEPS) };
    // Steps charged to searches, and charges refused by the limit.
    pub(super) static PAYMENT_WORK: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    // Convoke, improvise, waterbend and delve checks, also outside a search.
    pub(super) static TAP_CHECKS: Cell<usize> = const { Cell::new(0) };
    // Searches, copies made in them, and searches that ended as unknown.
    pub(super) static WORK: Cell<(usize, usize, usize)> = const { Cell::new((0, 0, 0)) };
}

thread_local! {
    static RESPONSE: RefCell<Option<Offers>> = const { RefCell::new(None) };
    static HANDOFF: RefCell<Option<Offers>> = const { RefCell::new(None) };
    static OFFER: RefCell<Option<Budget>> = const { RefCell::new(None) };
}

// One proposal: competing grants of one face differ in `prepared`.
#[derive(PartialEq)]
struct Proposal {
    player: PlayerId,
    prepared: PreparedSpellCast,
}

struct Budget {
    // Copies made by finished searches, and the count the running one began at.
    spent: usize,
    payment_steps: usize,
    running_from: Option<u64>,
    limit: usize,
    exhausted: bool,
    results: Vec<(Proposal, Option<CastPaymentMode>)>,
}

impl Budget {
    // Every game state copied while searching, wherever the engine copied it.
    fn work(&self) -> usize {
        self.spent
            + self
                .running_from
                .map_or(0, |from| (state_copies_made() - from) as usize)
    }
}

// CR 709.3a: different faces of the same object are separate offers.
type Face = (PlayerId, ObjectId, String);

struct Offers {
    state: Option<*const GameState>,
    budgets: HashMap<Face, Budget>,
    derived: Option<ObjectId>,
}

impl Offers {
    fn on_board(&self, state: &GameState) -> bool {
        self.state.is_some_and(|board| std::ptr::eq(board, state))
    }

    fn includes(&self, state: &GameState, id: ObjectId) -> bool {
        self.on_board(state) || self.derived == Some(id)
    }
}

/// Keep the prepared board borrowed while its address identifies this response.
/// Nested validation on that same board leaves the enclosing response in place.
pub(crate) struct Response<'a> {
    _state: &'a GameState,
    previous: Option<Offers>,
}

impl<'a> Response<'a> {
    pub(crate) fn enter(state: &'a GameState) -> Option<Self> {
        RESPONSE.with_borrow_mut(|slot| {
            if slot.as_ref().is_some_and(|r| r.on_board(state)) {
                return None;
            }
            Some(Self {
                _state: state,
                previous: slot.replace(Offers {
                    state: Some(state),
                    budgets: HashMap::new(),
                    derived: None,
                }),
            })
        })
    }

    /// Passes what was found for `id` to the next cast handler, and only to it.
    pub(in crate::game) fn hand_over(self, id: ObjectId) -> Handoff {
        let mut offers = RESPONSE.take().expect("active payment response");
        offers.budgets.retain(|(_, object, _), _| *object == id);
        offers.state = None;
        offers.derived = Some(id);
        drop(self);
        HANDOFF.set(Some(offers));
        Handoff
    }
}

impl Drop for Response<'_> {
    fn drop(&mut self) {
        RESPONSE.set(self.previous.take());
    }
}

// Discard unused answers if the reducer returns before the cast handler.
pub(in crate::game) struct Handoff;

impl Drop for Handoff {
    fn drop(&mut self) {
        HANDOFF.set(None);
    }
}

// A submission can replace the board while checking the same library object.
pub(in crate::game) struct Submission(Option<Offers>);

impl Submission {
    pub(in crate::game) fn enter(state: &GameState, id: ObjectId) -> Option<Self> {
        let handoff = HANDOFF.take().filter(|offers| offers.derived == Some(id));
        if OFFER.with_borrow(Option::is_some) {
            return None;
        }
        RESPONSE.with_borrow_mut(|slot| {
            if slot.as_ref().is_some_and(|r| r.includes(state, id)) {
                return None;
            }
            let offers = handoff.unwrap_or_else(|| Offers {
                state: None,
                budgets: HashMap::new(),
                derived: Some(id),
            });
            Some(Self(slot.replace(offers)))
        })
    }
}

impl Drop for Submission {
    fn drop(&mut self) {
        RESPONSE.set(self.0.take());
    }
}

pub(crate) struct Derived(Option<ObjectId>);

/// Only a face projection or the reducer validating this very offer may
/// carry its budget onto a copy. Trial boards stay inside the active OFFER.
pub(crate) fn derived_from(state: &GameState, id: ObjectId) -> Option<Derived> {
    if OFFER.with_borrow(Option::is_some) {
        return None;
    }
    RESPONSE.with_borrow_mut(|slot| {
        let response = slot.as_mut().filter(|r| r.includes(state, id))?;
        Some(Derived(response.derived.replace(id)))
    })
}

impl Drop for Derived {
    fn drop(&mut self) {
        RESPONSE.with_borrow_mut(|slot| slot.as_mut().unwrap().derived = self.0);
    }
}

/// Nested grant checks and trial searches always use the active budget.
pub(super) struct Scope<'a> {
    _state: &'a GameState,
    face: Option<Face>,
}

impl<'a> Scope<'a> {
    pub(super) fn enter(state: &'a GameState, player: PlayerId, id: ObjectId) -> Option<Self> {
        OFFER.with_borrow_mut(|slot| {
            if slot.is_some() {
                return None;
            }
            let face = RESPONSE.with_borrow(|slot| {
                let obj = state.objects.get(&id)?;
                (obj.zone == Zone::Library && slot.as_ref()?.includes(state, id))
                    .then(|| (player, id, obj.name.clone()))
            });
            *slot = Some(
                face.as_ref()
                    .and_then(|key| {
                        RESPONSE.with_borrow_mut(|slot| slot.as_mut()?.budgets.remove(key))
                    })
                    .unwrap_or_else(|| Budget {
                        spent: 0,
                        payment_steps: 0,
                        running_from: None,
                        limit: TOTAL_WORK,
                        exhausted: false,
                        results: Vec::new(),
                    }),
            );
            Some(Self {
                _state: state,
                face,
            })
        })
    }
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        let budget = OFFER.take().unwrap();
        if let Some(face) = self.face.take() {
            RESPONSE.with_borrow_mut(|slot| {
                slot.as_mut().unwrap().budgets.insert(face, budget);
            });
        }
    }
}

/// Charges one check of whether `pool`, with taps or delve, can pay `cost` to the
/// running search. `false` ends that search as unknown, like running out of copies.
/// Other checks stay exact.
pub(super) fn charge_tap_check(pool: &ManaPool, cost: &ManaCost) -> bool {
    #[cfg(all(test, feature = "test-support"))]
    TAP_CHECKS.set(TAP_CHECKS.get() + 1);
    charge_payment(pool, cost)
}

// Each unit of the price can read each kind of mana in the pool.
fn charge_payment(pool: &ManaPool, cost: &ManaCost) -> bool {
    // The taps add at most one kind per mana type.
    let kinds = pool.shapes().count() + ManaType::ALL.len();
    charge(kinds.saturating_mul(cost.mana_value() as usize + 1))
}

/// Charges work that copies no game state to the running search. `false` ends that
/// search as unknown. Outside a search nothing is charged.
pub(in crate::game) fn charge(steps: usize) -> bool {
    OFFER.with_borrow_mut(|slot| {
        let Some(b) = slot.as_mut().filter(|b| b.running_from.is_some()) else {
            return true;
        };
        #[cfg(all(test, feature = "test-support"))]
        let limit = PAYMENT_LIMIT.get();
        #[cfg(not(all(test, feature = "test-support")))]
        let limit = PAYMENT_STEPS;
        let allowed = !b.exhausted && steps <= limit - b.payment_steps;
        if allowed {
            b.payment_steps += steps;
        }
        b.exhausted |= !allowed;
        #[cfg(all(test, feature = "test-support"))]
        {
            let (spent, refused) = PAYMENT_WORK.get();
            PAYMENT_WORK.set(if allowed {
                (spent + steps, refused)
            } else {
                (spent, refused + 1)
            });
        }
        allowed
    })
}

fn with_budget<T>(f: impl FnOnce(&mut Budget) -> T) -> T {
    OFFER.with_borrow_mut(|slot| f(slot.as_mut().expect("payment offer scope")))
}

// Searches on trial boards share work but never reuse the original board's answers.
pub(super) struct Running {
    nested: bool,
}

impl Running {
    pub(super) fn enter() -> Self {
        with_budget(|b| {
            let nested = b.running_from.is_some();
            b.running_from.get_or_insert_with(state_copies_made);
            Self { nested }
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.nested {
            with_budget(|b| {
                b.spent = b.work();
                b.running_from = None;
            });
        }
    }
}

// CR 601.2f-g: only a fixed library life price beside a mana payment can wait.
pub(in crate::game) fn waits_for_mana_window(
    state: &GameState,
    player: PlayerId,
    pending: &PendingCast,
    cost: &AbilityCost,
) -> bool {
    if !matches!(
        cost,
        AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { .. }
        }
    ) || !casting_costs::total_cost_includes_mana(&pending.cost)
    {
        return false;
    }
    let id = pending.object_id;
    let Some(obj) = state.objects.get(&id) else {
        return false;
    };
    let latch = pending.ability.context.top_of_library_cast_latch.as_deref();
    if latch.is_none_or(|latch| latch.alt_cost.is_none())
        || pending.origin_zone != Zone::Library
        // CR 716.3a + CR 721.3a: these pay the same price for their own face.
        || !matches!(
            pending.casting_variant,
            CastingVariant::Normal | CastingVariant::Adventure | CastingVariant::Omen
        )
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
        || !collect_imposed_additional_cast_costs(state, player, id, &pending.ability).is_empty()
    {
        return false;
    }
    build_target_slots(state, &pending.ability).is_ok_and(|slots| slots.is_empty())
}

/// How a cast that needs the mana window is paid, or why it can't be. `None`
/// leaves the cast to the ordinary checks.
pub(super) type Verdict = Option<Result<CastPaymentMode, EngineError>>;

pub(super) fn evaluate(
    state: &GameState,
    player: PlayerId,
    prepared: &PreparedSpellCast,
) -> Verdict {
    prepared.top_of_library_cast_latch.as_ref()?;
    let _scope = Scope::enter(state, player, prepared.object_id);
    // Successful nested actions merge their observations into this frame.
    // Dropping it discards them on every exit, including an early witness.
    let _frame = crate::game::lifecycle::enter_action_frame();
    let _probe = crate::game::engine::SimulationProbeGuard::enter();
    let mut pending = prepared_declaration_pending(prepared, player);
    stamp_prepared_cast_context(prepared, &mut pending.ability);
    let price = casting_costs::cast_alternative_ability_cost(
        state,
        player,
        pending.object_id,
        &pending.ability,
        pending.casting_variant,
        pending.casting_permission_index,
    )?;
    if !waits_for_mana_window(state, player, &pending, &price) {
        return None;
    }
    // CR 601.2g-h: only a life shortfall needs this window. Leave a
    // mana-only shortfall to the ordinary offer and submission paths.
    if price.is_payable_for_spell(state, player, prepared.object_id) {
        return None;
    }
    let mut manual = prepared.clone();
    manual.payment_mode = CastPaymentMode::Manual;
    // Two fields change no payment, so they don't tell proposals apart: the
    // displayed price skips the timing check (CR 702.8a), and an Adventure or
    // Omen is offered as its face before the cast names the variant (CR 716.3a,
    // CR 721.3a).
    let mut proposal = Proposal {
        player,
        prepared: manual.clone(),
    };
    proposal.prepared.cast_timing_permission = None;
    proposal.prepared.casting_variant = CastingVariant::Normal;
    let verdict = |mode: Option<CastPaymentMode>| {
        Some(mode.ok_or_else(|| {
            EngineError::ActionNotAllowed("Cannot pay the spell's total cost".into())
        }))
    };
    let nested = with_budget(|b| b.running_from.is_some());
    if !nested {
        if let Some(answer) = with_budget(|b| {
            b.results
                .iter()
                .find(|(p, _)| p == &proposal)
                .map(|(_, m)| *m)
        }) {
            return verdict(answer);
        }
    }
    let mode = if with_budget(|b| b.work() >= b.limit) {
        Some(CastPaymentMode::Manual)
    } else {
        let _take = crate::game::engine_casting::ConfirmedTakeGuard::enter();
        let _running = Running::enter();
        let mut search = Search {
            player,
            prepared: &manual,
            fallback: None,
        };
        #[cfg(all(test, feature = "test-support"))]
        let before = with_budget(|b| b.work());
        let witness = search.walk(state, &price);
        if with_budget(|b| b.exhausted) {
            search.fallback = Some(CastPaymentMode::Manual);
        }
        #[cfg(all(test, feature = "test-support"))]
        if !nested {
            let (calls, work, cutoffs) = WORK.get();
            WORK.set((
                calls + 1,
                work + with_budget(|b| b.work()) - before,
                cutoffs + usize::from(witness.is_none() && search.fallback.is_some()),
            ));
        }
        witness.or(search.fallback)
    };
    if !nested {
        with_budget(|b| b.results.push((proposal, mode)));
    }
    verdict(mode)
}

struct Search<'a> {
    player: PlayerId,
    prepared: &'a PreparedSpellCast,
    fallback: Option<CastPaymentMode>,
}
// CR 605.1a + CR 605.3b: a tap with one fixed output and no other
// activation on its source can only add to this pool. A fixed life rider
// still needs its own activation, but doesn't read other taps or mana.
fn independent_tap(state: &GameState, id: ObjectId, ability: &AbilityDefinition) -> bool {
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

    fn branch() {
        with_budget(|b| b.limit = b.limit.min(b.work() + BRANCH_WORK));
    }

    // `None` ends the search as unknown. Each trial can check the payment, so it is
    // charged for that as well.
    fn copy(&self, state: &GameState) -> Option<Box<GameState>> {
        let affordable = with_budget(|b| {
            b.exhausted |= b.work() >= b.limit;
            !b.exhausted
        });
        let pool = &state
            .players
            .iter()
            .find(|p| p.id == self.player)?
            .mana_pool;
        let pending = state.pending_cast.as_deref();
        let cost = pending.map_or(&self.prepared.mana_cost, |p| &p.cost);
        (affordable && charge_payment(pool, cost)).then(|| {
            perf_counters::record_state_clone_for_legality();
            Box::new(state.clone())
        })
    }

    fn walk(&mut self, state: &GameState, price: &AbilityCost) -> Option<CastPaymentMode> {
        let announcement = state.next_spell_announcement + 1;
        let mut root = self.copy(state)?;
        let prepared = self.prepared.clone();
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
            let pending = node.pending_cast.as_deref()?;
            let tap_mode = casting_costs::available_tap_payment(
                &node,
                self.player,
                pending.object_id,
                pending.casting_variant,
                &pending.cost,
            );
            let simple = tap_mode.is_none() && independent_window(&node, self.player);
            if !simple {
                Self::branch();
            }
            // CR 605.2: an activation that adds no mana can still leave fuel for delve.
            let (mut sources, rowless) =
                mana_sources::activatable_mana_sources_and_rowless_actions(&node, self.player);
            let independent = simple
                && sources
                    .windows(2)
                    .all(|pair| pair[0].source != pair[1].source)
                && sources
                    .iter()
                    .all(|s| s.taps_for_mana.is_empty() && s.restrictions.is_empty());
            if simple && !independent {
                Self::branch();
            }
            // CR 702.51a + CR 702.66a: contributors must cover what the pool lacks.
            // The other nodes try the sources, whose use can cost life.
            if let Some(mode) = tap_mode {
                if price.is_payable_for_spell(&node, self.player, pending.object_id)
                    && can_pay_from_pool_with_tap_payment_mode(
                        &node,
                        self.player,
                        pending.object_id,
                        &pending.cost,
                        mode,
                    )
                {
                    self.fallback = Some(CastPaymentMode::Manual);
                }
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
            let listed = sources.iter().filter_map(|s| exact_mana_action(&node, s));
            for action in listed.chain(rowless) {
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

/// Starts a cast under the verdict reached for `prepared`.
pub(super) fn submit(
    state: &mut GameState,
    player: PlayerId,
    mut prepared: PreparedSpellCast,
    verdict: Verdict,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if let Some(mode) = verdict.transpose()? {
        if prepared.payment_mode.is_auto() && mode == CastPaymentMode::Manual {
            prepared.payment_mode = mode;
        }
    }
    continue_with_prepared(state, player, prepared, events)
}
