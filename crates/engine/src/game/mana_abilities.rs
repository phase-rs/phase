use crate::game::cost_payability::AbilityCostLegPayability;
use crate::game::cost_payability::AbilityCostPayability;
use crate::game::functioning_abilities::static_kind_present;
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::object_reads::Reader;
pub use crate::types::ability::is_mana_ability;
use crate::types::ability::{
    chosen_player_mana_production, cost_has_component, could_be_triggered_mana_ability_body,
    is_chosen_remove_counter_cost_count, produces_mana_on_activation, AbilityCondition,
    AbilityCost, AbilityDefinition, CardSelectionMode, ChoiceType, ChoiceValue, ChosenAttribute,
    ContinuousModification, CostPaidObjectSnapshot, DoubleTarget, Effect, ManaProduction,
    ObjectSelectionCardinality, QuantityExpr, QuantityRef, ResolvedAbility, SacrificeSelection,
    TapCreaturesSelectionMode, TapStateChange, TargetFilter, TriggerDefinition,
    REMOVE_COUNTER_COST_ALL, REMOVE_COUNTER_COST_X,
};
use crate::types::counter::{CounterMatch, CounterType};
use crate::types::events::{ActivatedAbilityKind, BoundActivationCost, GameEvent, ManaTapState};
use crate::types::game_state::{
    CastPaymentMode, CostResume, DeferredLifeCostResume, DeferredObjectReservation, GameState,
    InstructionResult, LibrarySearchDeliveryResume, ManaAbilityActivationStage,
    ManaAbilityCostCursor, ManaAbilityCostParent, ManaAbilityCostParentLifecycle,
    ManaAbilityCostResolutionMode, ManaAbilityResume, ManaAmountComposition, ManaChoice,
    ManaChoiceContext, ManaChoicePrompt, ManaColorChoiceResume, ManaRecipientChoiceResume,
    ManaTriggerFixedPointResume, PausedCounterCostRemoval, PayCostKind, PayableResource,
    PendingCast, PendingCombatLifelink, PendingCostMoveResume, PendingCounterRemoval,
    PendingDamagePostCounter, PendingDamagePostLoss, PendingDiscardBatch,
    PendingDiscardForCostResume, PendingHeroEvent, PendingLiminalEntryResume, PendingManaAbility,
    PendingPlayerScopeSacrificeChoice, PendingReplacement, PendingSimultaneousTokenClause,
    PendingSimultaneousUnless, PendingSingleDiscard, PhaseTransitionProgress, ProductionOverride,
    ReplacementSubtreeBoundary, ReturnResultOccurrenceId, StackEntry, TapsForManaOccurrence,
    UnaskedManaTail, WaitingFor,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::mana::{
    ManaColor, ManaCost, ManaPipId, ManaPool, ManaType, PaymentContext, TapsForManaSelection,
};
#[cfg(test)]
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::replacements::ReplacementEvent;
use crate::types::resolution::{
    OptionalEffectPromptOwner, PendingDieRollInstruction, ResolutionStack,
};
use crate::types::statics::StaticModeKind;
use crate::types::triggers::trigger_mode_observes_mana_event;
use crate::types::zones::Zone;
use std::cell::OnceCell;
use std::collections::HashSet;

use super::casting::{activated_ability_granting_object, DiscardCostSelection};
use super::cost_payability::{eligible_exile_cost_objects, exile_cost_effective_zone};
use super::effects::mana::resolve_restrictions;
use super::engine::EngineError;
use super::filter::{matches_target_filter, FilterContext};
use super::life_costs::{self, PayLifeCostResult};
use super::mana_payment;
use super::mana_sources;
use super::mana_sources::{mana_color_to_type, mana_type_to_color};
use super::sacrifice;
use super::zone_pipeline::{self, ZoneMoveRequest, ZoneMoveResult};

/// CR 605.3a + CR 601.2h: Distinguishes whether the cost-payability check
/// inside [`mana_ability_ready_without_simulation_gated`] should treat the
/// current game state as authoritative (`Current`) or as a planning estimate
/// (`Planning`).
///
/// * `Current` — used by the activation legality gate and the readiness
///   display. Delegates to [`AbilityCost::is_payable_for_mana_ability`], which
///   checks mana affordability through the full auto-tap witness (CR 601.2g)
///   and honors tag-scoped mana via the correct ability index (CR 106.6).
/// * `Planning` — used by auto-tap source scanning. Delegates to
///   [`AbilityCost::is_payable_in`] with the known `ability_index` and
///   `ObjectLegPayment::Unguided` object legs (the mana-ability payment path
///   prompts its legs without look-ahead, as in `Current`).
///   That function already returns `true` for `AbilityCost::Mana` sub-costs
///   (CR 601.2g defers them to the mana payment step), so filter-land / Signet
///   costs are treated as payable during planning without duplicating the
///   traversal. All other components (sacrifice, pay life, discard, tap) are
///   still checked against the current game state through the same authority.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ManaPayabilityMode {
    /// Full current-state payability: mana affordability is checked now.
    Current,
    /// Planning mode: mana sub-costs are deferred; other costs checked now.
    Planning,
}

/// CR 601.2g + CR 605.3a + CR 601.2h: who is choosing a mana activation.
/// A permanent held for the in-flight spell's deferred tap cost
/// (`restrictions::payment_tap_reserved`) may still be tapped for mana by the
/// player's own activation, since it need only be untapped again when the total
/// cost is paid (the commit revalidates it). Automatic payment, affordability,
/// capacity and AI planning must not count on tapping it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ManaActivationPurpose {
    /// The engine or the AI plans the activation; held permanents are excluded.
    Planning,
    /// The player activates it; held permanents may pay.
    Explicit,
}

impl ManaActivationPurpose {
    /// CR 601.2h: whether `id` is held from this activation's tap payments.
    pub(crate) fn excludes_held(self, state: &GameState, id: ObjectId) -> bool {
        self == Self::Planning
            && (super::restrictions::payment_tap_reserved(state, id)
                || state
                    .waiting_for
                    .pending_cast_ref()
                    .is_some_and(|pending| pending.holds_replicate_tap_reservation(id)))
    }
}

/// CR 701.21a: Detects when this ability's cost sacrifices **the source itself**.
///
/// Also detects a self-`ReturnToHand` cost: either form removes the source from
/// the battlefield. Restricted to [`TargetFilter::SelfRef`] on purpose: a
/// sac-outlet mana ability that eats *other* permanents (Skirk Prospector,
/// "Sacrifice a Goblin: Add {R}") keeps its source on the battlefield and stays
/// renewable. Delegates to [`crate::types::ability::cost_has_component`] so a **bare**
/// component and one nested in a `Composite` are both matched.
///
/// Deliberately private, but privacy is a signpost rather than a barrier: it
/// removes the *convenient* route to the naive per-permanent form ("has a mana
/// ability AND no mana ability self-sacs" — which wrongly drops a permanent
/// carrying both a renewable and a self-sacrificing mana ability), and does not
/// make that form inexpressible. `AbilityCost::Sacrifice` and
/// `TargetFilter::SelfRef` are both public, so any downstream crate can rebuild
/// this predicate, and one did: `phase-ai` carried a hand-rolled
/// `ability_cost_requires_sacrifice` whose own doc said it "mirrors
/// `mana_sources::cost_requires_sacrifice` which is private to the engine
/// module". It matched only the `Composite` shape, so Gold's **bare**
/// `Sacrifice` hit its `_ => false` arm and a Gold token counted as renewable.
/// That miscount — a re-implementation drifting from the rule — is the argument
/// for keeping the classification here, not any guarantee privacy provides. The
/// only exported composition is `.any(is_renewable_mana_ability)`, which *is*
/// the per-ability filter.
fn cost_removes_self_from_battlefield(cost: &Option<AbilityCost>) -> bool {
    cost_has_component(cost, |c| {
        matches!(
            c,
            AbilityCost::Sacrifice(s) if s.target == TargetFilter::SelfRef
        ) || matches!(
            c,
            AbilityCost::ReturnToHand {
                filter: Some(TargetFilter::SelfRef),
                ..
            }
        )
    })
}

/// CR 605.1a criteria (1)-(3) + CR 701.21: a *renewable* mana ability — one that
/// produces mana (per [`produces_mana_on_activation`]) without consuming its own
/// source to do it.
///
/// This is the **development** predicate: it answers "is this permanent part of a
/// standing manabase," not "can this produce mana right now." A Treasure, Gold,
/// Lotus Petal, Black Lotus, or Chromatic Star is a one-shot conversion of a
/// permanent into mana and is deliberately **excluded**; Commander's Sphere,
/// Powerstone, Springleaf Drum, and Skirk Prospector are **included**.
///
/// For live availability use [`is_mana_source_ability`] — an untapped Treasure
/// genuinely is one mana available right now, which is why the two predicates must
/// not be unified.
///
/// **DELIBERATELY COMPOSED ON [`produces_mana_on_activation`], NOT ON
/// [`is_mana_ability`] — do not "simplify" this back.** The two predicates answer
/// different questions, so the CR 605.1a library criterion (criterion 4) must NOT
/// reach this one. A **Millikin** or **Deranged Assistant** (`{T}, Mill a card:
/// Add {C}`) and **Codie, Vociferous Codex** stop being rules mana abilities
/// under the library clause, but they do not stop being manabase permanents:
/// they still turn a tap into mana every turn without consuming themselves.
/// Composing the development predicate on the rules predicate would demote all
/// three to `ManaRole::None` through `phase-ai`'s `is_intrinsic_mana_source` ->
/// `card_value::mana_role` -> `plan::controlled_mana_sources`, deleting them from
/// manabase development and from the `mana_behind` deficit that drives mulligan
/// `keep_tier` — an AI-strength regression for a reason that has nothing to do
/// with manabase development. This composition keeps the value **unchanged for
/// every input** across the CR 605.1a amendment.
///
/// The [`yields_mana_independent_of_pool`] conjunct does the same across the
/// CR 701.10f admission: a pool doubling (Doubling Cube) became a mana ability,
/// but its yield is the pool already present, so it is not a standing manabase
/// source and this predicate's value is unchanged for every input.
///
/// Takes a single ability so callers compose with `.any()`; a permanent counts if
/// **at least one** of its mana abilities is renewable (Crystal Vein carries both
/// a renewable `{T}: Add {C}` and a self-sac `{T}, Sac: Add {C}{C}`).
pub fn is_renewable_mana_ability(ability_def: &AbilityDefinition) -> bool {
    produces_mana_on_activation(ability_def)
        // CR 701.10f: a doubling's yield is the pool already present, so it is not
        // a standing manabase source.
        && yields_mana_independent_of_pool(ability_def)
        && !cost_removes_self_from_battlefield(&ability_def.cost)
}

/// CR 701.10f: whether this ability's yield is fixed by the ability itself (a
/// root `Effect::Mana`). A pool doubling (Doubling Cube) adds "an amount of
/// mana of that type equal to the amount they already have", so its yield is
/// the pool already present: it is a mana ability, but never by itself a
/// source of mana.
fn yields_mana_independent_of_pool(ability_def: &AbilityDefinition) -> bool {
    matches!(*ability_def.effect, Effect::Mana { .. })
}

/// CR 605.1a + CR 701.10f: a mana ability that is by itself a source of mana —
/// the predicate for heuristics that count mana sources or tally available
/// mana. A Treasure counts (it genuinely is one mana available now); a pool
/// doubling does not. Equal to [`is_mana_ability`] on every ability whose root
/// is `Effect::Mana`; for routing and legality use [`is_mana_ability`].
pub fn is_mana_source_ability(ability_def: &AbilityDefinition) -> bool {
    is_mana_ability(ability_def) && yields_mana_independent_of_pool(ability_def)
}

/// CR 605.1b: A triggered ability is a mana ability iff all three hold:
///   (a) it doesn't require a target (CR 115.6),
///   (b) it triggers from the activation/resolution of an activated mana ability
///       OR from mana being added to a player's mana pool,
///   (c) it could add mana to a player's mana pool when it resolves.
///
/// Triggered mana abilities don't use the stack (CR 605.3b applies analogously);
/// they resolve immediately at the moment the trigger event occurs. This is the
/// single authority for classifying triggered mana abilities — all trigger-enqueue
/// call sites must route through this classifier.
///
/// `trigger_event` is the event that caused the trigger to fire (CR 603.7c).
///
/// Criterion (c) holds when **any** reachable link in the resolution graph (the
/// `sub_ability` chain and the `else_ability` branch at each link, per
/// CR 608.2c) could add mana. CR 605.1 makes such an ability a mana ability
/// regardless of what other effects it may generate: its non-mana links
/// (Overabundance's damage, Winter's Night's "doesn't untap" effect) resolve
/// inside immediate resolution with the mana (CR 605.4a), as an activated mana
/// ability's painland damage already does.
///
/// Criterion (b) accepts `TappedForMana` (CR 106.12a) — the per-resolution
/// event emitted whenever a `{T}`-cost mana ability resolves and produces mana,
/// which is exactly the event a `TapsForMana` triggered mana ability fires
/// from. It also accepts `ManaAdded`, because CR 605.1b explicitly includes
/// abilities that trigger from mana being added. CR 605.1b also admits
/// "triggered from the activation/resolution of an activated mana ability";
/// mana activations now emit `AbilityActivated { kind: Mana }`, but that axis is
/// not widened here: the parser strict-fails an activation trigger whose
/// untargeted body could add mana (`could_be_triggered_mana_ability_body`), so
/// no supported trigger needs inline routing from it. No printed card uses it.
///
/// A mana-echo body ("add one mana of any type that land produced") resolving
/// from a multi-type tap event still qualifies here (CR 605.1b classifies on
/// targets, event, and mana-adding ability — a choice owed at resolution is
/// not an exclusion): it resolves inside immediate resolution and pauses for
/// the SingleColor choice there (CR 608.2d), resumed by the fixed-point
/// authority without a stack entry. The `echo_distinct_types` helper below is
/// the single authority both the pause and the prompt read.
pub fn is_triggered_mana_ability(
    ability: &ResolvedAbility,
    trigger_event: Option<&GameEvent>,
) -> bool {
    // CR 605.1 + CR 605.1b: a triggered ability is a mana ability if it could
    // add mana when it resolves, regardless of what other effects it may
    // generate.
    if !visit_links_any(ability, &|link| link.effect.adds_mana_on_resolution()) {
        return false;
    }
    // (a) No target anywhere in the reachable resolution graph — mirrors the
    // activated-mana-ability guard in `is_mana_ability`. A downstream link
    // with targets (CR 115.6) disqualifies inline resolution, since the full
    // chain must resolve without interrupting for target selection.
    if chain_has_any_targets(ability) {
        return false;
    }
    // (b) CR 106.12a / CR 605.1b: triggered by a `{T}`-cost mana ability
    // resolving and producing mana, or by mana being added. See the doc comment
    // above for the deliberately-unwidened `AbilityActivated { kind: Mana }` axis.
    // A choice owed at resolution (CR 608.2d mana-echo) does NOT fail this
    // gate: classification keys on targets, event, and mana-adding ability,
    // and the fixed-point authority pauses for and resumes the choice without
    // leaving immediate resolution.
    matches!(
        trigger_event,
        Some(
            GameEvent::TappedForMana { .. }
                | GameEvent::ManaAbilityProduced { .. }
                | GameEvent::ManaAdded { .. }
        )
    )
}

/// CR 605.1b + CR 605.2: static (event-free, stateless) classification of a
/// trigger definition as a triggered mana ability: its mode observes a mana
/// event AND its body could add mana without requiring a target. Pure over the
/// AST — takes no `&GameState` (CR 605.2: a mana ability remains one even when
/// the game state would not let it produce mana), mirroring `is_mana_ability`'s
/// purity rule.
///
/// Relationship to the sibling: the event-bound [`is_triggered_mana_ability`]
/// ROUTES occurrences (it additionally needs the `ResolvedAbility` and the
/// firing event); this CLASSIFIES definitions (per CR 605.1/605.1b, ignoring other
/// effects and taking no event) for characteristic queries like
/// `HasManaAbility`.
pub fn is_triggered_mana_ability_definition(def: &TriggerDefinition) -> bool {
    trigger_mode_observes_mana_event(&def.mode)
        && def
            .execute
            .as_deref()
            .is_some_and(could_be_triggered_mana_ability_body)
}

/// CR 608.2d + CR 106.12a: distinct mana types carried by a tap/production
/// event, in stable order; empty for any other event shape. Single authority
/// for the pause question shared by `resolve` below and the fixed-point
/// whitelist contract, so pausing and prompting cannot drift on what counts
/// as multi-type.
pub(crate) fn echo_distinct_types(event: &GameEvent) -> Vec<ManaType> {
    let produced = match event {
        GameEvent::TappedForMana { produced, .. }
        | GameEvent::ManaAbilityProduced { produced, .. } => produced,
        _ => return Vec::new(),
    };
    let mut distinct: Vec<ManaType> = produced
        .iter()
        .copied()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    distinct.sort();
    distinct
}

/// CR 608.2d: true when `ability`'s root effect is a mana-echo production
/// ("add one mana of any type that land produced") and the firing event
/// carries more than one distinct type. Single authority for the pause
/// question shared by `resolve`, the Pass-1 skip, and the resolved-marker
/// guard exemption below.
pub(crate) fn echo_body_owes_type_choice(
    ability: &ResolvedAbility,
    trigger_event: Option<&GameEvent>,
) -> bool {
    if !matches!(
        &ability.effect,
        Effect::Mana {
            produced: ManaProduction::TriggerEventManaType,
            ..
        }
    ) {
        return false;
    }
    trigger_event.is_some_and(|event| echo_distinct_types(event).len() > 1)
}

/// CR 605.1b + CR 605.4a: the **resolver-facing** counterpart of
/// [`is_triggered_mana_ability`].
///
/// [`is_triggered_mana_ability`] is the *acceptance-time* gate: it answers
/// "does this classification-time graph qualify?" and is deliberately raw —
/// any target anywhere in the graph makes it false. That is the right question
/// once, when an occurrence is accepted.
///
/// It is the wrong question during resolution. `resolve_ability_chain` may
/// materialize an engine resolution-context referent (a `chosen_players`
/// member surfacing through `ControllerRef::ChosenPlayer`, for instance) into
/// the overloaded `ResolvedAbility.targets` vector. That referent is not a
/// CR 115.1d announcement target — `build_target_slots` surfaces no slot for
/// it — so the already-accepted ability does not stop being a triggered mana
/// ability partway through its own resolution. CR 605.4a keeps the occurrence
/// stackless and owned by the immediate fixed point.
///
/// So: while the accepted-occurrence marker is live, the classification
/// decision has already been made and is simply read back. Outside such an
/// occurrence there is no marker and this delegates to the raw classifier with
/// the ambient `current_trigger_event`, which is exactly baseline. Ordinary
/// callers — including the compatibility `resolve_triggered_mana_ability_inline`
/// wrapper, which deliberately installs no marker — are unaffected.
pub(crate) fn is_resolving_triggered_mana(state: &GameState, ability: &ResolvedAbility) -> bool {
    if let Some(node) = state.active_accepted_triggered_mana_node {
        debug_assert_eq!(
            Some(node),
            state.active_rules_execution_node,
            "an accepted triggered-mana occurrence marker must name the ambient rules-execution \
             node; a mismatch means a scope was entered or restored without its partner"
        );
        return true;
    }
    is_triggered_mana_ability(ability, state.current_trigger_event.as_ref())
}

/// True iff every reachable link (via `sub_ability` and `else_ability` per
/// CR 608.2c) adds mana ([`Effect::adds_mana_on_resolution`]: `Effect::Mana` or a
/// CR 701.10f pool doubling). A triggered mana ability whose chain fails this
/// does more than add mana when it resolves (CR 605.1: it stays a mana ability
/// regardless of its other effects), which an undo of the tap that set it off
/// cannot reverse (`mana_sources::record_undoable_mana_tap`).
pub(super) fn chain_is_all_mana(ability: &ResolvedAbility) -> bool {
    visit_links_all(ability, &|link| link.effect.adds_mana_on_resolution())
}

/// True iff **any** reachable link (via `sub_ability` and `else_ability`)
/// carries targets or a `multi_target` spec (CR 115.6 + CR 608.2c).
fn chain_has_any_targets(ability: &ResolvedAbility) -> bool {
    visit_links_any(ability, &|link| {
        !link.targets.is_empty() || link.multi_target.is_some()
    })
}

/// CR 105.3 + CR 106.1a: True iff any reachable link of this mana ability sets a
/// permanent's color to the mana produced earlier in the same activation — i.e.
/// carries a `ContinuousModification::AddChosenColor { .. }` ("… becomes that color",
/// Foraging Wickermaw). Gates the `ChosenAttribute::Color` record in
/// `produce_mana_from_ability` so ordinary producers (basics, City of Brass,
/// painlands, filter lands) never touch `chosen_attributes` — zero blast radius.
/// Built fresh per activation and walks only the activated ability's own chain.
fn chain_references_chosen_color(ability: &ResolvedAbility) -> bool {
    visit_links_any(ability, &|link| match &link.effect {
        Effect::GenericEffect {
            static_abilities, ..
        } => static_abilities.iter().any(|s| {
            s.modifications
                .iter()
                .any(|m| matches!(m, ContinuousModification::AddChosenColor { .. }))
        }),
        _ => false,
    })
}

/// CR 106.1a: The single `ManaColor` this activation produced, or `None` if the
/// produced mana is empty, colorless, or spans more than one color. Reuses the
/// honest `mana_type_to_color` converter (Colorless → `None`). Used to bind
/// "that color" to the color of the mana the ability just made.
fn sole_produced_color(produced: &[ManaType]) -> Option<ManaColor> {
    let mut iter = produced.iter();
    let first = mana_type_to_color(*iter.next()?)?;
    for &mana_type in iter {
        if mana_type_to_color(mana_type)? != first {
            return None;
        }
    }
    Some(first)
}

/// Visit every live link, including coin outcomes, and require `pred` for all.
fn visit_links_all(ability: &ResolvedAbility, pred: &dyn Fn(&ResolvedAbility) -> bool) -> bool {
    pred(ability)
        && ability
            .child_links()
            .all(|(_, child)| visit_links_all(child, pred))
}

/// Dual of [`visit_links_all`]: returns `true` iff `pred` holds for any
/// reachable link.
fn visit_links_any(ability: &ResolvedAbility, pred: &dyn Fn(&ResolvedAbility) -> bool) -> bool {
    super::triggers::any_reachable_link(ability, pred)
}

/// CR 605.4a: Resolve a triggered mana ability inline (stack-skipped).
/// The ability's effect chain is executed immediately; mana additions land in the
/// controller's pool before any player could respond.
pub fn resolve_triggered_mana_ability_inline(
    state: &mut GameState,
    ability: &ResolvedAbility,
    trigger_event: Option<&GameEvent>,
    events: &mut Vec<GameEvent>,
    color_override: Option<ProductionOverride>,
) {
    // CR 603.3d: a triggered mana ability still resolves after its source has
    // left its zone. Production paths carry exact identity via the Plan-04
    // `trigger_source` context (captured at trigger time, LKI-safe); the
    // object lookup covers pre-P04 callers whose source is still present.
    // When neither is available (source gone AND no trigger context — only
    // synthetic/legacy callers), no dedicated journal node is begun: produced
    // mana falls back to the automatic Proposal attribution in
    // `add_mana_to_pool`, preserving pip conservation without fabricating an
    // exact incarnation identity.
    let source = ability
        .trigger_source
        .as_ref()
        .map(|context| context.identity.reference)
        .or_else(|| {
            state
                .objects
                .get(&ability.source_id)
                .map(crate::types::ObjectIncarnationRef::from_object)
        });
    let node = source.map(|source| {
        let caused_by = match trigger_event {
            Some(
                GameEvent::ManaAdded { source_id, .. }
                | GameEvent::TappedForMana { source_id, .. }
                | GameEvent::ManaAbilityProduced { source_id, .. },
            ) => state
                .resolved_rules_journal
                .latest_mana_producer_for_source(*source_id),
            _ => None,
        };
        state.begin_triggered_mana_journal_node(
            source,
            ability.trigger_definition_ref.clone(),
            caused_by,
        )
    });
    state.with_optional_rules_execution_node(node, |state| {
        let previous_trigger_event = state.current_trigger_event.clone();
        let previous_mana_override = state.current_triggered_mana_override.take();
        state.current_trigger_event = trigger_event.cloned();
        // Forward the planned color override so `effects::mana::resolve` can produce
        // the correct color for `AnyOneColor` triggered mana abilities (Fertile Ground)
        // rather than defaulting to `color_options.first()`.
        state.current_triggered_mana_override = color_override;
        // Use the standard resolution entry so sub_ability chains resolve uniformly.
        // CR 605.4a: mark the inline subresolution so work that must belong to
        // a resolution carrier refuses to park inside it.
        run_inline_mana_subresolution(state, |state| {
            let _ = super::effects::resolve_ability_chain(state, ability, events, 0);
        });
        state.current_triggered_mana_override = previous_mana_override;
        state.current_trigger_event = previous_trigger_event;
    });
}

/// CR 605.2: Mana abilities don't use the stack — they can't be targeted, countered, or responded to.
/// CR 605.3b: Mana abilities resolve immediately when activated.
///
/// Pays the full ability cost (tap, sacrifice, etc.) via `pay_mana_ability_cost`,
/// then produces mana. When `color_override` is `Some`, the choice dimension is
/// already resolved (auto-tap during cost payment): `SingleColor` replays a
/// single-color pick for `AnyOneColor`/`ChoiceAmongExiledColors`, while
/// `Combination` carries a full pre-chosen multi-mana sequence for
/// `ChoiceAmongCombinations` (filter lands).
pub fn resolve_mana_ability(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_def: &AbilityDefinition,
    events: &mut Vec<GameEvent>,
    color_override: Option<ProductionOverride>,
) -> Result<(), EngineError> {
    // CR 605.3c: A top-level mana-ability activation has no suspended ancestor
    // on the call stack, so the in-flight exclusion chain starts empty. The
    // source itself is added downstream in `pay_mana_sub_cost`.
    resolve_mana_ability_excluding(
        state,
        source_id,
        player,
        ability_def,
        events,
        color_override,
        &HashSet::new(),
        None,
        None,
        None,
    )
}

/// Resolve a mana ability while excluding an in-flight chain of ancestor
/// mana-ability sources from the cost-payment auto-tap (CR 605.3c). Called by
/// the casting auto-tap (`auto_tap_mana_sources_inner`) when paying one mana
/// ability's mana sub-cost forces activation of further mana abilities: each
/// ancestor activation is synchronously suspended mid-payment on the Rust call
/// stack and must not be re-activated, or the auto-tap recurses infinitely
/// (two cross-paying Signets, an N-source chain, or a self-loop).
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_mana_ability_excluding(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_def: &AbilityDefinition,
    events: &mut Vec<GameEvent>,
    color_override: Option<ProductionOverride>,
    excluded_sources: &HashSet<ObjectId>,
    // CR 107.4b + CR 118.10: When this ability is being activated to fund an
    // outer cost (nested Phase-3 auto-tap), the outer cost's colored shard demand
    // is threaded here so this ability's own mana sub-cost is funded from
    // non-demanded mana, never a floated color the outer cost still needs. `None`
    // at the top-level entry — there is no outer cost on the stack.
    sub_cost_demand: Option<&mana_payment::ColorDemand>,
    resume: Option<&ManaAbilityResume>,
    parent: Option<&ManaAbilityCostParent>,
) -> Result<(), EngineError> {
    let prepared = prepare_mana_ability_excluding(
        state,
        source_id,
        player,
        ability_def,
        events,
        color_override,
        Vec::new(),
        excluded_sources,
        sub_cost_demand,
        resume,
        parent,
    )?;
    execute_prepared_mana_ability(state, prepared, events)
}

/// The announced activation and its unpaid cursor exist before a nested
/// funding activation can suspend the synchronous call frame.
pub(super) struct PreparedManaAbility {
    pending: PendingManaAbility,
    cursor: ManaAbilityCostCursor,
    waiting_before: WaitingFor,
    cost_event_start: usize,
}

impl PreparedManaAbility {
    pub(super) fn cost_parent(&self) -> ManaAbilityCostParent {
        ManaAbilityCostParent {
            pending: Box::new(self.pending.clone()),
            cursor: Box::new(self.cursor.clone()),
            lifecycle: ManaAbilityCostParentLifecycle::Synchronous,
            current_action_event_start: self.cost_event_start,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_mana_ability_excluding(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_def: &AbilityDefinition,
    events: &[GameEvent],
    color_override: Option<ProductionOverride>,
    selected_taps_for_mana: Vec<TapsForManaSelection>,
    excluded_sources: &HashSet<ObjectId>,
    sub_cost_demand: Option<&mana_payment::ColorDemand>,
    resume: Option<&ManaAbilityResume>,
    parent: Option<&ManaAbilityCostParent>,
) -> Result<PreparedManaAbility, EngineError> {
    // CR 608.2d + CR 605.3b: The synchronous payment planner cannot answer
    // a recipient choice. Refuse before creating the activation or paying it.
    if chosen_player_mana_production(ability_def).is_some() {
        return Err(EngineError::ActionNotAllowed(
            "Choose the recipient by activating this mana ability directly".into(),
        ));
    }
    let waiting_before = state.waiting_for.clone();
    // CR 602.5: Defense-in-depth: enforce activation prohibitions at resolution time.
    if super::casting::is_blocked_by_cant_be_activated(state, player, source_id, ability_def) {
        return Err(EngineError::ActionNotAllowed(
            "Activated abilities of this permanent can't be activated (CR 602.5)".to_string(),
        ));
    }
    if super::casting::is_blocked_by_cant_activate_during(state, player, source_id, ability_def) {
        return Err(EngineError::ActionNotAllowed(
            "Activated abilities can't be activated at this time (CR 602.5)".to_string(),
        ));
    }
    let ability_index = state.objects.get(&source_id).and_then(|object| {
        object
            .abilities
            .iter()
            .position(|ability| ability == ability_def)
    });
    // CR 400.7 + CR 602.2a + CR 605.3b: capture the source incarnation at this
    // announcement, before any cost is paid — see `activate_mana_ability`.
    let announced_source_incarnation = state
        .objects
        .get(&source_id)
        .map(|source| source.incarnation);
    let rules_execution_node = Some(state.begin_activated_mana_journal_node(source_id));
    let pending = PendingManaAbility {
        player,
        source_id,
        ability_index,
        rules_execution_node,
        ability_snapshot: Some(ability_def.clone()),
        granted_activation_payment: super::casting::snapshot_granted_activation_payment(
            state,
            source_id,
            ability_def,
        ),
        announced_source_incarnation,
        // CR 602.2a + CR 602.5c: same announcement capture as the manual
        // path above — the resolved def is live here, before any cost.
        announced_usage_key: Some(super::restrictions::ability_usage_key_for_definition(
            source_id,
            ability_def,
        )),
        color_override,
        // The direct resolver normally leaves its caller's waiting root
        // untouched.  Its ordinary completion must therefore return to
        // priority; the outer typed payment root lives exclusively in
        // `cost_move_resume` and is promoted only when a replaceable cost
        // move actually pauses.  Reusing that root here would make a
        // synchronous auto-tap recursively retry its still-live caller.
        resume: ManaAbilityResume::Priority,
        cost_move_resume: resume.cloned(),
        selected_taps_for_mana,
        chosen_tappers: None,
        chosen_discards: Vec::new(),
        chosen_mana_payment: None,
        payment_mode: CastPaymentMode::Auto,
        pinned_pool_units: Vec::new(),
        chosen_counter_counts: Vec::new(),
        chosen_x: None,
        collected_evidence: Vec::new(),
        chosen_exiled: Vec::new(),
        chosen_sacrificed_battlefield: Vec::new(),
        cost_paid_object: None,
        cost_removed_counters: None,
        batch_siblings: Vec::new(),
    };
    // CR 605.3b + CR 616.1: This direct path is used by auto-tap and retains
    // its historical default-output semantics even when a cost move pauses.
    // The cursor serializes that resolution mode with the exact outer resume.
    let cost_event_start = events.len();
    // CR 603.2 + CR 603.3b: Prepare a fresh child-facing snapshot of the live
    // synchronous parent carrying that parent frame's current unscanned suffix,
    // including every earlier sibling that already completed synchronously. The
    // live parent cursor is never mutated, so a synchronous child drops this
    // snapshot without duplicating the root's eventual scan.
    let prepared_parent =
        parent.map(|parent| parent_snapshot_with_current_cost_events(parent, events));
    Ok(PreparedManaAbility {
        pending,
        cursor: mana_ability_cost_cursor(
            &ability_def.cost,
            excluded_sources,
            sub_cost_demand,
            ManaAbilityCostResolutionMode::AutoResolved,
            prepared_parent.as_ref(),
        ),
        waiting_before,
        cost_event_start,
    })
}

pub(super) fn execute_prepared_mana_ability(
    state: &mut GameState,
    prepared: PreparedManaAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let PreparedManaAbility {
        pending,
        cursor,
        waiting_before,
        cost_event_start,
    } = prepared;
    let waiting_for =
        continue_mana_ability_cost_payment(state, pending, cursor, events, cost_event_start)?;
    // CR 605.3b + CR 601.2g-h: a mana ability that resolved returns to the
    // payment that activated it; only a cost move paused on a prompt replaces
    // the caller's root.
    if matches!(waiting_for, WaitingFor::Priority { .. }) {
        state.set_waiting_for(waiting_before);
    } else {
        state.set_waiting_for(waiting_for);
    }
    Ok(())
}

/// Find the `Effect::Mana` node within an ability's root or sub_ability chain.
/// CR 608.2c: `ability` with the instructions before its production already
/// performed — rooted at that `Effect::Mana` link, keeping the activation's cost
/// and restrictions.
pub(super) fn ability_from_mana_production(ability: &AbilityDefinition) -> AbilityDefinition {
    let Some(production) = crate::types::ability::inline_mana_preamble(ability) else {
        return ability.clone();
    };
    let mut remaining = ability.clone();
    remaining.effect = production.effect.clone();
    remaining.sub_ability = production.sub_ability.clone();
    remaining
}

/// CR 608.2c: the instructions of a mana ability that precede its production,
/// in written order — the chain cut just before its first `Effect::Mana` link.
/// `None` when the production is the root (nothing precedes it).
fn resolved_before_mana(ability: &ResolvedAbility) -> Option<ResolvedAbility> {
    if matches!(ability.effect, Effect::Mana { .. }) {
        return None;
    }
    let mut head = ability.clone();
    head.sub_ability = ability
        .sub_ability
        .as_deref()
        .and_then(resolved_before_mana)
        .map(Box::new);
    Some(head)
}

/// CR 605.3b + CR 608.2c: perform the instructions that precede a mana
/// ability's production (Empowered Autogenerator's counter), in written order,
/// as part of the ability's immediate resolution. The single authority shared
/// by live activation and by capacity projection.
fn resolve_inline_mana_preamble(
    state: &mut GameState,
    resolved: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) {
    if let Some(preamble) = resolved_before_mana(resolved) {
        run_inline_mana_subresolution(state, |state| {
            let _ = super::effects::resolve_ability_chain(state, &preamble, events, 0);
        });
    }
}

/// CR 601.2g + CR 605.3b + CR 608.2c: the states a mana ability with an inline
/// preamble could leave behind once that preamble has resolved, for sizing the
/// mana it will add (an amount that reads the source's counters, Empowered
/// Autogenerator). Each is a scratch clone; `state` is never mutated.
///
/// CR 616.1: replacement effects apply to the preamble exactly as they do live
/// (Doubling Season doubles the counter). When competing replacements ask the
/// controller to order them, every ordering is a reachable outcome, so one
/// state is returned per ordering and the caller takes the one it needs (the
/// maximum, for an announcement ceiling).
pub(super) fn inline_preamble_outcomes(
    state: &GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_def: &AbilityDefinition,
) -> Vec<GameState> {
    let mut scratch = state.clone();
    // The projection answers its own ordering prompts. Detach the enclosing cast
    // so answering one cannot resume that cast (whose X announcement is what
    // asked for this projection) and re-enter the projection.
    scratch.pending_cast = None;
    let mut events = Vec::new();
    with_bound_mana_activation(
        &mut scratch,
        source_id,
        player,
        ability_def,
        None,
        None,
        None,
        None,
        |scratch, resolved| resolve_inline_mana_preamble(scratch, resolved, &mut events),
    );
    settle_projected_replacements(scratch)
}

/// CR 608.2c + CR 616.1e + CR 616.1f: the states a resolution could be in
/// just after it performs `instruction`, a counter or life instruction that
/// names no target (`Effect::is_decision_free_state_instruction`), as one
/// link of a stack-resolved or triggered chain: one state per order its
/// competing replacements could apply in. The sibling of
/// [`inline_preamble_outcomes`], which performs a mana ability's whole
/// preamble under its activation's binding; a chain link has no such binding.
/// Read by the CR 106.7 walker (`could_produce::bind_child`) before a later
/// instruction reads the counters or life it changed (Cheering Crowd's "If
/// they do, they add {C} for each counter on it."). Each state is a scratch
/// clone; `state` is never mutated, no state-based action runs, as none runs
/// mid-resolution, and each state's layers are re-derived (CR 613.1), as the
/// runtime re-derives them before the next instruction reads.
pub(super) fn instruction_outcomes(
    state: &GameState,
    instruction: &ResolvedAbility,
) -> Vec<GameState> {
    let mut scratch = state.clone();
    // The projection answers its own ordering prompts and only those. Detach
    // the enclosing cast, as `inline_preamble_outcomes` does, so answering one
    // cannot resume that cast; and detach a replacement prompt the game is
    // parked on (a display-time read while a player orders replacements), so
    // `settle_projected_replacements` cannot answer it here: CR 616.1 gives
    // that choice to its affected player, not to this projection.
    scratch.pending_cast = None;
    scratch.pending_replacement = None;
    // Only the instruction itself: the caller has read its gate, reads its
    // "you may" as two worlds, and walks what follows it.
    let mut head = instruction.clone();
    head.sub_ability = None;
    head.else_ability = None;
    head.condition = None;
    head.optional = false;
    // CR 608.2d: a "you may" projected here is the world in which the player
    // answered by performing it. That answer clears the resolution's
    // payment-failure signal before the instruction runs
    // (`engine_payment_choices::handle_optional_effect_choice_inner`, and
    // `handle_opponent_may_choice_inner` for an opponent's answer), so a
    // signal an earlier resolution left set cannot make this world's "if they
    // do" read false (`evaluate_condition` reads `optional_effect_performed &&
    // !cost_payment_failed_flag`). Cleared before the head resolves, so a
    // failure of the head itself still sets it.
    if instruction.optional {
        scratch.cost_payment_failed_flag = false;
    }
    let mut events = Vec::new();
    // Depth 1: the instruction is performed mid-resolution, so the depth-0
    // prelude must not run again. It would count the resolution a second
    // time (`count_top_level_resolution`, after
    // `could_produce::resolution_entry_state` counted it), clear the
    // `last_revealed_ids` an earlier hand-off set, reseed the cost-removed
    // count and clear the player-choice records.
    if let Err(error) = super::effects::resolve_ability_chain(&mut scratch, &head, &mut events, 1) {
        tracing::debug!(
            ?error,
            source = ?instruction.source_id,
            "instruction_outcomes: the projected instruction failed; settling the state it left"
        );
    }
    // CR 608.2c + CR 613.1: the runtime settles the layer system before the
    // next instruction reads (`effects::resolve_chain_body` flushes before a
    // chained sub resolves), so a later count that reads a characteristic sees
    // the change: Molten-Core Maestro's "add an amount of {R} equal to this
    // creature's power" counts the +1/+1 counter it just put.
    settle_projected_replacements(scratch)
        .into_iter()
        .map(|mut settled| {
            super::layers::flush_layers(&mut settled);
            settled
        })
        .collect()
}

/// The part of a parked ordering prompt that decides what the rest of the
/// chain can produce: the proposed event as modified so far (without which
/// replacements already applied) and the multiset of replacements still to
/// apply, by definition rather than by source object.
fn replacement_prompt_signature(state: &GameState) -> Option<(String, Vec<String>)> {
    let pending = state.pending_replacement.as_ref()?;
    let mut event = pending.proposed.clone();
    event.applied_set_mut().clear();
    let mut remaining: Vec<String> = pending
        .candidates
        .iter()
        .map(|rid| {
            state
                .objects
                .get(&rid.source)
                .and_then(|obj| obj.replacement_definitions.get_by_rid(*rid))
                .map_or_else(|| format!("{rid:?}"), |def| format!("{def:?}"))
        })
        .collect();
    remaining.sort_unstable();
    Some((format!("{event:?}"), remaining))
}

/// CR 616.1f: answer every ordering prompt a projection parked on, branching per
/// option, until no replacement is left to apply. CR 614.5: a replacement
/// applies to an event at most once, so every answer consumes a candidate and
/// the chain is bounded by the number of applicable replacements — there is no
/// fixed prompt limit. Iterative (a worklist, not recursion) because a
/// projection runs deep inside the casting flow's stack.
///
/// The orderings of n interchangeable replacements (five Winding Constrictors)
/// are n! paths but only O(n) distinct futures: two branches whose proposed
/// event and remaining-replacement multiset agree continue identically, so each
/// such prompt is expanded once.
fn settle_projected_replacements(state: GameState) -> Vec<GameState> {
    let mut settled = Vec::new();
    let mut expanded = HashSet::new();
    let mut work = vec![Box::new(state)];
    while let Some(state) = work.pop() {
        let Some(pending) = state.pending_replacement.as_ref() else {
            settled.push(*state);
            continue;
        };
        if let Some(signature) = replacement_prompt_signature(&state) {
            if !expanded.insert(signature) {
                continue;
            }
        }
        let options = super::replacement::pending_replacement_option_count(&state, pending);
        for index in 0..options {
            let mut branch = state.clone();
            let mut events = Vec::new();
            if super::engine_replacement::handle_replacement_choice(&mut branch, index, &mut events)
                .is_ok()
            {
                work.push(branch);
            }
        }
    }
    settled
}

fn find_mana_effect(ability: &ResolvedAbility) -> Option<&ResolvedAbility> {
    let mut curr = Some(ability);
    while let Some(node) = curr {
        if matches!(node.effect, Effect::Mana { .. }) {
            return Some(node);
        }
        curr = node.sub_ability.as_deref();
    }
    None
}

/// Produce mana from a resolved mana ability without paying costs. Returns where the
/// later instructions of the ability start when one of them waits for a player
/// (`resolve_mana_ability_sub_chain`).
/// Shared by `resolve_mana_ability` (cost paid inline) and `handle_choose_mana_color`
/// (cost already paid during the `TapCreaturesForManaAbility` phase).
///
/// `cost_paid_object` carries the captured public characteristics of any
/// object exiled or sacrificed as part of cost payment so production counts can
/// resolve cost-paid-object refs (Food Chain / Burnt Offering class).
/// `cost_removed_counters` is this activation's own payment's removed-counter
/// count (`PendingManaAbility::cost_removed_counters`).
#[allow(clippy::too_many_arguments)]
fn produce_mana_from_ability(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_def: &AbilityDefinition,
    events: &mut Vec<GameEvent>,
    color_override: Option<ProductionOverride>,
    chosen_x: Option<u32>,
    cost_paid_object: Option<CostPaidObjectSnapshot>,
    announced_source_incarnation: Option<u64>,
    cost_removed_counters: Option<u32>,
    resolution_mode: ManaAbilityCostResolutionMode,
) -> Option<ReplacementSubtreeBoundary> {
    with_bound_mana_activation(
        state,
        source_id,
        player,
        ability_def,
        chosen_x,
        cost_paid_object,
        announced_source_incarnation,
        cost_removed_counters,
        |state, resolved_for_quantity| {
            produce_mana_from_bound_ability(
                state,
                source_id,
                player,
                ability_def,
                events,
                color_override,
                resolved_for_quantity,
                resolution_mode,
            )
        },
    )
}

/// CR 605.3b + CR 602.2b + CR 608.2h: run `body` against this activation's
/// resolved mana ability with its own paid removed-counter count bound — the
/// context field and the "this way" scalar — then restore the outer
/// `last_effect_amount` (a mana ability can resolve inside another payment).
/// The single binding authority for the colour prompt and production.
#[allow(clippy::too_many_arguments)]
fn with_bound_mana_activation<R>(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_def: &AbilityDefinition,
    chosen_x: Option<u32>,
    cost_paid_object: Option<CostPaidObjectSnapshot>,
    announced_source_incarnation: Option<u64>,
    cost_removed_counters: Option<u32>,
    body: impl FnOnce(&mut GameState, &ResolvedAbility) -> R,
) -> R {
    // CR 605.3b + CR 602.2b + CR 608.2h: a mana ability resolves immediately, so
    // its own payment's count binds here; another activation's payment cannot
    // reach it. The count is the preceding "this way" amount for the head
    // production and the sub-chain. It binds BEFORE the ability is built: an
    // "instead" condition (`apply_condition_instead_mana_swap`) reads the "this
    // way" amount when it picks the production (CR 608.2c), as the stack route's
    // resolution does.
    let outer_last_effect_amount = cost_removed_counters.map(|n| {
        let outer = state.last_effect_amount;
        super::effects::set_last_effect_amount(
            state,
            Some(super::arithmetic::u32_to_i32_saturating(n)),
        );
        outer
    });
    // CR 117.1 + CR 202.3: Build a transient `ResolvedAbility` carrying the
    // cost-paid object snapshot so quantity resolution sees it. Reused for
    // both production-count and sub-chain resolution paths so the same
    // snapshot is visible end-to-end.
    let mut resolved = resolved_mana_ability_for_current_state(
        state,
        source_id,
        player,
        ability_def,
        chosen_x,
        cost_paid_object,
        announced_source_incarnation,
    );
    resolved.context.cost_removed_counter_amount = cost_removed_counters;
    let result = body(state, &resolved);
    if let Some(outer) = outer_last_effect_amount {
        super::effects::set_last_effect_amount(state, outer);
    }
    result
}

/// Produce mana from `resolved_for_quantity`, this activation's resolved mana
/// ability with its paid count already bound (`with_bound_mana_activation`). The
/// return value is `resolve_mana_ability_sub_chain`'s.
#[allow(clippy::too_many_arguments)]
fn produce_mana_from_bound_ability(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_def: &AbilityDefinition,
    events: &mut Vec<GameEvent>,
    color_override: Option<ProductionOverride>,
    resolved_for_quantity: &ResolvedAbility,
    resolution_mode: ManaAbilityCostResolutionMode,
) -> Option<ReplacementSubtreeBoundary> {
    // CR 106.12: a permanent is "tapped for mana" when the activated mana
    // ability's cost includes the `{T}` symbol.
    let tapped = mana_sources::has_tap_component(&ability_def.cost);

    let independently_chosen_recipient = chosen_player_mana_production(ability_def).is_some();
    // CR 101.4 + CR 608.2c + CR 605.3b: A mana ability may instruct each player to add
    // mana (Yurlok). It is still one mana ability resolving immediately, but
    // the production instruction is performed once for every matching player
    // in APNAP order. Preserve the printed controller separately while
    // rebinding the acting/scoped player, exactly like the general
    // `player_scope` resolution driver.
    let recipients = if independently_chosen_recipient {
        // CR 608.2d + CR 106.4: The choice belongs to this activation.
        // An unanswered choice cannot produce mana for the activator.
        resolved_for_quantity
            .chosen_players
            .first()
            .copied()
            .into_iter()
            .collect()
    } else {
        ability_def.player_scope.as_ref().map_or_else(
            || vec![player],
            |scope| {
                crate::game::players::apnap_order(state)
                    .into_iter()
                    .filter(|recipient| {
                        super::effects::matches_player_scope(
                            state, *recipient, scope, player, source_id,
                        )
                    })
                    .collect()
            },
        )
    };
    let mut produced_for_tap_event = Vec::new();
    let mut produced_for_ability_events = Vec::new();
    let mut total = 0_u32;
    for recipient in recipients {
        let mut scoped = resolved_for_quantity.clone();
        scoped.set_original_controller_recursive(player);
        scoped.set_controller_recursive(recipient);
        scoped.set_scoped_player_recursive(recipient);

        // CR 106.6: Resolve spend-restriction templates, grants, and expiry so
        // they attach to each produced `ManaUnit`.
        let mana_node = find_mana_effect(&scoped);
        let (produced_mana, restrictions, grants, expiry, source_could_produce_two_or_more_colors) =
            match (&scoped.effect, mana_node.map(|n| (&n.effect, n))) {
                (
                    _,
                    Some((
                        Effect::Mana {
                            produced,
                            restrictions,
                            grants,
                            expiry,
                            target,
                        },
                        mana_resolved,
                    )),
                ) if target.is_none() || independently_chosen_recipient => {
                    let mana = match color_override.clone() {
                        // `Combination` is pre-chosen — skip `resolve_mana_types`
                        // so the exact sequence lands in the pool (CR 605.3b).
                        Some(ProductionOverride::Combination(types)) => types,
                        Some(ProductionOverride::SingleColor(color)) => {
                            resolve_single_color_override(state, produced, mana_resolved, color)
                        }
                        None => super::effects::mana::resolve_mana_types_for_ability(
                            produced,
                            state,
                            mana_resolved,
                        ),
                    };
                    let concrete = resolve_restrictions(restrictions, state, source_id);
                    let source_could_produce_two_or_more_colors =
                        mana_sources::source_could_produce_two_or_more_colors(state, source_id);
                    (
                        mana,
                        concrete,
                        grants.clone(),
                        *expiry,
                        source_could_produce_two_or_more_colors,
                    )
                }
                // CR 605.3b + CR 701.10f: a doubling mana ability resolves inline;
                // it adds, for each type, as much as the recipient already has —
                // read now, after its cost was paid (CR 601.2h). Added mana carries
                // no restriction (Doubling Cube ruling), so no restriction/grant/
                // expiry templates apply.
                (
                    Effect::Double {
                        target_kind: DoubleTarget::ManaPool { color },
                        ..
                    },
                    _,
                ) => {
                    // CR 605.3b: the doubling read every unit in the pool, so a
                    // land refund (`UntapLandForMana`) could no longer reverse all
                    // coupled mana — the recipient's undo window closes here.
                    state.lands_tapped_for_mana.remove(&recipient);
                    (
                        super::effects::double::doubled_pool_mana(state, recipient, color.as_ref()),
                        Vec::new(),
                        Vec::new(),
                        None,
                        false,
                    )
                }
                _ => (Vec::new(), Vec::new(), Vec::new(), None, false),
            };

        // CR 106.12a: `TappedForMana` is one source-level event for this
        // resolution. Its payload is the full aggregate produced by the
        // ability, including scoped recipients that exclude the activator.
        produced_for_tap_event.extend(produced_mana.iter().copied());
        for &mana_type in &produced_mana {
            // CR 614.1a: Count the units deposited after mana replacements.
            let deposited = mana_payment::produce_mana_with_attributes_from_source_quality(
                state,
                source_id,
                mana_type,
                recipient,
                tapped,
                source_could_produce_two_or_more_colors,
                &restrictions,
                &grants,
                expiry,
                events,
            );
            total = total.saturating_add(u32::try_from(deposited.len()).unwrap_or(u32::MAX));
        }
        if !produced_mana.is_empty() {
            produced_for_ability_events.push((recipient, produced_mana));
        }
    }

    // CR 105.3 + CR 106.1a + CR 605.3b: If a later clause in THIS mana ability
    // sets a permanent's color to the mana just produced ("… becomes that
    // color", Foraging Wickermaw), record the produced color on the source so
    // the downstream `AddChosenColor` (Layer 5, CR 613.1e) reads it live. Gated
    // on the chain actually carrying an `AddChosenColor`, so ordinary producers
    // are untouched. Placed above the `TappedForMana` push below, which MOVES
    // `produced_mana`.
    if chain_references_chosen_color(resolved_for_quantity) {
        if let Some(color) = sole_produced_color(&produced_for_tap_event) {
            if let Some(obj) = state.objects.get_mut(&source_id) {
                // CR 400.7: `chosen_attributes` persist on the permanent until it
                // changes zones, and `chosen_color()` returns the FIRST match, so
                // a re-activation on a later turn must OVERWRITE — retain-drop any
                // prior `Color`, then push the current one (not accumulate).
                obj.chosen_attributes
                    .retain(|a| !matches!(a, ChosenAttribute::Color(_)));
                obj.chosen_attributes.push(ChosenAttribute::Color(color));
            }
        }
    }

    // CR 605.2 + CR 608.2p: This is still a mana ability, and its resolution
    // can trigger an ability even when no mana was added.
    if produced_for_ability_events.is_empty() {
        produced_for_ability_events.push((player, Vec::new()));
    }
    // CR 603.2c + CR 605.1b: The first event represents the whole resolution.
    // Each event still exposes the base production for its own recipient.
    let resolution_event_index = events.len();
    for (index, (recipient, produced)) in produced_for_ability_events.into_iter().enumerate() {
        events.push(GameEvent::ManaAbilityProduced {
            player_id: recipient,
            source_id,
            produced,
            resolution: if index == 0 {
                crate::types::events::ManaResolutionShare::WholeResolution { total }
            } else {
                crate::types::events::ManaResolutionShare::RecipientOnly
            },
            trigger_state: crate::types::events::ManaAbilityTriggerState::Pending,
        });
    }

    // CR 106.12a: an "is tapped for mana" trigger fires once per resolution of
    // a `{T}`-cost mana ability that produces mana — not once per mana unit.
    // Emit a single `TappedForMana` here so the `TapsForMana` matcher fires
    // exactly once (the per-unit `ManaAdded` events above remain pool
    // accounting only).
    if tapped && !produced_for_tap_event.is_empty() {
        events.push(GameEvent::TappedForMana {
            player_id: player,
            source_id,
            produced: produced_for_tap_event,
            tap_state: ManaTapState::from_tap(tapped),
        });
    }

    // CR 605.3b + CR 605.1a: A mana ability with a non-mana clause in its
    // effect chain (e.g. painlands' "This land deals 1 damage to you.")
    // resolves that chain inline — mana abilities don't use the stack, so
    // the sub-ability runs as part of the same atomic resolution.
    let producer = state.active_rules_execution_node;
    let produced_before_tail = state.resolved_rules_journal.produced_mana().len();
    // CR 106.12b: it is still this ability resolving, so it carries the
    // activation's tap state.
    let waiting_tail = resolve_mana_ability_sub_chain(
        state,
        resolved_for_quantity,
        ManaTapState::from_tap(tapped),
        resolution_mode,
        events,
    );

    // CR 608.2c + CR 608.2p: A later instruction can add mana in the same
    // resolution (Black Mana Battery). Count successful deposits made by
    // this activation's journal node, excluding any nested activations.
    let tail_deposits = state.resolved_rules_journal.produced_mana();
    if let Some(producer) = producer.filter(|_| tail_deposits.len() > produced_before_tail) {
        let count = tail_deposits
            .skip(produced_before_tail)
            .iter()
            .filter(|record| record.producer == producer && record.unit.source_id == source_id)
            .count();
        if let Some(GameEvent::ManaAbilityProduced {
            resolution: crate::types::events::ManaResolutionShare::WholeResolution { total },
            ..
        }) = events.get_mut(resolution_event_index)
        {
            *total = total.saturating_add(u32::try_from(count).unwrap_or(u32::MAX));
        }
    }
    waiting_tail
}

/// CR 605.3b + CR 602.2a: Build the transient ability for a mana ability's
/// prompt/production stage, carrying the facts captured at its announcement —
/// the cost-paid object snapshot, the announced X, and the source incarnation
/// the inline resolution's source-subject condition gate must read.
fn resolved_mana_ability_for_current_state(
    state: &GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_def: &AbilityDefinition,
    chosen_x: Option<u32>,
    cost_paid_object: Option<CostPaidObjectSnapshot>,
    announced_source_incarnation: Option<u64>,
) -> ResolvedAbility {
    let mut resolved =
        super::ability_utils::build_resolved_from_def(ability_def, source_id, player);
    if let Some(snapshot) = cost_paid_object {
        resolved.set_cost_paid_object_recursive(snapshot);
    }
    // CR 400.7 + CR 602.2a + CR 605.3b: bind the announcement-captured source
    // epoch before the condition-consuming swap below, so an inline mana
    // sub-chain's source-subject condition reads the pre-cost object (its exit
    // last-known information, CR 113.7a + CR 608.2h, for a self-moving cost)
    // rather than the moved object at the same storage id.
    if let Some(incarnation) = announced_source_incarnation {
        resolved.set_announced_source_incarnation_recursive(Some(incarnation));
    }
    // CR 107.3a/.3c: bind the announced X into the resolved ability so produced
    // mana counts (`AnyCombination { count: Ref(Variable "X") }`) and any X-bearing
    // sub-effects resolve to the chosen value (Chicago Loop's `Add X mana`).
    if let Some(x) = chosen_x {
        resolved.set_chosen_x_recursive(x);
    }
    apply_condition_instead_mana_swap(state, &resolved)
}

/// CR 608.2c + CR 614.1a: a mana ability's "instead" sub (`ConditionInstead`)
/// decided now — swapped in when its wrapped condition holds, its base chain
/// kept otherwise.
pub(crate) fn apply_condition_instead_mana_swap(
    state: &GameState,
    ability: &ResolvedAbility,
) -> ResolvedAbility {
    let Some(sub) = ability.sub_ability.as_deref() else {
        return ability.clone();
    };
    let Some(AbilityCondition::ConditionInstead { inner }) = sub.condition.as_ref() else {
        return ability.clone();
    };
    let met = super::effects::evaluate_condition(inner, state, ability);
    condition_instead_mana_branch(ability, sub, met)
}

/// CR 608.2c + CR 614.1a: the mana ability `ability` with its `ConditionInstead`
/// sub `sub` resolved one way: when `met`, a mana override is swapped in (any
/// other override stays in the chain, where the chain resolver decides it);
/// otherwise the override is consumed and its base chain (`else_ability`) runs.
///
/// Pure, so a CR 106.7 reader can build both branches when the wrapped
/// condition is fixed by the ability's own resolution rather than by state.
pub(crate) fn condition_instead_mana_branch(
    ability: &ResolvedAbility,
    sub: &ResolvedAbility,
    met: bool,
) -> ResolvedAbility {
    if met {
        if matches!(sub.effect, Effect::Mana { target: None, .. }) {
            return super::ability_utils::apply_instead_swap(ability, sub);
        }
        return ability.clone();
    }

    let mut base = ability.clone();
    base.sub_ability = sub.else_ability.clone();
    base
}

fn resolve_single_color_override(
    state: &mut GameState,
    produced: &ManaProduction,
    ability: &ResolvedAbility,
    color: ManaType,
) -> Vec<ManaType> {
    let previous_choice = if matches!(produced, ManaProduction::ChosenColor { .. }) {
        let Some(chosen_color) = mana_type_to_color(color) else {
            return Vec::new();
        };
        let previous = state.last_named_choice.take();
        state.last_named_choice = Some(ChoiceValue::Color(chosen_color));
        Some(previous)
    } else {
        None
    };

    // CR 608.2d: an any-one-color amount reads the color chosen for it.
    let bound = match mana_type_to_color(color) {
        Some(chosen) => super::effects::mana::bind_any_one_color_choice(produced, chosen),
        None => std::borrow::Cow::Borrowed(produced),
    };
    let resolved = super::effects::mana::resolve_mana_types_for_ability(&bound, state, ability);

    if let Some(previous) = previous_choice {
        state.last_named_choice = previous;
    }

    vec![color; resolved.len()]
}

/// CR 605.3c: true iff this mana ability has already been begun beneath the
/// current decision and so can't be activated again until it has resolved.
fn mana_ability_activation_begun(
    state: &GameState,
    source_id: ObjectId,
    ability_index: usize,
    ability_def: &AbilityDefinition,
) -> bool {
    let Some(source) = state.objects.get(&source_id) else {
        return false;
    };
    // CR 605.3c + CR 113.2c: a suspended ability is the one announced, wherever its source holds
    // it now, and each equal instance of it on the source can be begun once.
    let suspended = || {
        let begun = state.waiting_for.suspended_mana_abilities();
        begun.filter(|begun| begun.source_id == source_id)
    };
    let announced = suspended()
        .filter(|begun| begun.ability_snapshot.as_ref() == Some(ability_def))
        .count();
    let instances = source.abilities.iter().filter(|held| *held == ability_def);
    (announced > 0 && announced >= instances.count())
        || suspended().any(|begun| {
            begun.ability_snapshot.is_none() && begun.ability_index == Some(ability_index)
        })
}

/// CR 605.3b: Mana abilities resolve immediately unless paying the cost requires a choice,
/// or a later instruction asks one. A search on a copy of the game uses
/// [`activate_mana_ability_on_copy`].
#[allow(clippy::too_many_arguments)]
pub fn activate_mana_ability(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_index: usize,
    ability_def: &AbilityDefinition,
    events: &mut Vec<GameEvent>,
    resume: ManaAbilityResume,
    color_override: Option<ProductionOverride>,
) -> Result<WaitingFor, EngineError> {
    activate_mana_ability_with_payment_mode(
        state,
        source_id,
        player,
        ability_index,
        ability_def,
        events,
        resume,
        color_override,
        CastPaymentMode::Auto,
    )
}

/// CR 605.3b + CR 602.2b: [`activate_mana_ability`] with the player's
/// mana-payment preference. `CastPaymentMode::Manual` stops before the
/// ability's mana sub-cost is paid (see `advance_mana_ability_activation`).
#[allow(clippy::too_many_arguments)]
pub fn activate_mana_ability_with_payment_mode(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_index: usize,
    ability_def: &AbilityDefinition,
    events: &mut Vec<GameEvent>,
    resume: ManaAbilityResume,
    color_override: Option<ProductionOverride>,
    payment_mode: CastPaymentMode,
) -> Result<WaitingFor, EngineError> {
    begin_mana_ability_activation(
        state,
        source_id,
        player,
        ability_index,
        ability_def,
        events,
        resume,
        color_override,
        Vec::new(),
        payment_mode,
    )
}

/// CR 605.3a + CR 602.2b: an engine-authored mana-source option's indexed mana
/// ability activated in `payment_mode` (the player's mode for a land tap, Auto
/// for every other caller); Manual stops before its mana sub-cost is paid (see
/// `advance_mana_ability_activation`).
#[allow(clippy::too_many_arguments)]
pub(super) fn activate_mana_ability_with_selected_taps(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_index: usize,
    ability_def: &AbilityDefinition,
    events: &mut Vec<GameEvent>,
    resume: ManaAbilityResume,
    color_override: Option<ProductionOverride>,
    selected_taps_for_mana: Vec<TapsForManaSelection>,
    payment_mode: CastPaymentMode,
) -> Result<WaitingFor, EngineError> {
    begin_mana_ability_activation(
        state,
        source_id,
        player,
        ability_index,
        ability_def,
        events,
        resume,
        color_override,
        selected_taps_for_mana,
        payment_mode,
    )
}

#[allow(clippy::too_many_arguments)]
fn begin_mana_ability_activation(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_index: usize,
    ability_def: &AbilityDefinition,
    events: &mut Vec<GameEvent>,
    resume: ManaAbilityResume,
    color_override: Option<ProductionOverride>,
    selected_taps_for_mana: Vec<TapsForManaSelection>,
    payment_mode: CastPaymentMode,
) -> Result<WaitingFor, EngineError> {
    let source = state
        .objects
        .get(&source_id)
        .ok_or_else(|| EngineError::InvalidAction("Mana ability source not found".to_string()))?;
    // CR 702.26b: Phased-out permanents are treated as though they do not
    // exist, so they cannot activate abilities.
    if source.is_phased_out_permanent() {
        return Err(EngineError::ActionNotAllowed(
            "Phased-out permanents cannot activate abilities (CR 702.26b)".to_string(),
        ));
    }
    // CR 602.2 + CR 108.4a: the executor counterpart of the readiness gate in
    // `mana_ability_ready_without_simulation_gated`. `GameAction::ActivateAbility`
    // on a mana ability is routed straight here by `engine.rs` rather than through
    // `casting::handle_activate_ability`, so this is where a directly-submitted
    // mana activation is actually authorized and it must apply the same rule.
    // CR 108.4: a card in a hand, graveyard, library or exile is neither a
    // permanent nor a spell and so has no controller; CR 108.4a directs the ask to
    // its owner. `controller_or_owner` is the single authority for that selection
    // and keeps the CR 109.4c command-zone emblem on its controller. This runs
    // ahead of the `activation_zone` check below, so it sees every zone.
    if source.controller_or_owner() != player {
        return Err(EngineError::NotYourPriority);
    }
    let required_zone = ability_def.activation_zone.unwrap_or(Zone::Battlefield);
    if source.zone != required_zone {
        return Err(EngineError::InvalidAction(format!(
            "Object is not in the correct zone (expected {:?})",
            required_zone
        )));
    }
    // CR 118.10 + CR 601.2g + CR 605.3a + CR 601.2h: a held permanent may
    // tap for mana (CR 601.2g) if it stays in its zone, but a mana ability
    // whose cost removes the source from its zone (sacrifice, return to hand,
    // exile, discard) would make the pending cast's deferred cost unpayable.
    refuse_cost_consuming_reserved_source(state, source_id, &ability_def.cost)?;
    if mana_ability_activation_begun(state, source_id, ability_index, ability_def) {
        return Err(EngineError::ActionNotAllowed(
            "A mana ability can't be activated again until it has resolved (CR 605.3c)".to_string(),
        ));
    }
    // CR 602.5: enforce activation prohibitions at the executor, not just at
    // legal-action filtering — a buggy or hostile client may submit
    // `GameAction::ActivateAbility` directly. The mana-ability fast path must
    // honor the same static-ability gates that `casting::handle_activate_ability`
    // applies on the non-mana path, so City of Solitude (CantActivateDuring with
    // exemption: None) and any future CantBeActivated with exemption: None block
    // mana activations as the rules require.
    if super::casting::is_blocked_by_cant_be_activated(state, player, source_id, ability_def) {
        return Err(EngineError::ActionNotAllowed(
            "Activated abilities of this permanent can't be activated (CR 602.5)".to_string(),
        ));
    }
    if super::casting::is_blocked_by_cant_activate_during(state, player, source_id, ability_def) {
        return Err(EngineError::ActionNotAllowed(
            "Activated abilities can't be activated at this time (CR 602.5 + CR 117.1b)"
                .to_string(),
        ));
    }
    super::restrictions::check_activation_restrictions(
        state,
        player,
        source_id,
        ability_index,
        &ability_def.activation_restrictions,
    )?;

    // CR 302.6: Direct mana activations obey the same {T}/{Q} creature gate
    // as non-mana activations, before any journal or cost-payment mutation.
    if let Some(cost) = &ability_def.cost {
        super::restrictions::check_summoning_sickness_for_cost(state, source, cost)?;
    }

    // CR 400.7 + CR 602.2a + CR 605.3b: capture the source incarnation at this
    // announcement — before the cost is paid, the same pre-payment moment the
    // stack path records in `record_activation_announcement` (CR 602.2b routes
    // the cost through the casting steps, CR 601.2h). A cost that moves the
    // source (self-sacrifice, self-exile) advances the storage incarnation
    // before the inline sub-chain resolves; the source-subject condition gate
    // must read this epoch's exit last-known information instead.
    let announced_source_incarnation = Some(source.incarnation);
    let granted_activation_payment =
        super::casting::snapshot_granted_activation_payment(state, source_id, ability_def);
    let rules_execution_node = Some(state.begin_activated_mana_journal_node(source_id));
    advance_mana_ability_activation(
        state,
        PendingManaAbility {
            player,
            source_id,
            ability_index: Some(ability_index),
            rules_execution_node,
            ability_snapshot: Some(ability_def.clone()),
            granted_activation_payment,
            announced_source_incarnation,
            // CR 602.2a + CR 602.5c: capture the usage key at this same
            // announcement — the resolved def is live here, before any cost
            // is paid. A self-sacrifice cost can make the slot unresolvable
            // by completion time; the inline completion consumes this.
            announced_usage_key: Some(super::restrictions::ability_usage_key_for_definition(
                source_id,
                ability_def,
            )),
            color_override,
            resume,
            cost_move_resume: None,
            selected_taps_for_mana,
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        },
        events,
    )
}

fn complete_mana_ability_activation(
    state: &mut GameState,
    source_id: ObjectId,
    ability_index: Option<usize>,
    announced_key: Option<crate::types::game_state::AbilityUsageKey>,
    player: PlayerId,
    events: &mut Vec<GameEvent>,
) {
    let Some(ability_index) = ability_index else {
        return;
    };
    // CR 602.2 + CR 605.3a: counted like every activation, but not journaled:
    // the turn journal holds non-mana activations only (see
    // `GameState::abilities_activated_this_turn_by_player`). The key is the
    // announcement's own — never re-derived here, so a self-sacrifice cost
    // cannot unresolve the slot; a missing key skips exactly like today's
    // missing-entry semantics.
    if let Some(key) = announced_key {
        super::restrictions::record_ability_activation(state, key, None);
    }
    super::casting_targets::emit_keyword_ability_event_if_tagged(
        state,
        source_id,
        ability_index,
        player,
        events,
    );
}

/// Extract the prompt shape for a mana ability that requires a player choice.
///
/// Returns `Some(ManaChoicePrompt::SingleColor)` when the player must pick one
/// color from a set (AnyOneColor, ChoiceAmongExiledColors) and
/// `Some(ManaChoicePrompt::Combination)` when the player must pick one of
/// several fixed multi-mana sequences (filter lands). Returns
/// `Some(ManaChoicePrompt::AnyCombination)` when each produced mana unit has
/// an independent color choice. Returns `None` when production is fully
/// determined (Fixed, Colorless, single-option AnyOneColor).
/// `color_ability` retains the original target context for dynamic color
/// discovery; `count_ability` may be scoped to the count-source target for
/// quantity resolution.
pub(crate) fn mana_choice_prompt(
    effect: &Effect,
    state: &GameState,
    source_id: ObjectId,
    color_ability: Option<&ResolvedAbility>,
    count_ability: Option<&ResolvedAbility>,
) -> Option<ManaChoicePrompt> {
    let Effect::Mana { produced, .. } = effect else {
        return None;
    };
    match produced {
        ManaProduction::AnyOneColor { color_options, .. } if color_options.len() > 1 => {
            // CR 106.5: An ability that would produce mana of an undefined type
            // produces no mana, so it needs no color choice. CR 608.2d: an
            // amount that reads the color chosen for this production (devotion
            // to that color) is decided by that choice, so the prompt is
            // needed when any color would add mana.
            let produces_mana = count_ability
                .map(|ability| {
                    let adds_mana = |produced: &ManaProduction| {
                        !super::effects::mana::resolve_mana_types_for_ability(
                            produced, state, ability,
                        )
                        .is_empty()
                    };
                    if super::effects::mana::any_one_color_count_reads_choice(produced) {
                        color_options.iter().any(|color| {
                            adds_mana(&super::effects::mana::bind_any_one_color_choice(
                                produced, *color,
                            ))
                        })
                    } else {
                        adds_mana(produced)
                    }
                })
                .unwrap_or(true);
            produces_mana.then(|| ManaChoicePrompt::SingleColor {
                options: color_options.iter().map(mana_color_to_type).collect(),
            })
        }
        ManaProduction::AnyCombination { color_options, .. } if color_options.len() > 1 => {
            let ability = count_ability?;
            let count =
                super::effects::mana::resolve_mana_types_for_ability(produced, state, ability)
                    .len();
            if count > 0 {
                Some(ManaChoicePrompt::AnyCombination {
                    count,
                    options: color_options.iter().map(mana_color_to_type).collect(),
                })
            } else {
                None
            }
        }
        ManaProduction::ChoiceAmongExiledColors { source } => {
            let options = super::effects::mana::exiled_color_options(state, *source, source_id);
            if options.len() > 1 {
                Some(ManaChoicePrompt::SingleColor { options })
            } else {
                None
            }
        }
        ManaProduction::AnyOneColorAmongPermanents { filter, .. } => {
            // CR 106.1: Player chooses one of the colors among matching permanents they
            // control.
            let options = super::effects::mana::distinct_colors_among_permanents(
                state,
                color_ability,
                source_id,
                filter,
            )
            .into_iter()
            .map(|color| mana_color_to_type(&color))
            .collect::<Vec<_>>();
            // CR 106.5: An ability that would produce mana of an undefined type
            // produces no mana, so it needs no color choice.
            let produces_mana = count_ability
                .map(|ability| {
                    !super::effects::mana::resolve_mana_types_for_ability(produced, state, ability)
                        .is_empty()
                })
                .unwrap_or(true);
            if options.len() > 1 && produces_mana {
                Some(ManaChoicePrompt::SingleColor { options })
            } else {
                None
            }
        }
        // CR 605.3b: Filter lands — pick one of N fixed multi-mana combinations.
        ManaProduction::ChoiceAmongCombinations { options } if options.len() > 1 => {
            Some(ManaChoicePrompt::Combination {
                options: options
                    .iter()
                    .map(|combo| combo.iter().map(mana_color_to_type).collect())
                    .collect(),
            })
        }
        ManaProduction::ChosenColor {
            fixed_alternative, ..
        } => {
            if fixed_alternative.is_some() {
                // CR 106.5: A fixed alternative makes production resolvable
                // before the color choice. If it resolves to no mana, no color
                // choice is needed. Pure chosen-color production must retain
                // its prompt because that choice can determine its count.
                let produces_mana = count_ability
                    .map(|ability| {
                        !super::effects::mana::resolve_mana_types_for_ability(
                            produced, state, ability,
                        )
                        .is_empty()
                    })
                    .unwrap_or(true);
                if !produces_mana {
                    return None;
                }
            }
            let chosen = super::effects::mana::chosen_color_for_mana(state, source_id);
            match (fixed_alternative, chosen) {
                // CR 106.1: "Add {fixed} or one mana of the chosen color" — once
                // a color is chosen, the player still picks between the fixed
                // color and the chosen color. Dedupe defensively: identical
                // options collapse to a 1-element set (no prompt).
                (Some(fixed), Some(chosen)) => {
                    let mut options = vec![mana_color_to_type(fixed)];
                    let chosen_type = mana_color_to_type(&chosen);
                    if !options.contains(&chosen_type) {
                        options.push(chosen_type);
                    }
                    if options.len() > 1 {
                        Some(ManaChoicePrompt::SingleColor { options })
                    } else {
                        None
                    }
                }
                // CR 106.1: no color chosen yet (cannot occur for Gate lands —
                // the as-enters Choose always fires first — but the field makes
                // it representable). The fixed color is a subset of ALL, so a
                // full five-color prompt loses nothing.
                (Some(_), None) | (None, None) => Some(ManaChoicePrompt::SingleColor {
                    options: ManaColor::ALL.iter().map(mana_color_to_type).collect(),
                }),
                // CR 106.1: pure chosen-color production with a color already
                // chosen — no prompt (Utopia Sprawl class).
                (None, Some(_)) => None,
            }
        }
        // CR 106.7 + CR 106.1b / CR 105.1: Reflecting Pool / Plaza of Harmony
        // class (types, `Colorless` included) and Exotic Orchard / Gond Gate
        // class (colors, never `Colorless`) — surface the union that
        // filter-matching lands could produce, projected by the clause's
        // measure. With 0 or 1 options the resolver handles it without a
        // prompt (CR 106.5: empty union → no mana; single option auto-picks).
        // CR 608.2k: the cost-referent form ("the sacrificed land") offers the
        // referent's own could-produce set from the ability's cost-paid snapshot.
        ManaProduction::AnyProduceableBy {
            measure,
            land_filter,
            ..
        } => {
            let owner = state.objects.get(&source_id).map(|obj| obj.controller)?;
            let options = super::could_produce::options_for_clause(
                state,
                *measure,
                land_filter,
                owner,
                source_id,
                color_ability,
            );
            // CR 106.5: An ability that would produce mana of an undefined type
            // produces no mana, so it needs no color choice.
            let produces_mana = count_ability
                .map(|ability| {
                    !super::effects::mana::resolve_mana_types_for_ability(produced, state, ability)
                        .is_empty()
                })
                .unwrap_or(true);
            if options.len() > 1 && produces_mana {
                Some(ManaChoicePrompt::SingleColor { options })
            } else {
                None
            }
        }
        // CR 903.4 + CR 903.4f + CR 106.5: Dynamically resolve the activator's
        // commander color identity. If the identity contains 0 or 1 colors,
        // the resolver handles it without a prompt (CR 106.5: undefined color
        // produces no mana; single-color identity auto-picks).
        ManaProduction::AnyInCommandersColorIdentity { .. } => {
            let owner = state.objects.get(&source_id).map(|obj| obj.controller)?;
            let identity = super::commander::commander_color_identity(state, owner);
            // CR 106.5: An ability that would produce mana of an undefined type
            // produces no mana, so it needs no color choice.
            let produces_mana = count_ability
                .map(|ability| {
                    !super::effects::mana::resolve_mana_types_for_ability(produced, state, ability)
                        .is_empty()
                })
                .unwrap_or(true);
            if identity.len() > 1 && produces_mana {
                Some(ManaChoicePrompt::SingleColor {
                    options: identity.iter().map(mana_color_to_type).collect(),
                })
            } else {
                None
            }
        }
        // CR 106.1 + CR 202.2c: Omnath, Locus of All — each of the produced mana
        // is freely chosen among the scoped object's colors (dynamic, mirrors
        // AnyCombination but with a runtime-resolved option set). Surface the
        // AnyCombination prompt only when the object has more than one color; 0 or
        // 1 color needs no prompt (CR 106.5 empty → no mana; single auto-picks).
        ManaProduction::AnyCombinationOfObjectColors { scope, .. } => {
            let options =
                super::effects::mana::object_colors_for_scope(state, color_ability, *scope)
                    .iter()
                    .map(mana_color_to_type)
                    .collect::<Vec<_>>();
            if options.len() <= 1 {
                return None;
            }
            let ability = count_ability?;
            let count =
                super::effects::mana::resolve_mana_types_for_ability(produced, state, ability)
                    .len();
            if count > 0 {
                Some(ManaChoicePrompt::AnyCombination { count, options })
            } else {
                None
            }
        }
        // CR 608.2d + CR 106.12a: mana-echo bodies ("add one mana of any type
        // that land produced" — Mirari's Wake, Selesnya Loft Gardens) read
        // their type from the triggering tap event. A single resolution can
        // produce several types at once (Simic Growth Chamber's {G}{U}), and
        // the Oracle asks for exactly ONE of them, so the resolving player
        // must choose when the event carries more than one distinct type.
        // With 0 or 1 distinct types the resolver handles it without a
        // prompt (CR 106.5: empty → no mana; single auto-picks — the common
        // basic-land case stays prompt-free). Options come from the shared
        // `echo_distinct_types` authority so the prompt agrees with the
        // inline gate above on what counts as multi-type. Activation-time
        // calls (whose effect can never be an echo production — no printed
        // activated ability has this shape) see no tap event and stay silent.
        ManaProduction::TriggerEventManaType => {
            let options = state
                .current_trigger_event
                .as_ref()
                .map(echo_distinct_types)
                .unwrap_or_default();
            if options.len() > 1 {
                Some(ManaChoicePrompt::SingleColor { options })
            } else {
                None
            }
        }
        _ => None,
    }
}

/// CR 605.3b: Complete the mana color/combination choice. Cost was already
/// paid before the prompt (either in `activate_mana_ability` or
/// `handle_tap_creatures_for_mana_ability`), so this only produces mana.
/// The `choice` shape must match the `prompt` shape — the engine rejects
/// mismatches (e.g., answering `Combination` to a `SingleColor` prompt).
pub fn handle_choose_mana_color(
    state: &mut GameState,
    pending: &PendingManaAbility,
    prompt: &ManaChoicePrompt,
    chosen: ManaChoice,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let override_value = match (prompt, chosen) {
        (ManaChoicePrompt::SingleColor { options }, ManaChoice::SingleColor(color)) => {
            if !options.contains(&color) {
                return Err(EngineError::InvalidAction(
                    "Chosen color is not among the legal options".to_string(),
                ));
            }
            ProductionOverride::SingleColor(color)
        }
        (ManaChoicePrompt::Combination { options }, ManaChoice::Combination(combo)) => {
            if !options.iter().any(|opt| opt == &combo) {
                return Err(EngineError::InvalidAction(
                    "Chosen combination is not among the legal options".to_string(),
                ));
            }
            ProductionOverride::Combination(combo)
        }
        (ManaChoicePrompt::AnyCombination { count, options }, ManaChoice::Combination(combo)) => {
            if combo.len() != *count || combo.iter().any(|color| !options.contains(color)) {
                return Err(EngineError::InvalidAction(
                    "Chosen mana combination is not legal for this prompt".to_string(),
                ));
            }
            ProductionOverride::Combination(combo)
        }
        _ => {
            return Err(EngineError::InvalidAction(
                "Mana choice shape does not match the active prompt".to_string(),
            ));
        }
    };

    finish_mana_production_choice(state, pending, Some(override_value), None, events)
}

/// CR 605.3b + CR 608.2d: The input chooses the recipient of the exact
/// already-paid activation. The choices are validated by the named prompt.
pub(super) fn handle_choose_mana_recipient(
    state: &mut GameState,
    pending: &PendingManaAbility,
    recipient: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let ability = mana_ability_definition(state, pending)?;
    if chosen_player_mana_production(&ability).is_none()
        || !super::players::player_exists_for_choice(state, recipient)
    {
        return Err(EngineError::InvalidAction("Invalid mana recipient".into()));
    }
    finish_mana_production_choice(state, pending, None, Some(recipient), events)
}

fn finish_mana_production_choice(
    state: &mut GameState,
    pending: &PendingManaAbility,
    color_override: Option<ProductionOverride>,
    recipient: Option<PlayerId>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // CR 602.2a: the same announcement-bound definition production and the
    // activation event used before the prompt.
    let ability_def = mana_ability_definition(state, pending)?;

    let node = pending
        .rules_execution_node
        .unwrap_or_else(|| state.begin_activated_mana_journal_node(pending.source_id));
    // CR 603.3 + CR 117.5: Cost observers were collected while paying the
    // costs and are still deferred. Finish producing mana before the resumed
    // priority boundary can place them together with production observers.
    let choice_action_start = events.len();
    let waiting_tail = state.with_rules_execution_node(node, |state| {
        let waiting_tail = with_bound_mana_activation(
            state,
            pending.source_id,
            pending.player,
            &ability_def,
            pending.chosen_x,
            pending.cost_paid_object.clone(),
            pending.announced_source_incarnation,
            pending.cost_removed_counters,
            |state, resolved| {
                let chosen;
                let resolved = if let Some(recipient) = recipient {
                    chosen = {
                        let mut resolved = resolved.clone();
                        resolved.set_chosen_players_recursive(&[recipient]);
                        resolved
                    };
                    &chosen
                } else {
                    resolved
                };
                produce_mana_from_bound_ability(
                    state,
                    pending.source_id,
                    pending.player,
                    &ability_def,
                    events,
                    color_override,
                    resolved,
                    ManaAbilityCostResolutionMode::Interactive,
                )
            },
        );
        if waiting_tail.is_none() {
            complete_mana_ability_activation(
                state,
                pending.source_id,
                pending.ability_index,
                pending.announced_usage_key.clone(),
                pending.player,
                events,
            );
        }
        waiting_tail
    });
    if let Some(tail) = waiting_tail {
        return Ok(pause_produced_mana_ability(
            state,
            pending.clone(),
            paid_mana_ability_cursor(),
            tail,
            Some(node),
            events,
            choice_action_start,
        ));
    }

    settle_selected_tap_mana_triggers(
        state,
        events,
        choice_action_start,
        pending.source_id,
        &pending.selected_taps_for_mana,
    );

    // CR 603.2 + CR 605.3c + CR 605.4a: Collect production observers and
    // settle triggered mana before resuming the interrupted owner. Each
    // batch-activated color sibling settles its own production the same way.
    if let Some(pause) = collect_completed_mana_frame_events(
        state,
        Vec::new(),
        events,
        choice_action_start,
        ManaTriggerFixedPointResume::Root {
            player: pending.player,
            resume: Box::new(pending.resume.clone()),
        },
    ) {
        return Ok(pause);
    }

    resume_mana_ability_root(state, pending.player, pending.resume.clone(), events)
}

/// CR 605.3b + CR 701.20a: Complete an activated mana ability that paused for an interactive
/// reveal choice (e.g. Metalworker).
pub(crate) fn handle_reveal_choice_for_mana_ability(
    state: &mut GameState,
    pending: PendingManaAbility,
    eligible_cards: &[ObjectId],
    cardinality: ObjectSelectionCardinality,
    chosen: Vec<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    super::effects::reveal_hand::validate_reveal_selection(eligible_cards, cardinality, &chosen)?;
    super::effects::reveal_hand::reveal_selected_hand_cards(state, pending.player, &chosen, events);

    // Each independent activation of a mana ability owns a fresh tracked set:
    // publish it outside any enclosing resolution chain so it never unions into
    // that chain's population, and hand the enclosing chain back afterwards.
    let enclosing_chain = state.chain_tracked_set_id.take();
    super::effects::publish_tracked_set(state, chosen);

    let ability_def = mana_ability_definition(state, &pending)?;

    let node = pending
        .rules_execution_node
        .unwrap_or_else(|| state.begin_activated_mana_journal_node(pending.source_id));
    let choice_action_start = events.len();
    let waiting_tail = state.with_rules_execution_node(node, |state| {
        let waiting_tail = produce_mana_from_ability(
            state,
            pending.source_id,
            pending.player,
            &ability_def,
            events,
            pending.color_override.clone(),
            pending.chosen_x,
            pending.cost_paid_object.clone(),
            pending.announced_source_incarnation,
            pending.cost_removed_counters,
            ManaAbilityCostResolutionMode::Interactive,
        );
        if waiting_tail.is_none() {
            complete_mana_ability_activation(
                state,
                pending.source_id,
                pending.ability_index,
                pending.announced_usage_key.clone(),
                pending.player,
                events,
            );
        }
        waiting_tail
    });

    state.chain_tracked_set_id = enclosing_chain;

    if let Some(tail) = waiting_tail {
        return Ok(pause_produced_mana_ability(
            state,
            pending,
            paid_mana_ability_cursor(),
            tail,
            Some(node),
            events,
            choice_action_start,
        ));
    }

    if let Some(pause) = collect_completed_mana_frame_events(
        state,
        Vec::new(),
        events,
        choice_action_start,
        ManaTriggerFixedPointResume::Root {
            player: pending.player,
            resume: Box::new(pending.resume.clone()),
        },
    ) {
        return Ok(pause);
    }

    let resume = resume_mana_ability_root(state, pending.player, pending.resume, events)?;
    Ok(super::triggers::preserve_order_triggers_resume(state, resume.clone()).unwrap_or(resume))
}

/// CR 605.3a: Bulk-activate the controller's other identical, choice-free mana
/// sources (their remaining Treasures, etc.) with the color just chosen for a
/// `SingleColor` prompt. Runs immediately after `handle_choose_mana_color` has
/// resolved the originally-tapped source; together they activate `count` sources
/// in one `ChooseManaColor` round-trip.
///
/// Each sibling is an independent activated mana ability that resolves
/// immediately and before the next is begun (CR 605.3c), without using the stack
/// (CR 605.3b) — so no player gains priority between them. Cost-payment and mana
/// events append to `events`; the caller's single post-handler trigger scan then
/// fires each sacrifice's observers (Mayhem Devil, Korvold, Cruel Celebrant, …)
/// exactly once. `pending.batch_siblings` was pre-filtered to choice-free,
/// currently-activatable twins (see `cost_resolves_without_choice` /
/// `batch_eligible_siblings`), so no sibling can surface a further interactive
/// prompt — that invariant is asserted below rather than handled. It covers the later
/// instructions too: a source that might ask there is no sibling, and each sibling is
/// checked again before it is used, because an earlier one's damage or counters can have
/// changed the board. The rest then stay untapped.
pub(crate) fn batch_activate_mana_siblings(
    state: &mut GameState,
    pending: &PendingManaAbility,
    chosen: &ManaChoice,
    count: u32,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let ManaChoice::SingleColor(color) = chosen else {
        return Err(EngineError::InvalidAction(
            "Bulk mana activation is only valid for a single-color choice".to_string(),
        ));
    };
    // `count` is validated against `batch_siblings.len() + 1` by the dispatcher
    // before any mana is produced, so `extra` never exceeds the sibling list and
    // `take` is exact.
    let extra = (count as usize).saturating_sub(1);

    // The originally-activated source's mana ability is the shape every sibling
    // was selected to match. Re-resolve each sibling's matching ability index
    // (a sibling may carry unrelated abilities too).
    let reference_def = mana_ability_definition(state, pending)?;

    for &sibling_id in pending.batch_siblings.iter().take(extra) {
        let Some((index, def)) = state.objects.get(&sibling_id).and_then(|obj| {
            obj.abilities
                .iter()
                .position(|ability| *ability == reference_def)
                .map(|index| (index, obj.abilities[index].clone()))
        }) else {
            return Err(EngineError::InvalidAction(
                "Bulk mana source is no longer available".to_string(),
            ));
        };
        // The siblings before this one have changed the board.
        let gates = ManaActivationGates::compute(state);
        if automatic_activation_would_ask(state, pending.player, sibling_id, &def, &gates) {
            break;
        }
        // CR 605.3a + CR 605.3b: independent mana ability, no stack, color fixed.
        let resume = activate_mana_ability(
            state,
            sibling_id,
            pending.player,
            index,
            &def,
            events,
            ManaAbilityResume::Priority,
            Some(ProductionOverride::SingleColor(*color)),
        )?;
        debug_assert!(
            matches!(resume, WaitingFor::Priority { .. }),
            "batched choice-free mana sibling returned an interactive state: {resume:?}"
        );
    }
    Ok(())
}

/// CR 118.3 / CR 605.3b: Complete the tapped-creature choice, then resolve the mana ability.
#[allow(clippy::too_many_arguments)]
pub fn handle_tap_creatures_for_mana_ability(
    state: &mut GameState,
    min_count: usize,
    count: usize,
    mode: TapCreaturesSelectionMode,
    direction: TapStateChange,
    legal_creatures: &[ObjectId],
    pending: &PendingManaAbility,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if mode != TapCreaturesSelectionMode::Fixed {
        return Err(EngineError::InvalidAction(
            "Mana ability tap cost must have a bound count".into(),
        ));
    }
    super::casting_costs::validate_tap_creatures_selection(
        state,
        min_count,
        count,
        mode,
        direction,
        legal_creatures,
        chosen,
    )?;
    let mut updated = pending.clone();
    // CR 608.2k + CR 608.2h + CR 106.7 + CR 701.26b + CR 614.17b: bind a sole
    // untap-selected object through the cost-paid-object channel before the
    // untap payment. Resolution reads the referent's live information while it
    // remains on the battlefield and falls back to the frozen LKI snapshot if
    // it has left. Tap direction and multi-object selections bind nothing.
    if let Some(snapshot) =
        super::casting_costs::capture_single_untap_cost_paid_object(state, direction, chosen)
    {
        updated.cost_paid_object = Some(snapshot);
    }
    updated.chosen_tappers = Some(chosen.to_vec());
    continue_mana_ability_activation(state, updated, events)
}

/// CR 117.1 + CR 118.3 + CR 605.3b + CR 400.7j: Complete a non-self exile
/// mana-ability cost selection. Captures the cost-paid object's public
/// characteristics before the cost is paid, then resumes the activation flow.
pub fn handle_exile_for_mana_ability(
    state: &mut GameState,
    count: usize,
    legal_cards: &[ObjectId],
    pending: &PendingManaAbility,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if chosen.len() != count {
        return Err(EngineError::InvalidAction(format!(
            "Must exile exactly {} card(s), got {}",
            count,
            chosen.len()
        )));
    }
    if contains_duplicate_object_id(chosen) {
        return Err(EngineError::InvalidAction(
            "Cannot exile the same card more than once for a mana ability cost".to_string(),
        ));
    }
    for id in chosen {
        if !legal_cards.contains(id) {
            return Err(EngineError::InvalidAction(
                "Selected card not eligible for mana ability exile cost".to_string(),
            ));
        }
        // CR 118.10: One payment cannot apply to both this mana ability cost
        // and a pending spell's deferred object cost.
        if let Some(reservation) = deferred_spell_object_reservation(state, *id) {
            return Err(EngineError::InvalidAction(
                reservation.refusal("Selected card"),
            ));
        }
    }

    // CR 117.1 + CR 400.7j + CR 608.2k: Capture the cost-paid object's public
    // characteristics before it leaves its zone.
    let captured = chosen.first().and_then(|id| {
        state.objects.get(id).map(|obj| {
            // CR 608.2h + CR 106.7: include what the object could produce
            // as it last existed ("the sacrificed land could produce").
            let lki = super::mana_sources::snapshot_with_produceable_mana_types(state, obj);
            CostPaidObjectSnapshot::capture(obj, lki)
        })
    });

    let mut updated = pending.clone();
    updated.chosen_exiled = chosen.to_vec();
    updated.cost_paid_object = captured;
    continue_mana_ability_activation(state, updated, events)
}

/// CR 117.1 + CR 118.3 + CR 605.3b + CR 202.3: Complete the
/// sacrifice-from-battlefield mana-ability cost selection (Phyrexian Altar class).
/// Captures the cost-paid object's public characteristics before sacrifice so
/// mana production can reference the sacrificed object's mana value when needed.
pub fn handle_sacrifice_for_mana_ability(
    state: &mut GameState,
    count: usize,
    legal_permanents: &[ObjectId],
    pending: &PendingManaAbility,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if chosen.len() != count {
        return Err(EngineError::InvalidAction(format!(
            "Must sacrifice exactly {} permanent(s), got {}",
            count,
            chosen.len()
        )));
    }
    // CR 118.3: one permanent pays for one of the sacrifices.
    if contains_duplicate_object_id(chosen) {
        return Err(EngineError::InvalidAction(
            "Cannot sacrifice the same permanent more than once for a mana ability cost"
                .to_string(),
        ));
    }
    for id in chosen {
        if !legal_permanents.contains(id) {
            return Err(EngineError::InvalidAction(
                "Selected permanent not eligible for mana ability sacrifice cost".to_string(),
            ));
        }
        // CR 118.10: One payment cannot apply to both this mana ability cost
        // and a pending spell's deferred object cost.
        if let Some(reservation) = deferred_spell_object_reservation(state, *id) {
            return Err(EngineError::InvalidAction(
                reservation.refusal("Selected permanent"),
            ));
        }
    }

    let captured = chosen.first().and_then(|id| {
        state.objects.get(id).map(|obj| {
            // CR 608.2h + CR 106.7: include what the object could produce
            // as it last existed ("the sacrificed land could produce").
            let lki = super::mana_sources::snapshot_with_produceable_mana_types(state, obj);
            CostPaidObjectSnapshot::capture(obj, lki)
        })
    });

    let mut updated = pending.clone();
    updated.chosen_sacrificed_battlefield = chosen.to_vec();
    updated.cost_paid_object = captured;
    continue_mana_ability_activation(state, updated, events)
}

/// CR 118.10 + CR 601.2g-h: which of the pending spell's deferred commit-time
/// object payments (sacrifice, exile, or tap) holds `object_id`, if any.
fn deferred_spell_object_reservation(
    state: &GameState,
    object_id: ObjectId,
) -> Option<DeferredObjectReservation> {
    let pending = state
        .pending_cast
        .as_deref()
        .or_else(|| state.waiting_for.pending_cast_ref())?;
    if let Some(reservation) = pending.deferred_object_reservation(object_id) {
        return Some(reservation);
    }
    // CR 118.3 + CR 601.2g: a permanent can tap first. Removing
    // it must still leave a way to pay the queued battlefield
    // exiles. No particular object has been chosen yet.
    if !state
        .objects
        .get(&object_id)
        .is_some_and(|obj| obj.zone == Zone::Battlefield)
    {
        return None;
    }
    strands_battlefield_exile(state, pending, &[object_id])
        .then_some(DeferredObjectReservation::Exile)
}

fn strands_battlefield_exile(
    state: &GameState,
    pending: &crate::types::game_state::PendingCast,
    removed: &[ObjectId],
) -> bool {
    let exiles: Vec<_> = pending
        .unpaid_spell_costs
        .iter()
        .filter_map(|leg| match &leg.cost {
            AbilityCost::Exile { zone, filter, .. }
                if super::cost_payability::exile_cost_effective_zone(*zone, filter.as_ref())
                    == Zone::Battlefield =>
            {
                Some(&leg.cost)
            }
            _ => None,
        })
        .collect();
    if exiles.is_empty() {
        return false;
    }
    let payable = |held: &[ObjectId]| {
        super::cost_payability::spell_costs_have_disjoint_object_assignment_holding(
            state,
            pending.ability.controller,
            pending.object_id,
            &exiles,
            pending.ability.chosen_x,
            held,
        )
    };
    !payable(removed) && payable(&[])
}

fn deferred_spell_object_reserved(state: &GameState, object_id: ObjectId) -> bool {
    deferred_spell_object_reservation(state, object_id).is_some()
}

/// CR 118.10: refuse spending `object_id` on a mana ability's cost while the
/// pending spell holds it; `object` names it in the refusal ("This permanent").
fn refuse_deferred_spell_object(
    state: &GameState,
    object_id: ObjectId,
    object: &str,
) -> Result<(), EngineError> {
    match deferred_spell_object_reservation(state, object_id) {
        Some(reservation) => Err(EngineError::ActionNotAllowed(reservation.refusal(object))),
        None => Ok(()),
    }
}

pub fn handle_discard_for_mana_ability(
    state: &mut GameState,
    count: usize,
    legal_cards: &[ObjectId],
    pending: &PendingManaAbility,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if chosen.len() != count {
        return Err(EngineError::InvalidAction(format!(
            "Must discard exactly {} card(s), got {}",
            count,
            chosen.len()
        )));
    }
    // CR 118.3: one card pays for one of the discards.
    if contains_duplicate_object_id(chosen) {
        return Err(EngineError::InvalidAction(
            "Cannot discard the same card more than once for a mana ability cost".to_string(),
        ));
    }
    for id in chosen {
        if !legal_cards.contains(id) {
            return Err(EngineError::InvalidAction(
                "Selected card not eligible for mana ability cost".to_string(),
            ));
        }
        // CR 118.10: One payment cannot apply to both this mana ability cost
        // and a pending spell's deferred object cost.
        if let Some(reservation) = deferred_spell_object_reservation(state, *id) {
            return Err(EngineError::InvalidAction(
                reservation.refusal("Selected card"),
            ));
        }
    }

    let mut updated = pending.clone();
    updated.chosen_discards = chosen.to_vec();
    continue_mana_ability_activation(state, updated, events)
}

/// CR 117.1 + CR 118.3 + CR 605.3b: Answer a mana ability's cost-choice prompt
/// (`WaitingFor::PayCost` resumed by `CostResume::ManaAbility`) with `chosen`.
/// The single dispatch for the player's answer and for a witness board that
/// activates a mana ability on the player's behalf.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_mana_ability_cost_selection(
    state: &mut GameState,
    kind: &PayCostKind,
    min_count: usize,
    count: usize,
    choices: &[ObjectId],
    pending: &PendingManaAbility,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    match kind {
        // CR 605.1a: the aggregate form never resumes a mana ability;
        // fixed-count and X-sentinel forms both do.
        PayCostKind::TapCreatures { mode, direction } => handle_tap_creatures_for_mana_ability(
            state, min_count, count, *mode, *direction, choices, pending, chosen, events,
        ),
        PayCostKind::Discard => {
            handle_discard_for_mana_ability(state, count, choices, pending, chosen, events)
        }
        PayCostKind::ExileFromManaZone { .. } => {
            handle_exile_for_mana_ability(state, count, choices, pending, chosen, events)
        }
        PayCostKind::Sacrifice => {
            handle_sacrifice_for_mana_ability(state, count, choices, pending, chosen, events)
        }
        // ReturnToHand, Reveal, ExileFromZone, PutIntoLibrary (CR 605.1a: a
        // mana ability's cost can't move a card to a library), RemoveCounter,
        // PutCounters, and Behold do not have mana-ability cost handlers wired
        // today. If a future mana ability uses one of these CR-valid cost
        // shapes, add the corresponding mana-ability handler instead of
        // routing it through the spell pipeline.
        PayCostKind::ReturnToHand
        | PayCostKind::Reveal { shared_quality: _ }
        | PayCostKind::ExileFromZone { .. }
        | PayCostKind::PutIntoLibrary { .. }
        | PayCostKind::PutCounters { .. }
        | PayCostKind::ExileMaterials { .. }
        | PayCostKind::ExilePermanent { .. }
        | PayCostKind::ExileAggregate { .. }
        | PayCostKind::RemoveCounter { .. }
        // CR 701.3d: an unattach-from cost is only ever surfaced via
        // `CostResume::Spell` (targeted activation), never as a mana
        // ability — unreachable here.
        | PayCostKind::UnattachFrom { .. }
        | PayCostKind::Behold { .. } => {
            debug_assert!(
                !matches!(kind, PayCostKind::UnattachFrom { .. }),
                "UnattachFrom cost cannot resume a mana ability",
            );
            Err(EngineError::InvalidAction(
                "Cost kind cannot resume a mana ability".into(),
            ))
        }
    }
}

#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(test)]
static MANA_READINESS_CALLS: AtomicUsize = AtomicUsize::new(0);

/// CR 602.5 + CR 605.3a: True iff this mana ability is activatable right now
/// using only non-simulating, recursion-free gates — the simulation-free prefix
/// of `activate_mana_ability`. Single authority shared by the
/// `can_activate_mana_ability_now` pre-clone gate and the `batch_eligible_siblings`
/// sibling filter, so both agree on readiness without each cloning + recursing
/// the whole game state (the O(N!) cause when N batchable sources are present).
/// CR 602.5 + CR 604.1: hoistable existence gates for the two whole-battlefield
/// activation-prohibition scans inside [`mana_ability_ready_without_simulation`].
///
/// `is_blocked_by_cant_be_activated` (CR 602.5, City of Solitude class) and
/// `is_blocked_by_cant_activate_during` (CR 117.1b) each iterate every
/// battlefield static. Calling them per mana source turns the board-global mana
/// availability sweep into O(N^2) (~700 Cryptolith-Rite tokens × ~700 statics).
/// Computing presence ONCE and gating each scan collapses the sweep to O(N) when
/// no such static exists (the overwhelming common case). Mirrors
/// `combat::CombatStaticGates`. Uses `game_functioning_statics` (a superset of
/// the precise `battlefield_active_statics` the scans use) so a `false` gate is a
/// sound skip; a `true` gate falls through to the exact per-source scan.
///
/// The gates borrow the state they describe, so they can't outlive a change to it.
#[derive(Debug, Clone)]
pub struct ManaActivationGates<'a> {
    state: &'a GameState,
    has_cant_be_activated: bool,
    has_cant_activate_during: bool,
    /// Who is choosing the activations this sweep judges.
    purpose: ManaActivationPurpose,
    /// Filled by the first source whose later instructions need it, because it walks every
    /// object in the game and most sweeps never ask.
    tail_replacements: OnceCell<TailReplacements>,
}

/// CR 614.1: which events after a mana ability's mana some replacement effect watches. The
/// answer is the same for every source.
#[derive(Debug, Clone, Copy)]
struct TailReplacements {
    /// An event that a roll, damage, life or counter instruction makes. One flag for all of
    /// them, because damage also makes life loss, counters and life gain (CR 120.3).
    amounts: bool,
    /// CR 106.3: mana being produced. Only a later instruction that adds mana makes this event.
    mana: bool,
    /// CR 701.21a: the move to a graveyard that a sacrifice makes.
    graveyard_moves: bool,
}

impl<'a> ManaActivationGates<'a> {
    /// Reads both presence flags from the O(1) `StaticModePresence` index (Unit 1)
    /// instead of sweeping `game_functioning_statics`. A post-flush-precise superset:
    /// a spurious `true` falls through to the exact per-source scan. Planning
    /// purpose; the player's own offers use [`Self::compute_for`].
    pub fn compute(state: &'a GameState) -> Self {
        Self::compute_for(state, ManaActivationPurpose::Planning)
    }

    pub fn compute_for(state: &'a GameState, purpose: ManaActivationPurpose) -> Self {
        ManaActivationGates {
            state,
            has_cant_be_activated: static_kind_present(state, StaticModeKind::CantBeActivated),
            has_cant_activate_during: static_kind_present(
                state,
                StaticModeKind::CantActivateDuring,
            ),
            purpose,
            tail_replacements: OnceCell::new(),
        }
    }

    fn tail_replacements(&self) -> TailReplacements {
        *self
            .tail_replacements
            .get_or_init(|| TailReplacements::of(self.state))
    }
}

/// CR 305.6: builds the minimal synthetic `AbilityDefinition` (Tap cost,
/// `Effect::Mana`) standing in for a land's INTRINSIC "{T}: Add [mana
/// symbol]" ability — the ability every land with a basic land type has
/// whether or not any `AbilityDefinition` object represents it. Used so a
/// legality check's `kind`/`exemption`/cost axes (e.g. Damping Matrix's
/// "unless they're mana abilities" carve-out) evaluate identically to how
/// they would against a real, printed mana ability.
fn intrinsic_land_mana_ability_definition(color: ManaColor) -> AbilityDefinition {
    AbilityDefinition::new(
        crate::types::ability::AbilityKind::Activated,
        Effect::Mana {
            produced: ManaProduction::Fixed {
                colors: vec![color],
                contribution: crate::types::ability::ManaContribution::Base,
            },
            restrictions: vec![],
            grants: vec![],
            expiry: None,
            target: None,
        },
    )
    .cost(AbilityCost::Tap)
}

/// CR 305.6 + CR 602.5: Is a land's basic-land-type INTRINSIC mana ability
/// currently blocked — by ANY of the gates a printed mana ability would be
/// checked against? `mana_sources::land_mana_options`'s bare-subtype
/// fallback synthesizes a `ManaSourceOption` for a land with no
/// `AbilityDefinition` object at all (Urborg/Blood-Moon-class grants), but
/// CR 305.6's intrinsic ability is still an activated mana ability, so every
/// gate `mana_ability_ready_without_simulation_gated` applies to a real one —
/// phased-out (CR 702.26b), detained (CR 701.35a), zone (CR 113.6), tapped/
/// can't-tap (CR 101.2 + CR 107.5 + CR 601.2h + CR 602.2b), summoning sickness
/// (CR 302.6), CantBeActivated/CantActivateDuring (CR 602.5), static
/// activation restrictions (CR 604/605.3b) — must apply to it too. Routes the
/// synthetic definition through that SAME single-authority readiness check
/// rather than re-implementing any subset of it: the function takes an
/// `AbilityDefinition` by reference and never indexes `obj.abilities`, so a
/// synthesized definition with no real storage slot is exactly as valid an
/// input as a printed one. `ability_index: 0` is inert here — the intrinsic
/// ability carries empty `activation_restrictions` (so `ability_index` is
/// never read by that check) and a bare `Tap` cost (whose payability check
/// doesn't consult it either).
pub(crate) fn intrinsic_land_mana_ability_blocked(
    state: &GameState,
    controller: PlayerId,
    object_id: ObjectId,
    color: ManaColor,
    gates: Option<&ManaActivationGates>,
) -> bool {
    let ability_def = intrinsic_land_mana_ability_definition(color);
    let ready = match gates {
        Some(gates) => mana_ability_ready_without_simulation_gated(
            state,
            controller,
            object_id,
            0,
            &ability_def,
            ManaPayabilityMode::Current,
            gates,
        ),
        None => {
            mana_ability_ready_without_simulation(state, controller, object_id, 0, &ability_def)
        }
    };
    !ready
}

fn mana_ability_ready_without_simulation(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    ability_def: &AbilityDefinition,
) -> bool {
    // Single-call entry: compute the gates once (one battlefield scan) and
    // delegate. The board-sweep caller (`derive_display_state`) hoists the gates
    // across all sources via `..._gated` instead.
    let gates = ManaActivationGates::compute(state);
    mana_ability_ready_without_simulation_gated(
        state,
        player,
        source_id,
        ability_index,
        ability_def,
        ManaPayabilityMode::Current,
        &gates,
    )
}

pub(crate) fn mana_ability_ready_without_simulation_gated(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    ability_def: &AbilityDefinition,
    payability_mode: ManaPayabilityMode,
    gates: &ManaActivationGates,
) -> bool {
    let Some(obj) = state.objects.get(&source_id) else {
        return false;
    };
    // CR 702.26b: Phased-out permanents are treated as though they do not
    // exist, so they cannot activate abilities.
    if obj.is_phased_out_permanent() {
        return false;
    }
    // CR 701.35a: Detained permanents' activated abilities can't be activated.
    if !obj.detained_by.is_empty() {
        return false;
    }
    // CR 602.2: "Only an object's controller (or its owner, if it doesn't have a
    // controller) can activate its activated ability unless the object specifically
    // says otherwise." CR 108.4: a card is not a permanent or spell — and so has no
    // controller — in a hand, graveyard, library or exile, and CR 108.4a directs
    // anything asking for that controller to use the owner instead. This gate admits
    // those zones (`activation_zone`, checked just below), so it must ask for the
    // permission reference point rather than a raw `.controller`.
    //
    // `GameObject::controller_or_owner` is the single authority for that selection.
    // Routing through it rather than swapping in `.owner` is what keeps the command
    // zone correct: CR 109.4c makes an emblem an object that DOES have a controller
    // while sitting in the command zone, and the helper carries that exception.
    if obj.controller_or_owner() != player {
        return false;
    }
    // CR 113.6 + CR 113.6b: A permanent's abilities function only on the battlefield by
    // default; an ability that states which zones it functions in (activation_zone, e.g.
    // Hand/Graveyard mana abilities) functions only from those zones.
    let required_zone = ability_def.activation_zone.unwrap_or(Zone::Battlefield);
    if obj.zone != required_zone {
        return false;
    }
    // CR 106.12 + CR 602.5a: A tap-cost mana ability requires an untapped source.
    // Gated on has_tap_component so no-tap sacrifice altars stay activatable while tapped.
    if mana_sources::has_tap_component(&ability_def.cost) && obj.tapped {
        return false;
    }
    // CR 101.2 + CR 107.5 + CR 601.2h + CR 602.2b: a "can't become tapped"
    // source can't pay a tap-cost mana ability. A {Q} untap-cost ability is
    // unaffected — untapping is governed by `StaticMode::CantUntap`.
    if mana_sources::has_tap_component(&ability_def.cost)
        && crate::game::restrictions::object_cant_tap(state, source_id)
    {
        return false;
    }
    // CR 601.2g + CR 601.2h: planning must not tap a source held for the
    // in-flight spell's deferred tap cost; the player may (ManaActivationPurpose).
    if mana_sources::has_tap_component(&ability_def.cost)
        && gates.purpose.excludes_held(state, source_id)
    {
        return false;
    }
    // CR 118.10 + CR 601.2g-h: planning (auto-tap / affordability) never
    // simulates, so reject a source whose cost removes a reserved object from
    // its zone directly here. `Current` mode declines the fast path and
    // simulates via `legality_simulation_is_redundant`.
    if payability_mode == ManaPayabilityMode::Planning
        && cost_consumes_reserved_source(state, source_id, &ability_def.cost)
    {
        return false;
    }
    // CR 107.6: A {Q}-cost mana ability requires a currently-tapped source — an
    // already-untapped permanent can't be untapped to pay the cost (Pili-Pala).
    if mana_sources::has_untap_component(&ability_def.cost) && !obj.tapped {
        return false;
    }
    // CR 302.6 + CR 602.5a: a {T}- or {Q}-cost mana ability on a creature that
    // hasn't been controlled since the start of its controller's most recent turn
    // can't be activated (CR 302.6 names both symbols). Haste /
    // CanActivateAbilitiesAsThoughHaste lift it via the shared predicate.
    if (mana_sources::has_tap_component(&ability_def.cost)
        || mana_sources::has_untap_component(&ability_def.cost))
        && super::restrictions::summoning_sick_for_tap_ability(state, obj)
    {
        return false;
    }
    // CR 602.5: CantBeActivated (City of Solitude class) blocks activation.
    // CR 604.1: gated existence check hoisted across the board sweep — the
    // per-source full-battlefield scan only runs when such a static exists.
    if gates.has_cant_be_activated
        && super::casting::is_blocked_by_cant_be_activated(state, player, source_id, ability_def)
    {
        return false;
    }
    // CR 602.5 + CR 117.1b: CantActivateDuring blocks activation during this turn/phase.
    if gates.has_cant_activate_during
        && super::casting::is_blocked_by_cant_activate_during(state, player, source_id, ability_def)
    {
        return false;
    }
    // CR 604 + CR 605.3b: Static activation restrictions must currently hold.
    if super::restrictions::check_activation_restrictions(
        state,
        player,
        source_id,
        ability_index,
        &ability_def.activation_restrictions,
    )
    .is_err()
    {
        return false;
    }
    // CR 605.3a + CR 601.2h: Gate on cost payability, using the shared authority
    // from cost_payability.rs.
    //
    // `Current` — delegates to `is_payable_for_mana_ability`, which checks mana
    // affordability via the auto-tap witness (CR 601.2g) and honors tag-scoped mana
    // via the correct ability index (CR 106.6).
    //
    // `Planning` — delegates to `is_payable_in(…, Some(ability_index), Unguided)`. That function
    // already returns `true` for `AbilityCost::Mana` sub-costs (CR 601.2g defers
    // them to the mana payment step), so filter-land / Signet costs are treated as
    // payable during planning. All other components (sacrifice, pay life, discard,
    // tap) are still checked through the same existing cost-payability authority,
    // preventing them from drifting from the full-legality path.
    if let Some(cost) = &ability_def.cost {
        match payability_mode {
            ManaPayabilityMode::Current => {
                let purpose = gates.purpose;
                if !cost.is_payable_for_mana_ability(
                    state,
                    player,
                    source_id,
                    ability_index,
                    purpose,
                ) {
                    return false;
                }
            }
            ManaPayabilityMode::Planning => {
                // Object-using legs are judged as the mana-ability payment
                // path pays them (unguided), the same as `Current` readiness.
                if !cost.is_payable_in(
                    state,
                    player,
                    source_id,
                    Some(ability_index),
                    super::cost_payability::ObjectLegPayment::Unguided,
                    super::cost_payability::CostSourceRole::AbilitySource,
                    gates.purpose,
                ) {
                    return false;
                }
            }
        }
    }
    true
}

/// CR 605.3a + CR 106.12 + CR 107.6 + CR 701.21a: True when the full-state
/// legality clone in [`can_activate_mana_ability_now_gated`] would only
/// re-derive an answer the non-simulating readiness gate has already settled.
///
/// Two disjoint shapes qualify:
/// * [`mana_sources::cost_conclusively_payable_by_cheap_gate`] — no cost, or a
///   cost built solely from the `{T}`/`{Q}` symbols. Unchanged.
/// * A whole-tree choice-free cost that sacrifices exactly the ability's own
///   source ([`mana_sources::has_unambiguous_self_sacrifice_component`]) —
///   Treasure's `{T}, Sacrifice this token` (CR 111.10a) and Gold's tapless
///   `Sacrifice this token` (CR 111.10c). `SacrificeRequirement::Aggregate`,
///   `Count { count: n > 1 }` and every non-`SelfRef` target are excluded BY
///   CONSTRUCTION by that predicate's `Count { count: 1 }` / `SelfRef` match —
///   a non-self sacrifice may have no legal victim, so its simulation is
///   load-bearing and must not be skipped.
///
/// The second shape is the first MULTI-component cost the engine answers
/// without simulating, so the two divergences an earlier component can
/// introduce are guarded explicitly. Both guards are conservative: a `true`
/// declines the fast path and falls through to the unchanged simulation, so a
/// spurious guard costs performance, never correctness. Note that Guard 2's
/// granularity is the whole board rather than this source: `static_kind_present`
/// is a board-global `StaticModeKind` presence read (CR 604.1), so a single
/// `CantPayCost` or `CantSacrifice` permanent anywhere on the battlefield
/// (Yasharn, Impeccable Sire; Quark, Humble Proprietor) returns EVERY mana
/// source to the clone path, not only the sources a prohibition could actually
/// name.
///
/// Two divergences deliberately need NO guard:
/// * CR 616.1 — a replacement on the sacrifice's battlefield -> graveyard move
///   makes `sacrifice_permanent` return `NeedsReplacementChoice`, which the
///   self-sacrifice payment arm maps to `Ok(ManaAbilityPaymentProgress::Paused)`,
///   so the simulation returns `Ok` and reports the same `true` this path does.
/// * CR 608.2h — the production tail runs after the source has left the
///   battlefield, so a source-referential produced amount (Lotus Blossom's
///   `CountersOn { scope: Source }`) reads last known information. That changes
///   the amount of mana, never the legality answer: the tail's only two `?`
///   operators are `mana_ability_definition` (rescued by the activation's
///   `ability_snapshot`) and `resume_mana_ability_root` (infallible for the
///   `Priority` resume the legality simulation uses).
fn legality_simulation_is_redundant(
    state: &GameState,
    source_id: ObjectId,
    cost: &Option<AbilityCost>,
) -> bool {
    if mana_sources::cost_conclusively_payable_by_cheap_gate(cost) {
        return true;
    }
    mana_sources::has_unambiguous_self_sacrifice_component(cost)
        // CR 118.10 + CR 601.2g: a permanent already committed to a pending
        // spell's deferred object cost is reserved; paying this ability's cost
        // then errors at `activate_mana_ability`. Reuses the payment path's own
        // authority rather than re-deriving it.
        && !cost_consumes_reserved_source(state, source_id, cost)
        // CR 118.3 + CR 601.2h: the readiness gate evaluated
        // `player_cant_sacrifice_as_cost` on the PRE-payment state, but the
        // payment re-evaluates it after this tree's `{T}` component has
        // already tapped the source, and a prohibition's object filter can
        // read that tapped bit (`FilterProp::Tapped`). `CantSacrifice` (Quark)
        // reaches the same function through its object filter, so its
        // presence declines too. O(1) presence reads (CR 604.1): a `false`
        // here is precise post-flush, so the two evaluations are provably
        // identical; a `true` declines and simulates.
        && !static_kind_present(state, StaticModeKind::CantPayCost)
        && !static_kind_present(state, StaticModeKind::CantSacrifice)
}

pub fn can_activate_mana_ability_now(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    ability_def: &AbilityDefinition,
) -> bool {
    // Single-call entry: compute the activation-prohibition gates once and
    // delegate. Board-wide sweeps use `..._gated` to hoist them across sources.
    let gates = ManaActivationGates::compute(state);
    can_activate_mana_ability_now_gated(
        state,
        player,
        source_id,
        ability_index,
        ability_def,
        &gates,
    )
}

/// Gated variant of [`can_activate_mana_ability_now`]: the caller supplies
/// once-computed [`ManaActivationGates`] so a board-global mana sweep does not
/// re-scan the battlefield for activation-prohibition statics per source.
pub fn can_activate_mana_ability_now_gated(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    ability_def: &AbilityDefinition,
    gates: &ManaActivationGates,
) -> bool {
    #[cfg(test)]
    MANA_READINESS_CALLS.fetch_add(1, Ordering::Relaxed);

    if !mana_ability_ready_without_simulation_gated(
        state,
        player,
        source_id,
        ability_index,
        ability_def,
        ManaPayabilityMode::Current,
        gates,
    ) {
        return false;
    }
    // CR 107.3a + CR 601.2b via CR 602.2b: an X-announcing activation stops at
    // its announcement before any cost leg is paid, and the cheap gate above
    // already judged every leg payable at X = 0 (CR 107.1b + CR 601.2h). The
    // only pre-announcement checks it lacks are CR 605.3c (an ability begun
    // beneath this decision can't be activated again) and the CR 601.2g
    // reserved sacrifice. Simulating instead would compute the X cap, whose
    // capacity scan (`x_ceiling_mana_abilities` -> `mana_ability_usable_for_payment`)
    // reads every other source's `Current` readiness, so a second X-announcing
    // source would simulate its own announcement and read this source's
    // readiness back, without end.
    if mana_ability_announces_x(&ability_def.cost) {
        return !mana_ability_activation_begun(state, source_id, ability_index, ability_def)
            && !cost_consumes_reserved_source(state, source_id, &ability_def.cost);
    }
    // CR 605.3a + CR 106.12 + CR 107.6: When the cheap gate already conclusively
    // decides payability (no cost, or a {T}/{Q}-only cost whose production +
    // payment path is infallible), skip the full-state-clone legality
    // simulation. Eliminates the mana-display board-sweep clone-storm (Cryptolith
    // Rite granting bare `{T}: Add` to ~700 tokens => ~700 clones/sweep). Mana/
    // resource/composite costs still simulate — the auto-tap affordability
    // witness (CR 601.2g) must not flip UNAVAILABLE->AVAILABLE. CR 111.10a +
    // CR 701.21a: a whole-tree choice-free cost that sacrifices the ability's
    // OWN source (Treasure, Gold, Lotus Petal) is conclusively decided the same
    // way, behind two state-aware guards — see
    // [`legality_simulation_is_redundant`].
    if legality_simulation_is_redundant(state, source_id, &ability_def.cost) {
        return true;
    }
    // CR 118.3 + CR 601.2h: the readiness gate has counted the counters this cost removes, and
    // paying it can't fail after that. A replacement of the removal only pauses the payment.
    // CR 605.3c: an ability already begun is the one refusal that gate doesn't make.
    if mana_sources::is_tap_and_own_counter_cost(&ability_def.cost)
        && !mana_ability_activation_begun(state, source_id, ability_index, ability_def)
    {
        return true;
    }
    can_activate_mana_ability_by_simulation(state, player, source_id, ability_index, ability_def)
}

fn can_activate_mana_ability_by_simulation(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability_index: usize,
    ability_def: &AbilityDefinition,
) -> bool {
    crate::game::perf_counters::record_state_clone_for_legality();
    crate::game::perf_counters::record_mana_readiness_state_clone();
    let mut simulated = state.clone();
    activate_mana_ability_on_copy(
        &mut simulated,
        source_id,
        player,
        ability_index,
        ability_def,
        &mut Vec::new(),
        ManaAbilityResume::Priority,
        None,
    )
    .is_ok()
}

// CR 701.59: collect-evidence amount inside a (possibly composite) mana-ability cost.
pub(crate) fn collect_evidence_cost_amount(cost: &AbilityCost) -> Option<u32> {
    match cost {
        AbilityCost::CollectEvidence { amount } => Some(*amount),
        AbilityCost::Composite { costs } => costs.iter().find_map(collect_evidence_cost_amount),
        _ => None,
    }
}

/// A flattened mana-ability cost leg whose X the player announces before any
/// cost is paid. The single classifier the announcement gate and the readiness
/// fast path share, so the two cannot disagree about which activations stop at
/// an announcement.
enum AnnouncedXLeg<'a> {
    /// CR 702.179f: "Pay X speed" (Chicago Loop).
    Speed,
    /// CR 107.3a: a mana leg carrying `{X}` (Wizard's Rockets' `{X}, {T},
    /// Sacrifice this artifact`).
    Mana(&'a ManaCost),
    TapCount,
}

// CR 107.3a + CR 601.2b via CR 602.2b + CR 702.179f: a cost leg containing an X
// the ability's text doesn't define, whose value the controller announces as the
// ability is activated, before any cost is paid.
fn announced_x_leg(leg: &AbilityCost) -> Option<AnnouncedXLeg<'_>> {
    match leg {
        AbilityCost::PaySpeed {
            amount:
                QuantityExpr::Ref {
                    qty: QuantityRef::Variable { name },
                },
        } if name == "X" => Some(AnnouncedXLeg::Speed),
        AbilityCost::Mana { cost } if cost.has_x() => Some(AnnouncedXLeg::Mana(cost)),
        AbilityCost::TapCreatures {
            requirement: crate::types::ability::TapCreaturesRequirement::AnnouncedX,
            ..
        } => Some(AnnouncedXLeg::TapCount),
        _ => None,
    }
}

/// CR 107.3a: true iff any leg of this mana ability's cost (at any `Composite`
/// depth — the legs `mana_ability_cost_components` flattens for the cost
/// cursor) announces X. Borrows rather than flattening: this runs on the
/// readiness hot path.
fn mana_ability_announces_x(cost: &Option<AbilityCost>) -> bool {
    fn any_announced_x_leg(cost: &AbilityCost) -> bool {
        match cost {
            AbilityCost::Composite { costs } => costs.iter().any(any_announced_x_leg),
            leg => announced_x_leg(leg).is_some(),
        }
    }
    cost.as_ref().is_some_and(any_announced_x_leg)
}

/// CR 107.3a + CR 118.3: an upper bound on the X `player` could announce for
/// `ability` of `source_id` now: its current speed for "Pay X speed" (CR
/// 702.179f: Chicago Loop), and the source's counters of each type a literal
/// "Remove X ... counters" leg removes (Calciform Pools' storage counters).
/// `None` when no leg bounds X — no X at all, or only an `{X}` mana leg, which
/// spends as much mana as the X it announces.
#[expect(clippy::disallowed_methods, reason = "mana capacity search")]
pub(crate) fn largest_announceable_x(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
) -> Option<u32> {
    let cost = ability.cost.as_ref()?;
    let mut legs = Vec::new();
    append_mana_ability_cost_component_refs(cost, &mut legs);
    legs.into_iter()
        .filter_map(|leg| match leg {
            AbilityCost::PaySpeed { .. } if announced_x_leg(leg).is_some() => {
                Some(super::speed::effective_speed(state, player) as u32)
            }
            AbilityCost::RemoveCounter {
                count: REMOVE_COUNTER_COST_X,
                counter_type,
                target: None,
                ..
            } => Some(removable_counter_count_for_mana_cost(
                state,
                source_id,
                counter_type,
            )),
            _ => None,
        })
        .min()
}

/// CR 107.1c + CR 107.3a: whether the player chooses an amount for this mana
/// ability's cost: an announced X, or how many counters to remove from its source.
pub(super) fn mana_ability_cost_amount_is_chosen(cost: &Option<AbilityCost>) -> bool {
    mana_ability_announces_x(cost) || !chosen_count_self_remove_counter_leaves(cost).is_empty()
}

/// CR 107.3a + CR 107.3i: the X-announcement prompt for a mana ability's cost —
/// the resource to name and the largest X the player can pay. With several
/// X-announcing legs, CR 107.3i makes them share one X, so the announcement is
/// bounded by the smallest leg cap and names that leg's resource.
fn mana_ability_x_announcement(
    state: &GameState,
    pending: &PendingManaAbility,
    cost: &AbilityCost,
) -> Option<(PayableResource, u32)> {
    let mut announcement: Option<(PayableResource, u32)> = None;
    for leg in mana_ability_cost_components(cost) {
        let candidate = match announced_x_leg(&leg) {
            Some(AnnouncedXLeg::TapCount) => (
                PayableResource::TapCountX,
                super::casting_costs::activation_tap_x_max(
                    state,
                    pending.player,
                    pending.source_id,
                    mana_ability_definition(state, pending)
                        .ok()?
                        .granting_object,
                    cost,
                    super::casting_costs::TapCountEligibility {
                        excluded: &ancestors_owing_their_own_tap(state, pending),
                        ..Default::default()
                    },
                )?,
            ),
            None => continue,
            // CR 118.3: a player can't pay a cost without the resources to pay
            // it fully, so X is bounded by the player's current speed.
            // CR 702.179f: a player with no speed has speed 0.
            Some(AnnouncedXLeg::Speed) => (
                PayableResource::Speed,
                super::speed::effective_speed(state, pending.player) as u32,
            ),
            // CR 107.3a + CR 602.2b: a mana ability's `{X}` leg announces X
            // for that cost, so the chosen amount concretizes X.
            Some(AnnouncedXLeg::Mana(mana_leg)) => (
                PayableResource::Mana {
                    base_cost: mana_leg.clone(),
                    composition: ManaAmountComposition::ConcretizeX,
                    turn_face_up: None,
                },
                mana_leg_x_cap(state, pending, mana_leg),
            ),
        };
        announcement = match announcement {
            Some(current) if current.1 <= candidate.1 => Some(current),
            _ => Some(candidate),
        };
    }
    announcement
}

/// CR 107.3a + CR 118.3: the largest X a player can pay for a mana ability's
/// `{X}`-bearing mana leg, from the pool and every other mana source.
/// CR 605.3c + CR 118.3: this activation's source and every activation
/// suspended beneath it can't help pay (a `{T}` source can't be tapped twice) —
/// the same exclusion the leg's payment applies.
fn mana_leg_x_cap(state: &GameState, pending: &PendingManaAbility, leg: &ManaCost) -> u32 {
    let excluded: HashSet<ObjectId> = pending
        .suspended_chain()
        .map(|begun| begun.source_id)
        .collect();
    super::casting_costs::max_x_value_excluding(state, pending.player, leg, None, &excluded)
}

/// CR 107.3a + CR 107.3i + CR 601.2f via CR 602.2b: the activation's cost with
/// the announced X substituted into every mana leg at any `Composite` depth, so
/// each `{X}` is paid as that much generic mana. `None` (not yet announced)
/// leaves the cost unchanged.
fn announced_mana_ability_cost(
    cost: &Option<AbilityCost>,
    chosen_x: Option<u32>,
) -> Option<AbilityCost> {
    match (cost, chosen_x) {
        (Some(cost), Some(x)) => Some(super::casting_costs::bind_activation_tap_count(
            &concretize_announced_mana_x(cost, x),
            x,
        )),
        (cost, _) => cost.clone(),
    }
}

/// CR 605.3a + CR 107.3a: the mana sub-cost `pending` pays, with an announced
/// X concretized — the one cost the gate, the window's pins, its confirmation
/// and its derived view all read.
pub(crate) fn pending_mana_sub_cost(
    state: &GameState,
    pending: &PendingManaAbility,
) -> Result<Option<ManaCost>, EngineError> {
    let ability_def = mana_ability_definition(state, pending)?;
    let activation_cost = announced_mana_ability_cost(&ability_def.cost, pending.chosen_x);
    Ok(mana_sub_cost_of(&activation_cost).cloned())
}

pub(super) fn concretize_announced_mana_x(cost: &AbilityCost, x: u32) -> AbilityCost {
    match cost {
        AbilityCost::Mana { cost } => {
            let mut cost = cost.clone();
            cost.concretize_x(x);
            AbilityCost::Mana { cost }
        }
        AbilityCost::Composite { costs } => AbilityCost::Composite {
            costs: costs
                .iter()
                .map(|cost| concretize_announced_mana_x(cost, x))
                .collect(),
        },
        other => other.clone(),
    }
}

pub(super) fn advance_mana_ability_activation(
    state: &mut GameState,
    pending: PendingManaAbility,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let ability_def = mana_ability_definition(state, &pending)?;

    // CR 107.3a + CR 601.2b via CR 602.2b + CR 702.179f: a mana-ability cost
    // leg carrying an X the text doesn't define — `Pay X speed` (Chicago Loop's
    // `Pay X speed: Add X mana in any combination of colors`) or an `{X}` mana
    // leg (Wizard's Rockets' `{X}, {T}, Sacrifice this artifact: Add X mana in
    // any combination of colors`) — requires the player to announce X before
    // any cost is paid or mana is produced. X is bound to BOTH the cost and the
    // produced-mana count. CR 107.1b: X can't be negative, so the floor is 0.
    if pending.chosen_x.is_none() {
        if let Some((resource, max)) = ability_def
            .cost
            .as_ref()
            .and_then(|cost| mana_ability_x_announcement(state, &pending, cost))
        {
            // CR 118.10 + CR 601.2g: an object already committed to a pending
            // spell's deferred cost can't be consumed for this ability; refuse
            // before announcing rather than after X is chosen.
            refuse_cost_consuming_reserved_source(state, pending.source_id, &ability_def.cost)?;
            let source_id = pending.source_id;
            let player = pending.player;
            return Ok(WaitingFor::PayAmountChoice {
                player,
                resource,
                min: 0,
                max,
                accumulated: 0,
                source_id,
                pending_mana_ability: Some(Box::new(pending)),
            });
        }
    }

    // CR 107.3a + CR 107.3i + CR 601.2f via CR 602.2b: once announced, X is
    // fixed; the {X} leg is paid as that much generic mana — enumeration, the
    // payment window, and the cursor all read this one concrete cost.
    let activation_cost = announced_mana_ability_cost(&ability_def.cost, pending.chosen_x);

    if pending.chosen_discards.is_empty() {
        if let Some((count, cards)) =
            discard_cost_choice(state, pending.player, pending.source_id, &ability_def)
        {
            if cards.len() < count {
                return Err(EngineError::ActionNotAllowed(
                    "Not enough cards in hand to discard for mana ability".to_string(),
                ));
            }
            return match DiscardCostSelection::new(
                state,
                pending.player,
                pending.source_id,
                count,
                cards,
            ) {
                // CR 701.9b + CR 404.3 + CR 605.3b: no choice and nothing to arrange. Record
                // the selection the prompt's answer would record and continue, as
                // `route_pool_payment_plans` does for a single plan.
                DiscardCostSelection::Forced(cards) => {
                    let mut updated = pending;
                    updated.chosen_discards = cards;
                    advance_mana_ability_activation(state, updated, events)
                }
                DiscardCostSelection::Prompt { count, eligible } => Ok(WaitingFor::PayCost {
                    player: pending.player,
                    kind: PayCostKind::Discard,
                    choices: eligible,
                    count,
                    min_count: 0,
                    resume: CostResume::ManaAbility {
                        mana_ability: Box::new(pending),
                    },
                }),
            };
        }
    }

    // CR 107.3a + CR 601.2h: surface the exact written tap cost only after
    // X is announced. A cost bound to zero skips this prompt.
    if pending.chosen_tappers.is_none() {
        // CR 601.2h: a parent activation that still owes its own {T} needs
        // its source untapped, so an announced tap count can't spend it. A
        // written fixed tap cost keeps its existing eligibility, so Pili-Pala
        // can tap for Grand Architect inside its own payment window.
        let suspended_sources: Vec<ObjectId> = if ability_def
            .cost
            .as_ref()
            .is_some_and(super::casting_costs::activation_has_announced_tap_count)
        {
            ancestors_owing_their_own_tap(state, &pending)
        } else {
            Vec::new()
        };
        if let Some((min_count, max_count, creatures, mode, direction)) = tap_creature_cost_choice(
            state,
            pending.player,
            pending.source_id,
            ability_def.granting_object,
            &activation_cost,
            &suspended_sources,
        ) {
            if creatures.len() < min_count {
                return Err(EngineError::ActionNotAllowed(if direction.is_untap() {
                    "Not enough eligible permanents to untap for mana ability cost".to_string()
                } else {
                    "Not enough untapped creatures to pay mana ability cost".to_string()
                }));
            }
            return Ok(WaitingFor::PayCost {
                player: pending.player,
                kind: PayCostKind::TapCreatures { mode, direction },
                choices: creatures,
                count: max_count,
                min_count,
                resume: CostResume::ManaAbility {
                    mana_ability: Box::new(pending),
                },
            });
        }
    }

    // CR 117.1 + CR 118.3 + CR 400.7j: Non-self exile as a mana ability cost.
    // Library costs are deterministic top-card payment, so prepare their
    // selected objects and cost-paid snapshot before any mana output prompt.
    if pending.chosen_exiled.is_empty() {
        if let Some(updated) =
            prepare_deterministic_exile_cost_selection(state, &pending, &ability_def.cost)?
        {
            return advance_mana_ability_activation(state, updated, events);
        }
    }

    // CR 117.1 + CR 118.3: Interactive non-self exile costs (Food Chain,
    // Titans' Nest) choose objects before producing mana so the cost-paid
    // object's public characteristics can be captured at payment time.
    if pending.chosen_exiled.is_empty() {
        if let Some((count, zone, cards)) =
            exile_cost_choice(state, pending.player, pending.source_id, &ability_def)
        {
            if cards.len() < count {
                return Err(EngineError::ActionNotAllowed(
                    "Not enough eligible cards to exile for mana ability cost".to_string(),
                ));
            }
            return Ok(WaitingFor::PayCost {
                player: pending.player,
                kind: PayCostKind::ExileFromManaZone { zone },
                choices: cards,
                count,
                min_count: 0,
                resume: CostResume::ManaAbility {
                    mana_ability: Box::new(pending),
                },
            });
        }
    }

    // CR 117.1 + CR 118.3: Non-self sacrifice-from-battlefield as a mana
    // ability cost (Phyrexian Altar class). Surface the player choice before
    // producing mana so the selected permanent is sacrificed as the cost.
    if pending.chosen_sacrificed_battlefield.is_empty() {
        if let Some((count, permanents)) =
            sacrifice_cost_choice(state, pending.player, pending.source_id, &ability_def)
        {
            if permanents.len() < count {
                return Err(EngineError::ActionNotAllowed(
                    "Not enough eligible permanents to sacrifice for mana ability cost".to_string(),
                ));
            }
            return Ok(WaitingFor::PayCost {
                player: pending.player,
                kind: PayCostKind::Sacrifice,
                choices: permanents,
                count,
                min_count: 0,
                resume: CostResume::ManaAbility {
                    mana_ability: Box::new(pending),
                },
            });
        }
    }

    // CR 605.2 + CR 701.59: "Collect evidence N" in a (possibly composite)
    // mana-ability cost (Cryptex) requires interactively exiling graveyard
    // cards before any mana is produced. Surface the choice via the shared
    // CollectEvidenceChoice prompt, resuming this activation once cards are
    // chosen. Keyed on not-yet-collected (empty selection).
    if pending.collected_evidence.is_empty() {
        if let Some(cost) = &ability_def.cost {
            if let Some(amount) = collect_evidence_cost_amount(cost) {
                // CR 605.2 + CR 605.3b: pay the ability's cost before producing mana.
                if !super::effects::collect_evidence::can_collect_evidence(
                    state,
                    pending.player,
                    None,
                    amount,
                ) {
                    return Err(EngineError::ActionNotAllowed(
                        "Cannot pay collect-evidence cost for mana ability".to_string(),
                    ));
                }
                return Ok(
                    super::effects::collect_evidence::begin_cost_payment_for_mana_ability(
                        state,
                        pending.player,
                        amount,
                        pending,
                    ),
                );
            }
        }
    }

    // CR 118.3 + CR 601.2h: a composite cost mixing an `Any`-type chosen-count
    // `RemoveCounter` leaf with a TYPED (`OfType`) chosen-count leaf has no
    // sound reservation model and is deliberately left unsupported rather than
    // mishandled — see `chosen_count_remove_counter_leaves_mix_any_with_typed`'s
    // doc comment for the full bin-packing rationale (briefly: reserving the
    // `Any` leaf's amount against the typed leaf can wrongly refuse a legal
    // payment, e.g. 3 storage + 2 charge counters with an `Any` choice of 3
    // then a charge choice of 2; NOT reserving it risks the untyped `Any`
    // removal consuming the counters the typed leaf needed instead). This
    // predicate is shared with the parser
    // (`demote_unsupported_composite_counter_choice_costs` in `oracle.rs`),
    // which must not accept this shape as an ordinary supported cost, so the
    // two layers can never disagree about which shape is unsupported.
    //
    // Two `OfType` leaves of the same type, or two `Any` leaves, are NOT
    // matched here and remain fully supported: both members of either pair
    // draw from literally the same pool, so `reserved_overlapping_counter_count`
    // below reserves them exactly, with no allocation ambiguity.
    if let Some(cost) = &ability_def.cost {
        if crate::types::ability::chosen_count_remove_counter_leaves_mix_any_with_typed(cost) {
            return Err(EngineError::InvalidAction(
                "A composite mana-ability cost combining an \"any number of\" counter-choice \
                 leaf of unspecified type with a typed counter-choice leaf is not supported"
                    .to_string(),
            ));
        }
    }

    // CR 107.3a (literal "Remove X counters") / CR 107.1c (literal "any number
    // of" counters): a mana-ability cost using either chosen-count sentinel
    // requires choosing the count before costs are paid and mana is produced.
    // Walked via the SAME recursive flatten payment uses
    // (`append_mana_ability_cost_components`) rather than a hand-rolled
    // one-level-deep matcher, so a chosen-count `RemoveCounter` nested inside
    // more than one level of `Composite` (e.g. a static cost tax wraps the
    // base cost in an outer `Composite`) is still found — otherwise payment
    // would reach a leaf with no prior prompt and fail with "Missing counter
    // count for mana ability". A composite cost with more than one such leaf
    // (a literal-X leaf alongside an unrelated "any number of" leaf) prompts
    // for each leaf in turn, appending one independent entry per leaf to
    // `chosen_counter_counts` rather than collapsing them into one value.
    // CR 118.3 + CR 601.2h: the `max` offered for each subsequent leaf
    // already excludes whatever an EARLIER, type-overlapping leaf reserved
    // (`next_unchosen_remove_counter_leaf_bounds`), so two leaves that can draw
    // from the same counters (same type, or an `Any` leaf) can never together
    // announce more than the object actually has.
    if let Some((min, max)) = next_unchosen_remove_counter_leaf_bounds(
        state,
        pending.source_id,
        &ability_def.cost,
        &pending.chosen_counter_counts,
        pending.chosen_x,
    ) {
        if min > max {
            return Err(EngineError::ActionNotAllowed(
                "Not enough counters to pay the announced X for every cost clause".to_string(),
            ));
        }
        return Ok(WaitingFor::PayAmountChoice {
            player: pending.player,
            resource: PayableResource::Counters,
            min,
            max,
            accumulated: 0,
            source_id: pending.source_id,
            pending_mana_ability: Some(Box::new(pending)),
        });
    }

    // CR 605.3a + CR 602.2b + CR 601.2g-h + CR 107.4e: Resolve the mana
    // sub-cost payment before producing any mana or prompting for output
    // choices. If the current pool already offers multiple hybrid assignments,
    // surface `PayManaAbilityMana` so the player picks. If the pool cannot
    // cover the sub-cost yet, fall through to the real payment site, which may
    // activate other mana abilities while paying this activation cost (CR
    // 117.1d / CR 118.2).
    if pending.chosen_mana_payment.is_none() {
        if let Some(sub_cost) = mana_sub_cost_of(&activation_cost) {
            // CR 602.2b + CR 601.2g + CR 605.3a: a manually paid mana ability gives its
            // player the chance to activate mana abilities, and to direct which pool
            // mana pays, before its mana sub-cost is paid (CR 601.2h). Nothing has
            // been paid yet, so withdrawing it reverses cleanly (CR 734.1).
            if super::casting::payment_mode_pays_mana_manually(pending.payment_mode)
                && sub_cost.mana_value() > 0
            {
                return Ok(WaitingFor::ManaAbilityManaPayment {
                    player: pending.player,
                    pending_mana_ability: Box::new(pending),
                });
            }
            let activation_context =
                super::casting::pending_mana_ability_payment_context(state, &pending);
            let activation_ctx = activation_context.as_payment_context();
            let plans = enumerate_hybrid_payment_plans(state, &pending, sub_cost, &activation_ctx);
            match plans.len() {
                0 if {
                    // CR 605.3c: auto-tap may not pay with a source suspended beneath this one.
                    let excluded_sources: HashSet<ObjectId> = pending
                        .suspended_chain()
                        .map(|begun| begun.source_id)
                        .collect();
                    !super::casting::can_pay_mana_cost_after_auto_tap_with_context(
                        state.clone(),
                        pending.player,
                        Some(pending.source_id),
                        sub_cost,
                        Some(&activation_ctx),
                        &excluded_sources,
                    )
                } =>
                {
                    // CR 605.3a + CR 117.1d + CR 601.2g via CR 602.2b: the player
                    // may activate other mana abilities to pay this one's mana
                    // cost; the window opens only when such an ability exists. A
                    // payment window's search activates those itself first, so on
                    // its copy the ability is just not payable yet, and asking
                    // whether one exists would copy the board for each producer.
                    if state.unasked_mana_tail == Some(UnaskedManaTail::PaymentWindowSearch)
                        || !super::mana_sources::has_activatable_player_choice_mana_ability_for_payment(
                            state,
                            pending.player,
                            Some(pending.source_id),
                            Some(&activation_ctx),
                        )
                    {
                        return Err(EngineError::ActionNotAllowed(
                            "Cannot pay mana cost for mana ability".to_string(),
                        ));
                    }
                    return Ok(WaitingFor::ManaAbilityManaPayment {
                        player: pending.player,
                        pending_mana_ability: Box::new(pending),
                    });
                }
                0 => {}
                _ => return route_pool_payment_plans(state, pending, plans, events),
            }
        }
    }

    // CR 601.2h + CR 602.2b + CR 616.1: The activation owns a serialized
    // component cursor while any replaceable cost move is paused. It never
    // re-enters this choice-discovery prefix after the player answers a
    // replacement choice, so paid components and selected objects stay paid.
    let cost_event_start = events.len();
    // CR 605.3c: the same exclusion binds the payment the feasibility check admitted.
    let suspended_sources: HashSet<ObjectId> = pending
        .suspended_chain()
        .map(|begun| begun.source_id)
        .collect();
    continue_mana_ability_cost_payment(
        state,
        pending,
        mana_ability_cost_cursor(
            &activation_cost,
            &suspended_sources,
            None,
            ManaAbilityCostResolutionMode::Interactive,
            None,
        ),
        events,
        cost_event_start,
    )
}

/// CR 605.3a + CR 107.4e: route a non-empty set of pool payment plans — one
/// plan pays, several ask which hybrid assignment.
fn route_pool_payment_plans(
    state: &mut GameState,
    pending: PendingManaAbility,
    plans: Vec<Vec<ManaType>>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    debug_assert!(!plans.is_empty());
    match <[Vec<ManaType>; 1]>::try_from(plans) {
        Ok([plan]) => {
            let mut updated = pending;
            updated.chosen_mana_payment = Some(plan);
            advance_mana_ability_activation(state, updated, events)
        }
        Err(options) => Ok(WaitingFor::PayManaAbilityMana {
            player: pending.player,
            options,
            pending_mana_ability: Box::new(pending),
        }),
    }
}

/// CR 601.2h + CR 118.3a via CR 602.2b: the player confirms a manual mana
/// ability's payment. The CR 601.2g opportunity is over, so the mana sub-cost
/// is paid from the pool as it stands — pinned units first — or refused
/// (CR 601.2h: unpayable costs can't be paid); the window stays open.
pub(crate) fn confirm_manual_mana_ability_payment(
    state: &mut GameState,
    pending: PendingManaAbility,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if !super::casting::payment_mode_pays_mana_manually(pending.payment_mode) {
        return Err(EngineError::ActionNotAllowed(
            "Only a manual mana-ability payment is confirmed by passing".to_string(),
        ));
    }
    let sub_cost = pending_mana_sub_cost(state, &pending)?.ok_or_else(|| {
        EngineError::InvalidAction("This mana ability has no mana cost to pay".to_string())
    })?;
    let activation_context = super::casting::pending_mana_ability_payment_context(state, &pending);
    let plans = enumerate_hybrid_payment_plans(
        state,
        &pending,
        &sub_cost,
        &activation_context.as_payment_context(),
    );
    if plans.is_empty() {
        return Err(EngineError::ActionNotAllowed(
            "The mana pool does not cover this mana ability's cost".to_string(),
        ));
    }
    route_pool_payment_plans(state, pending, plans, events)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManaAbilityPaymentProgress {
    Complete,
    Paused,
}

/// CR 601.2h + CR 605.3c: the sources of the mana abilities this activation is
/// paying for whose own cost taps that source. Their {T} is still owed, so an
/// announced tap count can't spend them. Any other parent source stays
/// eligible: CR 605.3c only stops the parent ability from being activated
/// again (enforced where activation begins), not its source from paying
/// another cost.
fn ancestors_owing_their_own_tap(state: &GameState, pending: &PendingManaAbility) -> Vec<ObjectId> {
    pending
        .suspended_chain()
        .skip(1)
        .filter(|begun| {
            mana_ability_definition(state, begun)
                .is_ok_and(|definition| cost_has_source_tap_component(&definition.cost))
        })
        .map(|begun| begun.source_id)
        .collect()
}

/// CR 602.2a + CR 605.3b: the mana ability being activated, as bound when it was
/// announced. The announcement snapshot is authoritative: once a cost moves the
/// source (resetting its abilities) or a granted ability is removed, the live
/// index may name a different ability, and production, completion and the
/// activation's kind must all read the one definition the player activated.
/// Only a pending restored from before the snapshot existed (`None`) falls back
/// to the live index.
fn mana_ability_definition(
    state: &GameState,
    pending: &PendingManaAbility,
) -> Result<AbilityDefinition, EngineError> {
    if let Some(snapshot) = pending.ability_snapshot.as_ref() {
        return Ok(snapshot.clone());
    }
    state
        .objects
        .get(&pending.source_id)
        .and_then(|obj| {
            pending
                .ability_index
                .and_then(|index| obj.abilities.get(index))
        })
        .cloned()
        .ok_or_else(|| EngineError::InvalidAction("Mana ability no longer exists".to_string()))
}

/// CR 603.2 + CR 603.3b: Build the child-facing snapshot of a live synchronous
/// parent frame. Only this clone's ledger gains the parent's current unscanned
/// suffix; the live parent cursor keeps its own `cost_event_start` and its
/// events remain in the reducer vector, so a synchronous child that drops the
/// snapshot cannot duplicate the root's eventual scan. Preparation runs at every
/// child entry, so a later pausing sibling inherits the parent prefix plus all
/// earlier synchronously completed siblings in chronological order.
fn parent_snapshot_with_current_cost_events(
    parent: &ManaAbilityCostParent,
    events: &[GameEvent],
) -> ManaAbilityCostParent {
    debug_assert!(
        matches!(
            parent.lifecycle,
            ManaAbilityCostParentLifecycle::Synchronous
        ),
        "only a live synchronous parent may be augmented; a suspended parent's prefix is already durable"
    );
    debug_assert!(
        parent.current_action_event_start <= events.len(),
        "parent event marker must index the live reducer event vector"
    );
    let mut prepared = parent.clone();
    if matches!(
        parent.lifecycle,
        ManaAbilityCostParentLifecycle::Synchronous
    ) {
        let start = parent.current_action_event_start.min(events.len());
        prepared
            .cursor
            .deferred_cost_events
            .extend_from_slice(&events[start..]);
    }
    prepared
}

fn mana_ability_cost_cursor(
    cost: &Option<AbilityCost>,
    excluded_sources: &HashSet<ObjectId>,
    sub_cost_demand: Option<&mana_payment::ColorDemand>,
    resolution_mode: ManaAbilityCostResolutionMode,
    parent: Option<&ManaAbilityCostParent>,
) -> ManaAbilityCostCursor {
    let remaining = cost
        .as_ref()
        .map(mana_ability_cost_components)
        .unwrap_or_default();
    let mut excluded_sources: Vec<_> = excluded_sources.iter().copied().collect();
    excluded_sources.sort_unstable_by_key(|source_id| source_id.0);
    ManaAbilityCostCursor {
        remaining,
        activation: ManaAbilityActivationStage::Unpublished,
        remaining_life_payments: Vec::new(),
        resolution_mode,
        excluded_sources,
        sub_cost_demand: sub_cost_demand.copied(),
        next_tapper: 0,
        next_discard: 0,
        next_exiled: 0,
        next_sacrificed: 0,
        next_counter_choice: 0,
        cost_removed_counters: None,
        counter_removal: None,
        selected_exile_remaining: None,
        selected_sacrifice_remaining: None,
        // CR 603.2 + CR 603.3b: A nested child starts with an empty frame-local
        // ledger. Its parent snapshot retains every ancestor-owned event
        // opaquely until a suspended child moves its own events upward.
        deferred_cost_events: Vec::new(),
        current_action_deferred_start: 0,
        parent: parent.cloned().map(Box::new),
    }
}

/// CR 601.2h + CR 602.2b: The leaf components of a mana ability's cost, in the
/// order its cost cursor pays them, with every `Composite` (at any depth)
/// flattened. The single authority for that shape: the cursor pays exactly these
/// components, and auto-tap planning inspects the same list
/// (`casting_costs::planned_mana_sub_costs_fundable`), so the two cannot disagree
/// about how many mana payments an activation makes.
pub(crate) fn mana_ability_cost_components(cost: &AbilityCost) -> Vec<AbilityCost> {
    let mut remaining = Vec::new();
    append_mana_ability_cost_components(cost, &mut remaining);
    remaining
}

/// CR 106.1 + CR 605.1a: the colors of mana a mana ability can produce.
/// Used to prioritize candidates that produce needed colors during the
/// CR 601.2g window search. Returns an empty slice for abilities with
/// variable output (X, choices) or unknown output.
pub(crate) fn mana_ability_output_colors(def: &AbilityDefinition) -> Vec<ManaType> {
    // The ability definition has a single effect (for mana abilities).
    // Look for Effect::Mana with its ManaProduction.
    let effect = &*def.effect;
    let Effect::Mana { produced, .. } = effect else {
        return Vec::new();
    };
    mana_production_colors(produced)
}

/// Extract the possible ManaType colors from a ManaProduction.
/// Returns all colors the production could produce (for choice-based
/// productions, returns all options). Variable-count productions
/// (QuantityExpr::Variable) still return their color options.
fn mana_production_colors(produced: &ManaProduction) -> Vec<ManaType> {
    use crate::types::mana::ManaType;
    let mut colors = Vec::new();
    match produced {
        ManaProduction::Fixed {
            colors: mana_colors,
            ..
        } => {
            colors.extend(mana_colors.iter().map(|&c| ManaType::from(c)));
        }
        ManaProduction::Colorless { .. } => {
            colors.push(ManaType::Colorless);
        }
        ManaProduction::Mixed {
            colors: mana_colors,
            ..
        } => {
            colors.push(ManaType::Colorless);
            colors.extend(mana_colors.iter().map(|&c| ManaType::from(c)));
        }
        ManaProduction::AnyOneColor { color_options, .. } => {
            colors.extend(color_options.iter().map(|&c| ManaType::from(c)));
        }
        ManaProduction::AnyCombination { color_options, .. } => {
            colors.extend(color_options.iter().map(|&c| ManaType::from(c)));
        }
        ManaProduction::ChosenColor {
            fixed_alternative, ..
        } => {
            if let Some(c) = fixed_alternative {
                colors.push(ManaType::from(*c));
            }
            // The chosen color is not known at parse time, so we can't include it.
            // This production will have lower priority, which is fine.
        }
        ManaProduction::NotedType { .. } => {
            // Noted type is dynamic, can't determine at parse time.
        }
        ManaProduction::AnyCombinationOfObjectColors { .. } => {
            // Dynamic based on object's colors.
        }
        ManaProduction::AnyProduceableBy { .. } => {
            // Dynamic based on land's producible types.
        }
        ManaProduction::ChoiceAmongExiledColors { .. } => {
            // Dynamic based on exiled cards.
        }
        ManaProduction::ChoiceAmongCombinations { options, .. } => {
            for combo in options {
                colors.extend(combo.iter().map(|&c| ManaType::from(c)));
            }
        }
        ManaProduction::AnyInCommandersColorIdentity { .. } => {
            // Dynamic based on commander's color identity.
        }
        ManaProduction::AnyOneColorAmongPermanents { .. } => {
            // Dynamic based on permanents.
        }
        ManaProduction::DistinctColorsAmongPermanents { .. } => {
            // Dynamic based on permanents.
        }
        ManaProduction::TriggerEventManaType => {
            // Dynamic based on trigger event.
        }
    }
    colors
}

fn append_mana_ability_cost_components(cost: &AbilityCost, remaining: &mut Vec<AbilityCost>) {
    match cost {
        AbilityCost::Composite { costs } => {
            for cost in costs {
                append_mana_ability_cost_components(cost, remaining);
            }
        }
        cost => remaining.push(cost.clone()),
    }
}

fn promote_cost_move_resume(pending: &mut PendingManaAbility) {
    if let Some(resume) = pending.cost_move_resume.take() {
        pending.resume = resume;
    }
}

fn promote_cost_move_resume_chain(
    pending: &mut PendingManaAbility,
    parent: Option<&mut ManaAbilityCostParent>,
) {
    promote_cost_move_resume(pending);
    if let Some(parent) = parent {
        promote_cost_move_resume_chain(&mut parent.pending, parent.cursor.parent.as_deref_mut());
    }
}

fn suspend_mana_ability_parent_chain(parent: Option<&mut ManaAbilityCostParent>) {
    if let Some(parent) = parent {
        parent.lifecycle = ManaAbilityCostParentLifecycle::Suspended;
        suspend_mana_ability_parent_chain(parent.cursor.parent.as_deref_mut());
    }
}

/// Only a pre-delivery replacement-ordering pause may replace the active prompt
/// with `ReplacementChoice`. A post-delivery substitute can keep a replacement
/// record while it waits on its own prompt, so it has no ordering player and
/// must remain visible.
fn pause_pre_delivery_mana_cost_replacement_choice(
    state: &mut GameState,
    choice_player: Option<PlayerId>,
) {
    if let Some(choice_player) = choice_player.filter(|_| state.pending_replacement.is_some()) {
        super::costs::pause_cost_payment_for_replacement_choice(state, choice_player);
    }
}

fn pause_mana_ability_cost_payment(
    state: &mut GameState,
    pre_delivery_choice_player: Option<PlayerId>,
    mut pending: PendingManaAbility,
    mut cursor: ManaAbilityCostCursor,
    events: &[GameEvent],
    cost_event_start: usize,
) {
    // CR 605.3b + CR 616.1: Promote the typed root only on the paused path.
    // In particular, a synchronously completed auto-tap must return normally
    // so its caller can spend the mana rather than recursively retrying.
    promote_cost_move_resume_chain(&mut pending, cursor.parent.as_deref_mut());
    // CR 605.3b + CR 605.3c: Only a pause unwinds the parent's synchronous
    // call frame. Mark the complete parent chain so the resumed child, and no
    // synchronously completed child, takes ownership of continuing it.
    suspend_mana_ability_parent_chain(cursor.parent.as_deref_mut());
    cursor.current_action_deferred_start = cursor.deferred_cost_events.len();
    cursor
        .deferred_cost_events
        .extend_from_slice(&events[cost_event_start..]);
    state.pending_cost_move_resume = Some(PendingCostMoveResume::ManaAbilityPayment {
        pending: Box::new(pending),
        cursor,
    });
    pause_pre_delivery_mana_cost_replacement_choice(state, pre_delivery_choice_player);
}

/// CR 605.3b + CR 608.2c + CR 608.2d: park a mana ability whose mana was added while a
/// later instruction waits for a player. The parked root carries what the activation
/// was for, so the priority boundary finishes it (`finish_produced_mana_ability`)
/// once everything above `tail` has retired. Returns the open question.
fn pause_produced_mana_ability(
    state: &mut GameState,
    mut pending: PendingManaAbility,
    mut cursor: ManaAbilityCostCursor,
    tail: ReplacementSubtreeBoundary,
    node: Option<crate::types::resolved_commands::RulesExecutionNodeRef>,
    events: &[GameEvent],
    event_start: usize,
) -> WaitingFor {
    cursor.activation = ManaAbilityActivationStage::Produced { tail };
    pending.rules_execution_node = node;
    pause_mana_ability_cost_payment(state, None, pending, cursor, events, event_start);
    state.waiting_for.clone()
}

/// CR 605.3b: the cursor of an activation whose costs were all paid before a prompt
/// that keeps only the activation itself (a colour, recipient or reveal choice).
fn paid_mana_ability_cursor() -> ManaAbilityCostCursor {
    mana_ability_cost_cursor(
        &None,
        &HashSet::new(),
        None,
        ManaAbilityCostResolutionMode::Interactive,
        None,
    )
}

/// CR 605.4a + CR 608.2d + CR 605.3b: A nested mana sub-cost's auto-taps owed
/// a pre-spend echo choice. The enclosing activation's snapshot (`parent`)
/// still has that Mana component unpaid, so park it exactly as a replacement
/// pause would — but with only the events from before the sub-cost attempt,
/// because the echo settlement already claimed the attempt's own range. The
/// next priority boundary resumes the same component with the bonus in the
/// pool.
fn pause_mana_ability_cost_payment_for_echo_choice(
    state: &mut GameState,
    mut pending: PendingManaAbility,
    mut cursor: ManaAbilityCostCursor,
    unscanned_events: &[GameEvent],
) {
    promote_cost_move_resume_chain(&mut pending, cursor.parent.as_deref_mut());
    suspend_mana_ability_parent_chain(cursor.parent.as_deref_mut());
    cursor.current_action_deferred_start = cursor.deferred_cost_events.len();
    cursor
        .deferred_cost_events
        .extend_from_slice(unscanned_events);
    state.pending_cost_move_resume = Some(PendingCostMoveResume::ManaAbilityPayment {
        pending: Box::new(pending),
        cursor,
    });
}

/// CR 605.3b + CR 605.4a: auto-tap was pre-funding this prepared
/// activation's mana sub-cost when a triggered mana ability set off inside
/// that pre-fund paused (an order question for Overabundance's damage). Park
/// the activation at its cursor, exactly like a sub-cost echo pause: the
/// carrier's Parent resume continues it once that occurrence finishes. The
/// pre-fund's boundary already settled and claimed its own events, so no
/// unscanned event travels with the cursor.
pub(super) fn park_prepared_mana_ability_for_triggered_mana(
    state: &mut GameState,
    prepared: PreparedManaAbility,
) {
    let PreparedManaAbility {
        pending, cursor, ..
    } = prepared;
    pause_mana_ability_cost_payment_for_echo_choice(state, pending, cursor, &[]);
}

fn mana_ability_cursor_after_current_component(
    cursor: &ManaAbilityCostCursor,
) -> ManaAbilityCostCursor {
    let mut resumed = cursor.clone();
    resumed.remaining.remove(0);
    resumed
}

fn ensure_mana_ability_selection_cursor_consumed(
    pending: &PendingManaAbility,
    cursor: &ManaAbilityCostCursor,
) -> Result<(), EngineError> {
    if cursor.next_tapper != pending.chosen_tappers.as_ref().map_or(0, Vec::len) {
        return Err(EngineError::InvalidAction(
            "Too many creatures selected for mana ability cost".to_string(),
        ));
    }
    if cursor.next_exiled != pending.chosen_exiled.len() {
        return Err(EngineError::InvalidAction(
            "Too many cards selected for mana ability exile cost".to_string(),
        ));
    }
    if cursor.next_discard != pending.chosen_discards.len() {
        return Err(EngineError::InvalidAction(
            "Too many cards selected for mana ability cost".to_string(),
        ));
    }
    if cursor.next_sacrificed != pending.chosen_sacrificed_battlefield.len() {
        return Err(EngineError::InvalidAction(
            "Too many permanents selected for mana ability sacrifice cost".to_string(),
        ));
    }
    if cursor.next_counter_choice != pending.chosen_counter_counts.len() {
        return Err(EngineError::InvalidAction(
            "Too many counter-count choices announced for mana ability cost".to_string(),
        ));
    }
    Ok(())
}

/// CR 603.2 + CR 603.3b: Move one suspended child's frame-local trigger-event
/// ledger into its parent without replacing the parent's earlier events.
fn append_suspended_child_cost_events(
    parent: &mut ManaAbilityCostCursor,
    child: &mut ManaAbilityCostCursor,
    current: &[GameEvent],
) {
    parent
        .deferred_cost_events
        .extend(std::mem::take(&mut child.deferred_cost_events));
    parent.deferred_cost_events.extend_from_slice(current);
}

/// CR 107.3a + CR 601.2h: Advance the payment cursor past the component just
/// applied, so `ensure_mana_ability_selection_cursor_consumed` can confirm the
/// whole announced selection was consumed and nothing was left over.
///
fn advance_mana_ability_selection_cursor(
    cursor: &mut ManaAbilityCostCursor,
    cost: &AbilityCost,
    paid_discard_count: Option<usize>,
) -> Result<(), EngineError> {
    match cost {
        AbilityCost::TapCreatures { requirement, .. } => {
            cursor.next_tapper += requirement.fixed_count().ok_or_else(|| {
                EngineError::InvalidAction("Mana ability tap cost must have a bound count".into())
            })? as usize;
        }
        AbilityCost::Discard { self_scope, .. } if !self_scope.is_source_card() => {
            cursor.next_discard += paid_discard_count.expect(
                "mana ability discard count must be captured before moving the selected cards",
            );
        }
        AbilityCost::Sacrifice(cost) if !matches!(cost.target, TargetFilter::SelfRef) => {
            let count = cost.requirement.fixed_count().ok_or_else(|| {
                EngineError::InvalidAction(
                    "Unsupported sacrifice cost requirement for mana ability".to_string(),
                )
            })?;
            cursor.next_sacrificed += count as usize;
        }
        // CR 601.2b: a chosen-count self-RemoveCounter leaf consumes exactly
        // one entry from `chosen_counter_counts`, regardless of the amount
        // announced — unlike `next_discard`/`next_sacrificed`, which advance
        // by the paid quantity, this cursor advances by leaf count.
        AbilityCost::RemoveCounter {
            count,
            target: None,
            ..
        } if is_chosen_remove_counter_cost_count(*count) => {
            cursor.next_counter_choice += 1;
        }
        _ => {}
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn pay_selected_mana_ability_exile_cost(
    state: &mut GameState,
    pending: PendingManaAbility,
    cursor: &mut ManaAbilityCostCursor,
    count: u32,
    zone: Option<Zone>,
    filter: Option<&TargetFilter>,
    events: &mut Vec<GameEvent>,
    cost_event_start: usize,
) -> Result<ManaAbilityPaymentProgress, EngineError> {
    let effective_zone = exile_cost_effective_zone(zone, filter);
    if effective_zone == Zone::Library && filter.is_some() {
        return Err(EngineError::InvalidAction(
            "Unsupported filtered library exile cost for mana ability".to_string(),
        ));
    }
    if cursor.selected_exile_remaining.is_none() {
        let end = cursor.next_exiled + count as usize;
        let selected = pending
            .chosen_exiled
            .get(cursor.next_exiled..end)
            .ok_or_else(|| {
                EngineError::InvalidAction(
                    "Missing exiled card selection for mana ability".to_string(),
                )
            })?;
        if contains_duplicate_object_id(selected) {
            return Err(EngineError::InvalidAction(
                "Cannot exile the same card more than once for a mana ability cost".to_string(),
            ));
        }
        let legal = eligible_exile_cost_objects(
            state,
            pending.player,
            pending.source_id,
            activated_ability_granting_object(state, pending.source_id, pending.ability_index),
            effective_zone,
            filter,
            count,
        );
        if effective_zone == Zone::Library {
            if selected != legal {
                return Err(EngineError::ActionNotAllowed(
                    "Selected cards are no longer on top of your library".to_string(),
                ));
            }
        } else if selected.iter().any(|object_id| {
            deferred_spell_object_reserved(state, *object_id) || !legal.contains(object_id)
        }) {
            return Err(EngineError::ActionNotAllowed(
                "Selected card does not match the exile cost".to_string(),
            ));
        }
        cursor.next_exiled = end;
        cursor.selected_exile_remaining = Some(selected.to_vec());
    }

    crate::game::layers::flush_remote_ability_recipients_before_zone_exit(
        state,
        cursor
            .selected_exile_remaining
            .iter()
            .flat_map(|remaining| remaining.iter().copied()),
    );
    while let Some(object_id) = cursor
        .selected_exile_remaining
        .as_ref()
        .and_then(|remaining| remaining.first())
        .copied()
    {
        if object_id == pending.source_id {
            return Err(EngineError::ActionNotAllowed(
                "Source cannot satisfy its own exile cost".to_string(),
            ));
        }
        cursor
            .selected_exile_remaining
            .as_mut()
            .expect("selected exile cursor was checked above")
            .remove(0);
        match zone_pipeline::move_object_with_prepared_exit_layers(
            state,
            ZoneMoveRequest::cost(object_id, Zone::Exile, pending.source_id),
            events,
        ) {
            ZoneMoveResult::Done => {}
            ZoneMoveResult::NeedsChoice(choice_player) => {
                pause_mana_ability_cost_payment(
                    state,
                    Some(choice_player),
                    pending,
                    cursor.clone(),
                    events,
                    cost_event_start,
                );
                return Ok(ManaAbilityPaymentProgress::Paused);
            }
            ZoneMoveResult::NeedsAuraAttachmentChoice => {
                unreachable!("a cost move to Exile cannot require Aura attachment")
            }
        }
    }
    cursor.selected_exile_remaining = None;
    Ok(ManaAbilityPaymentProgress::Complete)
}

/// CR 601.2h + CR 605.3b + CR 616.1: Pay a selected sacrifice component from
/// the mana-ability cursor. The selected list is consumed before proposing each
/// sacrifice, so a replacement-choice resume cannot re-sacrifice the object
/// whose move the replacement action just settled.
#[allow(clippy::too_many_arguments)]
fn pay_selected_mana_ability_sacrifice_cost(
    state: &mut GameState,
    pending: PendingManaAbility,
    cursor: &mut ManaAbilityCostCursor,
    count: u32,
    filter: &TargetFilter,
    events: &mut Vec<GameEvent>,
    cost_event_start: usize,
) -> Result<ManaAbilityPaymentProgress, EngineError> {
    if cursor.selected_sacrifice_remaining.is_none() {
        let end = cursor.next_sacrificed + count as usize;
        let selected = pending
            .chosen_sacrificed_battlefield
            .get(cursor.next_sacrificed..end)
            .ok_or_else(|| {
                EngineError::InvalidAction(
                    "Missing sacrificed permanent selection for mana ability".to_string(),
                )
            })?;
        if contains_duplicate_object_id(selected) {
            return Err(EngineError::InvalidAction(
                "Cannot sacrifice the same permanent more than once for a mana ability cost"
                    .to_string(),
            ));
        }
        cursor.next_sacrificed = end;
        cursor.selected_sacrifice_remaining = Some(selected.to_vec());
    }

    while let Some(object_id) = cursor
        .selected_sacrifice_remaining
        .as_ref()
        .and_then(|remaining| remaining.first())
        .copied()
    {
        cursor
            .selected_sacrifice_remaining
            .as_mut()
            .expect("selected sacrifice cursor was checked above")
            .remove(0);
        match sacrifice_selected_permanent_for_mana_cost(
            state,
            pending.source_id,
            pending.player,
            object_id,
            filter,
            activated_ability_granting_object(state, pending.source_id, pending.ability_index),
            events,
        )? {
            sacrifice::SacrificeOutcome::Complete => {}
            // CR 118.3: a mid-payment bar fails the cost instead of recording
            // an unsacrificed permanent as paid.
            sacrifice::SacrificeOutcome::Prohibited => {
                return Err(EngineError::ActionNotAllowed(
                    "Cannot sacrifice this permanent as a cost".to_string(),
                ));
            }
            sacrifice::SacrificeOutcome::NeedsReplacementChoice(choice_player) => {
                pause_mana_ability_cost_payment(
                    state,
                    Some(choice_player),
                    pending,
                    cursor.clone(),
                    events,
                    cost_event_start,
                );
                return Ok(ManaAbilityPaymentProgress::Paused);
            }
        }
    }
    cursor.selected_sacrifice_remaining = None;
    Ok(ManaAbilityPaymentProgress::Complete)
}

fn pay_mana_ability_cost_component(
    state: &mut GameState,
    pending: PendingManaAbility,
    cursor: &mut ManaAbilityCostCursor,
    cost: &AbilityCost,
    enclosing_cost: Option<&AbilityCost>,
    events: &mut Vec<GameEvent>,
    cost_event_start: usize,
) -> Result<ManaAbilityPaymentProgress, EngineError> {
    match cost {
        AbilityCost::Exile {
            filter: Some(TargetFilter::SelfRef),
            zone,
            count: 1,
        } => {
            refuse_deferred_spell_object(state, pending.source_id, "This source")?;
            let required_zone = zone.unwrap_or(Zone::Battlefield);
            let source = state.objects.get(&pending.source_id).ok_or_else(|| {
                EngineError::InvalidAction("Source object not found for exile cost".to_string())
            })?;
            if source.zone != required_zone {
                return Err(EngineError::ActionNotAllowed(format!(
                    "Cannot exile from {:?}: source is not in that zone",
                    required_zone
                )));
            }
            match zone_pipeline::move_object(
                state,
                ZoneMoveRequest::cost(pending.source_id, Zone::Exile, pending.source_id),
                events,
            ) {
                ZoneMoveResult::Done => Ok(ManaAbilityPaymentProgress::Complete),
                ZoneMoveResult::NeedsChoice(choice_player) => {
                    pause_mana_ability_cost_payment(
                        state,
                        Some(choice_player),
                        pending,
                        mana_ability_cursor_after_current_component(cursor),
                        events,
                        cost_event_start,
                    );
                    Ok(ManaAbilityPaymentProgress::Paused)
                }
                ZoneMoveResult::NeedsAuraAttachmentChoice => {
                    unreachable!("a cost move to Exile cannot require Aura attachment")
                }
            }
        }
        AbilityCost::Exile {
            count,
            zone,
            filter,
        } if !matches!(filter, Some(TargetFilter::SelfRef)) => {
            pay_selected_mana_ability_exile_cost(
                state,
                pending,
                cursor,
                *count,
                *zone,
                filter.as_ref(),
                events,
                cost_event_start,
            )
        }
        AbilityCost::Sacrifice(cost)
            if matches!(cost.target, TargetFilter::SelfRef)
                && cost.requirement == crate::types::ability::SacrificeRequirement::count(1) =>
        {
            refuse_deferred_spell_object(state, pending.source_id, "This source")?;
            // CR 118.3: the general bar was evaluated by
            // object_cant_be_sacrificed_by; only the CantPayCost half runs here.
            if super::static_abilities::player_cant_pay_sacrifice_cost(
                state,
                pending.player,
                pending.source_id,
            ) || super::static_abilities::object_cant_be_sacrificed_by(
                state,
                pending.player,
                pending.source_id,
            ) {
                return Err(EngineError::ActionNotAllowed(
                    "Cannot sacrifice this permanent as a cost".to_string(),
                ));
            }
            match sacrifice::sacrifice_permanent(state, pending.source_id, pending.player, events)?
            {
                sacrifice::SacrificeOutcome::Complete => Ok(ManaAbilityPaymentProgress::Complete),
                // CR 118.3: a mid-payment bar fails the cost, mirroring the
                // pre-check above.
                sacrifice::SacrificeOutcome::Prohibited => Err(EngineError::ActionNotAllowed(
                    "Cannot sacrifice this permanent as a cost".to_string(),
                )),
                sacrifice::SacrificeOutcome::NeedsReplacementChoice(choice_player) => {
                    pause_mana_ability_cost_payment(
                        state,
                        Some(choice_player),
                        pending,
                        mana_ability_cursor_after_current_component(cursor),
                        events,
                        cost_event_start,
                    );
                    Ok(ManaAbilityPaymentProgress::Paused)
                }
            }
        }
        AbilityCost::Sacrifice(cost)
            if !matches!(cost.target, TargetFilter::SelfRef)
                && cost.requirement.fixed_count().is_some() =>
        {
            let count = cost.requirement.fixed_count().expect("guarded above");
            pay_selected_mana_ability_sacrifice_cost(
                state,
                pending,
                cursor,
                count,
                &cost.target,
                events,
                cost_event_start,
            )
        }
        cost if is_self_contained_mana_subcost(cost) => {
            // CR 602.2b + CR 605.3b: a fixed- or ALL-count self counter leg
            // (Pentad Prism) credits this activation's own cursor ledger.
            match super::costs::pay_ability_cost_for_activation(
                state,
                pending.player,
                pending.source_id,
                cost,
                pending.ability_index,
                &mut cursor.cost_removed_counters,
                events,
            )? {
                super::costs::PaymentOutcome::Paid => Ok(ManaAbilityPaymentProgress::Complete),
                super::costs::PaymentOutcome::Paused { .. } => {
                    // CR 118.11 + CR 616.1: the replacement pipeline delivers this
                    // removal; the cursor settles it by measurement on resume.
                    // The payer parked it with no attached payment and a
                    // `FinishPending` tail, neither of which the cursor needs.
                    let counter_removal = match state.pending_cost_move_resume.take() {
                        Some(PendingCostMoveResume::Cast { .. }) => None,
                        Some(PendingCostMoveResume::CounterCostRemovalPayment {
                            pending: None,
                            removal,
                            ..
                        }) => Some(removal),
                        _ => unreachable!(
                            "a paused delegated mana-ability cost must retain the activation cost move or its deferred counter removal"
                        ),
                    };
                    let pre_delivery_choice_player = state
                        .pending_replacement
                        .is_some()
                        .then(|| state.waiting_for.acting_player())
                        .flatten();
                    let mut resumed = mana_ability_cursor_after_current_component(cursor);
                    resumed.counter_removal = counter_removal;
                    pause_mana_ability_cost_payment(
                        state,
                        pre_delivery_choice_player,
                        pending,
                        resumed,
                        events,
                        cost_event_start,
                    );
                    Ok(ManaAbilityPaymentProgress::Paused)
                }
                super::costs::PaymentOutcome::Failed { reason } => {
                    Err(EngineError::ActionNotAllowed(reason.reason))
                }
            }
        }
        cost => {
            // CR 601.2h: A dynamic discard cost is measured before its cards
            // leave the hand, so retain that paid count for the cursor.
            let paid_discard_count = match cost {
                AbilityCost::Discard {
                    count, self_scope, ..
                } if !self_scope.is_source_card() => Some(
                    super::quantity::resolve_quantity(
                        state,
                        count,
                        pending.player,
                        pending.source_id,
                    )
                    .max(0) as usize,
                ),
                _ => None,
            };
            let excluded_sources = cursor.excluded_sources.iter().copied().collect();
            let mut tappers = pending
                .chosen_tappers
                .iter()
                .flatten()
                .copied()
                .skip(cursor.next_tapper);
            let mut discards = pending
                .chosen_discards
                .iter()
                .copied()
                .skip(cursor.next_discard);
            let mut sacrificed = pending
                .chosen_sacrificed_battlefield
                .iter()
                .copied()
                .skip(cursor.next_sacrificed);
            // CR 605.3b + CR 605.3c: A nested source that pauses while
            // funding this Mana component must retain this exact parent cursor.
            // The child's frame-local deferred ledger starts empty; ancestor
            // events stay opaque in this parent snapshot until upward handoff.
            let parent_cursor = cursor.clone();
            let parent = ManaAbilityCostParent {
                pending: Box::new(pending.clone()),
                cursor: Box::new(parent_cursor),
                lifecycle: ManaAbilityCostParentLifecycle::Synchronous,
                // CR 603.2 + CR 603.3b: Record where this parent frame's own
                // unscanned events begin so each nested child entry can prepare
                // a snapshot carrying that prefix plus any earlier synchronous
                // sibling. The live cursor and its `cost_event_start` are not
                // modified.
                current_action_event_start: cost_event_start,
            };
            // CR 601.2b: index into `chosen_counter_counts` by this cursor's
            // own `next_counter_choice`, not a single blanket scalar — a
            // composite cost may carry more than one chosen-count
            // `RemoveCounter` leaf (see `next_unchosen_remove_counter_leaf`),
            // each needing its own independently-announced value.
            let chosen_counter_count = pending
                .chosen_counter_counts
                .get(cursor.next_counter_choice)
                .copied();
            let prior_waiting_for = state.waiting_for.clone();
            let component_event_start = events.len();
            let component_progress = match pay_mana_ability_cost_with_choices(
                state,
                pending.source_id,
                pending.player,
                pending.ability_index,
                &Some(cost.clone()),
                enclosing_cost,
                events,
                &mut tappers,
                &mut discards,
                &mut sacrificed,
                pending.chosen_mana_payment.as_deref(),
                &pending.pinned_pool_units,
                chosen_counter_count,
                &mut cursor.cost_removed_counters,
                pending.chosen_x,
                &excluded_sources,
                cursor.sub_cost_demand.as_ref(),
                Some(&parent),
            ) {
                Ok(progress) => progress,
                // CR 605.3b + CR 605.3c + CR 616.1: A nested mana source
                // paused on a replacement-aware cost. Its serialized cursor
                // owns this exact parent; do not turn that valid suspension
                // into a failed parent mana payment.
                Err(_) if super::casting::mana_ability_cost_payment_is_paused(state) => {
                    return Ok(ManaAbilityPaymentProgress::Paused)
                }
                // CR 605.4a + CR 608.2d: The sub-cost's own auto-taps owed a
                // pre-spend echo choice. The settlement already claimed every
                // event this attempt produced, so only the earlier still-unscanned
                // prefix travels with the parked cursor; its next component is
                // still this unpaid Mana cost, which the next priority boundary
                // retries with the bonus in the pool.
                Err(_) if state.pending_triggered_mana_resume.is_some() => {
                    pause_mana_ability_cost_payment_for_echo_choice(
                        state,
                        *parent.pending,
                        *parent.cursor,
                        &events[cost_event_start..component_event_start],
                    );
                    return Ok(ManaAbilityPaymentProgress::Paused);
                }
                Err(error) => return Err(error),
            };
            advance_mana_ability_selection_cursor(cursor, cost, paid_discard_count)?;
            let handed_to_replacement = match &component_progress {
                ManaAbilityCostComponentProgress::Complete => None,
                ManaAbilityCostComponentProgress::HandedToReplacement {
                    remaining_life_payments,
                    counter_removal,
                    choice_player,
                } => {
                    cursor
                        .remaining_life_payments
                        .clone_from(remaining_life_payments);
                    cursor.counter_removal.clone_from(counter_removal);
                    Some(*choice_player)
                }
            };
            // CR 614.6: The cost itself may be paid while a replacement's
            // interactive substitute remains unresolved. Advance the cursor
            // exactly once, then park the mana ability until that substitute
            // terminally leaves the resolution stack.
            if let Some(choice_player) = handed_to_replacement {
                // CR 118.3b + CR 616.1: the replacement pipeline now delivers
                // this component, so resuming must not pay it again.
                pause_mana_ability_cost_payment(
                    state,
                    choice_player,
                    pending,
                    mana_ability_cursor_after_current_component(cursor),
                    events,
                    cost_event_start,
                );
                return Ok(ManaAbilityPaymentProgress::Paused);
            }
            if state.waiting_for != prior_waiting_for {
                pause_mana_ability_cost_payment(
                    state,
                    None,
                    pending,
                    cursor.clone(),
                    events,
                    cost_event_start,
                );
                return Ok(ManaAbilityPaymentProgress::Paused);
            }
            Ok(ManaAbilityPaymentProgress::Complete)
        }
    }
}

/// CR 106.3 + CR 605.4a: publish only the completed producer's choices at its
/// own immediate-trigger boundary. Cost payment and production subchains must
/// never consume another, still-unproduced activation's selected Aura tail.
///
/// CR 608.2d: each selection is keyed by the source this activation tapped.
/// The inline pass consumes the ones it uses; a selection for an occurrence
/// it leaves (a mixed chain, Overabundance's damage) stays for the owner that
/// settles this activation's events, beside the enclosing entries, which are
/// keyed by other taps.
fn settle_selected_tap_mana_triggers(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    start: usize,
    tapped_source: ObjectId,
    selected: &[TapsForManaSelection],
) {
    let enclosing = std::mem::take(&mut state.pending_taps_for_mana_overrides);
    state
        .pending_taps_for_mana_overrides
        .extend(selected.iter().map(|selection| {
            (
                TapsForManaOccurrence {
                    definition: crate::types::ability::TriggerDefinitionRef {
                        source: selection.source,
                        occurrence: selection.occurrence.clone(),
                    },
                    tapped_source,
                },
                selection.production_override.clone(),
            )
        }));
    super::triggers::resolve_tap_mana_triggers_inline(state, events, start);
    state.pending_taps_for_mana_overrides.extend(enclosing);
}

fn finish_mana_ability_cost_payment(
    state: &mut GameState,
    mut pending: PendingManaAbility,
    mut cursor: ManaAbilityCostCursor,
    events: &mut Vec<GameEvent>,
    cost_event_start: usize,
) -> Result<WaitingFor, EngineError> {
    let resolves_automatically = matches!(
        cursor.resolution_mode,
        ManaAbilityCostResolutionMode::AutoResolved
    );
    let is_ultimate_root = cursor.parent.is_none();
    let settles_completed_frame = settles_completed_mana_frame(&pending, &cursor);
    if matches!(
        cursor.parent.as_deref(),
        Some(ManaAbilityCostParent {
            lifecycle: ManaAbilityCostParentLifecycle::Synchronous,
            ..
        })
    ) {
        debug_assert!(
            cursor.deferred_cost_events.is_empty(),
            "a synchronous mana child cannot own deferred ancestor events"
        );
    }
    // CR 608.2h + CR 613.5: paying the cost may have changed tapped status
    // (for example Benthic Explorers untapping the selected land). Flush any
    // guarded tapped-state layer invalidation before prompt sizing or
    // production reads the current board.
    super::layers::flush_layers(state);
    let ability_def = mana_ability_definition(state, &pending)?;
    // CR 602.2b + CR 605.3b: every cost leg is paid, so the cursor's ledger is
    // this activation's final removed-counter count. It rides `pending` across
    // the colour prompt to production.
    pending.cost_removed_counters = cursor.cost_removed_counters;
    // CR 602.2b + CR 601.2i + CR 605.3: every cost is paid, so the mana ability
    // has become activated. Publish it here — before the colour prompt and
    // before production — for every resolution mode (manual, auto-tap, nested
    // sub-cost), and observe its triggers at this boundary (CR 603.10): the
    // ability's own resolution may yet sacrifice or change its source.
    // CR 605.1a: classified from the bound definition like every activation.
    // This path is the mana-ability path, but an ability that fails a CR 605.1a
    // criterion (Millikin's library-moving cost) can still be driven through
    // it; it is then an ordinary activation, and "that isn't a mana ability"
    // triggers must see it as one.
    // CR 605.3b: it resolves immediately after activation, so the publication
    // precedes the inline preamble below; a preamble paused on a replacement
    // choice resumes past this boundary (`Published`) and never re-emits.
    if cursor.activation == ManaAbilityActivationStage::Unpublished {
        let activation_kind = ActivatedAbilityKind::of_definition(&ability_def);
        // CR 605.3 + CR 602.1a: the activation cost of the definition bound when this
        // activation began, before any cost; never `mana_ability_definition`'s
        // post-payment live fallback (a pending without its snapshot is `Unknown`).
        let activation_cost = BoundActivationCost::of_definition(pending.ability_snapshot.as_ref());
        // CR 401.5: synchronous auto-taps and cursor children are part of
        // their caller's cost procedure. A manual child can also have a
        // parked parent in its resume, even on the very same source.
        if !resolves_automatically && is_ultimate_root {
            retire_mana_activation_look(state, pending.player, pending.source_id, &pending.resume);
        }
        let activation_event = super::casting_targets::emit_ability_activated(
            state,
            pending.player,
            pending.source_id,
            activation_kind,
            activation_cost,
            None,
            ability_def.activation_zone.unwrap_or(Zone::Battlefield),
            events,
        );
        super::triggers::collect_activation_event_at_boundary(state, events, activation_event)
            .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
        cursor.activation = ManaAbilityActivationStage::Published;
    }
    if chosen_player_mana_production(&ability_def).is_some() {
        debug_assert!(!resolves_automatically && !has_suspended_mana_parent(&cursor));
        // A new tap for a recipient choice cannot inherit an undo from an
        // earlier activation of this source.
        if mana_sources::has_tap_component(&ability_def.cost) {
            mana_sources::revoke_undoable_mana_tap(state, pending.player, pending.source_id);
        }
        // CR 608.2d + CR 605.3b: Keep the choice on the paid activation, even
        // when that activation interrupted payment for another spell or ability.
        // CR 400.7 + CR 608.2h: If paying the cost moved the announced source,
        // use that incarnation's exit snapshot for the prompt.
        let source_context = state
            .objects
            .get(&pending.source_id)
            .filter(|object| {
                pending
                    .announced_source_incarnation
                    .is_none_or(|incarnation| object.incarnation == incarnation)
            })
            .map(|object| super::triggers::trigger_source_context_for_latch(state, object))
            .or_else(|| {
                let incarnation = pending.announced_source_incarnation?;
                state
                    .zone_changes_this_turn
                    .iter()
                    .rev()
                    .filter_map(|record| record.trigger_source_context())
                    .find(|context| {
                        let reference = context.identity.reference;
                        reference.object_id == pending.source_id
                            && reference.incarnation == incarnation
                    })
                    .cloned()
            })
            .ok_or_else(|| EngineError::InvalidAction("Missing mana ability source".into()))?;
        let options = super::effects::choose::compute_options(
            state,
            &ChoiceType::player(),
            pending.player,
            pending.source_id,
            None,
            pending.announced_source_incarnation,
            &[],
        );
        let choice = ManaRecipientChoiceResume {
            pending,
            options,
            source_context,
        };
        if settles_completed_frame {
            // CR 603.2 + CR 603.3: Capture the paid costs now and leave
            // their ordinary triggers queued through the recipient choice.
            if let Some(pause) = collect_completed_mana_frame_events(
                state,
                cursor.deferred_cost_events,
                events,
                cost_event_start,
                ManaTriggerFixedPointResume::RecipientChoice(Box::new(choice.clone())),
            ) {
                return Ok(pause);
            }
        }
        return Ok(choice.into_prompt());
    }
    // CR 605.3b + CR 608.2c: a mana ability whose production follows other
    // instructions (Empowered Autogenerator's counter) performs them now, in
    // written order, once its costs are paid — before the colour prompt and
    // production read the state they change.
    if crate::types::ability::inline_mana_preamble(&ability_def).is_some() {
        with_bound_mana_activation(
            state,
            pending.source_id,
            pending.player,
            &ability_def,
            pending.chosen_x,
            pending.cost_paid_object.clone(),
            pending.announced_source_incarnation,
            pending.cost_removed_counters,
            |state, resolved| resolve_inline_mana_preamble(state, resolved, events),
        );
        // CR 616.1 + CR 608.2c: an instruction of the chain paused on a
        // replacement choice (competing counter replacements). Park the
        // activation exactly like a paused cost payment — its snapshot narrowed
        // to the part still owed, the mana production — so, once the choice
        // settles, the same typed resume continues it exactly once through the
        // colour prompt, production and the payment it interrupted.
        if state.pending_replacement.is_some() {
            pending.ability_snapshot = Some(ability_from_mana_production(&ability_def));
            pause_mana_ability_cost_payment(state, None, pending, cursor, events, cost_event_start);
            return Ok(state.waiting_for.clone());
        }
    }
    if !resolves_automatically && pending.color_override.is_none() {
        // CR 605.3b + CR 608.2d: the colour choice this ability offers is sized
        // and gated by this activation's own paid count, under the same binding
        // its production uses; the outer "this way" amount is restored before
        // the prompt is returned.
        let source_id = pending.source_id;
        let prompt = with_bound_mana_activation(
            state,
            source_id,
            pending.player,
            &ability_def,
            pending.chosen_x,
            pending.cost_paid_object.clone(),
            pending.announced_source_incarnation,
            pending.cost_removed_counters,
            |state, resolved_for_prompt| {
                // The production node — the root for a plain mana ability, a
                // later link when instructions precede the mana.
                let production =
                    find_mana_effect(resolved_for_prompt).unwrap_or(resolved_for_prompt);
                mana_choice_prompt(
                    &production.effect,
                    state,
                    source_id,
                    Some(production),
                    Some(production),
                )
            },
        );
        if let Some(choice) = prompt {
            if matches!(choice, ManaChoicePrompt::SingleColor { .. })
                && cost_resolves_without_choice(&ability_def.cost)
                && crate::types::ability::inline_mana_preamble(&ability_def).is_none()
            {
                pending.batch_siblings =
                    batch_eligible_siblings(state, pending.player, pending.source_id, &ability_def);
            }
            let choice_player = pending.player;
            let context = ManaChoiceContext::ManaAbility(Box::new(pending));
            let resume = WaitingFor::ChooseManaColor {
                player: choice_player,
                choice: choice.clone(),
                context: context.clone(),
            };
            if settles_completed_frame {
                // CR 603.2 + CR 603.3 + CR 605.3b: Observe the paid
                // costs in this action's event buffer. Their ordinary
                // triggers stay deferred across the production choice.
                debug_assert!(cursor.parent.is_none());
                if let Some(pause) = collect_completed_mana_frame_events(
                    state,
                    cursor.deferred_cost_events,
                    events,
                    cost_event_start,
                    ManaTriggerFixedPointResume::ColorChoice(Box::new(ManaColorChoiceResume {
                        player: choice_player,
                        choice,
                        context,
                    })),
                ) {
                    return Ok(pause);
                }
            }
            return Ok(resume);
        }
    }

    let mut enclosing_reveal_chain = None;
    // CR 605.3b + CR 107.1c + CR 701.20a: a mana ability that reveals "any
    // number of [filter] cards in your hand" (Metalworker) asks for that
    // selection while it resolves; production resumes from the choice.
    if let Effect::RevealHand {
        card_filter,
        cardinality: cardinality @ ObjectSelectionCardinality::AnyNumber,
        ..
    } = &*ability_def.effect
    {
        // The filter is evaluated from the activated ability's source, as
        // the resolver evaluates it from the resolving ability.
        // CR 601.2a: a spell mid-cast is not a card in hand (shared exclusion).
        let eligible = super::mana_sources::reveal_eligible_hand_cards(
            state,
            pending.source_id,
            pending.player,
            card_filter,
            super::mana_sources::spell_being_cast(state, pending.player),
        );
        // CR 400.2: hand size is public but which cards are eligible is not,
        // so the prompt's existence must not depend on eligibility — any
        // non-empty hand gets the prompt (with only the empty selection legal
        // when nothing matches). Only an empty hand skips it.
        // The synchronous auto-resolver (`AutoResolved`) has no prompt to
        // surface — its caller restores its own `waiting_for` — so it takes
        // the always-legal CR 107.1c choice of zero cards rather than
        // parking a selection nobody would answer.
        let hand_is_empty = state.players[pending.player.0 as usize].hand.is_empty();
        if !hand_is_empty && !resolves_automatically {
            let resume = WaitingFor::RevealChoice {
                player: pending.player,
                cards: eligible,
                filter: card_filter.clone(),
                optional: false,
                decline_runs_continuation: false,
                cardinality: *cardinality,
                purpose: crate::types::game_state::RevealChoicePurpose::SelectCardsToReveal,
                pending_mana_ability: Some(Box::new(pending.clone())),
            };
            if settles_completed_frame {
                debug_assert!(cursor.parent.is_none());
                if let Some(pause) = collect_completed_mana_frame_events(
                    state,
                    cursor.deferred_cost_events,
                    events,
                    cost_event_start,
                    ManaTriggerFixedPointResume::Root {
                        player: pending.player,
                        resume: Box::new(pending.resume.clone()),
                    },
                ) {
                    return Ok(pause);
                }
                if let Some(order_wf) =
                    super::triggers::preserve_order_triggers_resume(state, resume.clone())
                {
                    return Ok(order_wf);
                }
            }
            return Ok(resume);
        } else {
            // CR 107.1c: zero cards revealed. Publish this activation's own
            // empty set outside any enclosing chain so production counts
            // it — not an earlier activation's set — and restore the
            // enclosing chain once production has read it.
            enclosing_reveal_chain = Some(state.chain_tracked_set_id.take());
            super::effects::publish_tracked_set(state, Vec::new());
        }
    }

    let production_events_start = events.len();
    let waiting_tail = produce_mana_from_ability(
        state,
        pending.source_id,
        pending.player,
        &ability_def,
        events,
        pending.color_override.clone(),
        pending.chosen_x,
        pending.cost_paid_object.clone(),
        pending.announced_source_incarnation,
        pending.cost_removed_counters,
        cursor.resolution_mode,
    );
    if let Some(enclosing_chain) = enclosing_reveal_chain {
        state.chain_tracked_set_id = enclosing_chain;
    }
    if let Some(tail) = waiting_tail {
        let node = state.active_rules_execution_node;
        return Ok(pause_produced_mana_ability(
            state,
            pending,
            cursor,
            tail,
            node,
            events,
            cost_event_start,
        ));
    }
    finish_produced_mana_ability(
        state,
        pending,
        cursor,
        ProducedManaEvents::Live {
            start: production_events_start,
        },
        events,
        cost_event_start,
    )
}

/// Where the tap and mana events of an activation that is being finished are.
#[derive(Clone, Copy)]
enum ProducedManaEvents {
    /// Produced in this action: in the live event vector from `start` on.
    Live { start: usize },
    /// Produced in an earlier action: in the parked cursor's ledger.
    Ledger,
}

/// CR 605.3b + CR 605.4a: whether completing this frame settles its own events.
///
/// An `AutoResolved` frame still resuming to
/// `Priority` completes on its auto-tap caller's stack, and that caller
/// settles its events (the loop's activation boundary) and restores its own
/// `waiting_for`; with an empty durable ledger it performs no collection
/// here. A parked frame's `resume` was promoted to the outer root, its
/// caller's frame is gone, and it settles like any completed root before
/// resuming into that root. A frame that already owns replacement-paused
/// events settles here too.
fn settles_completed_mana_frame(
    pending: &PendingManaAbility,
    cursor: &ManaAbilityCostCursor,
) -> bool {
    let has_deferred_cost_events = !cursor.deferred_cost_events.is_empty();
    let resolves_automatically = matches!(
        cursor.resolution_mode,
        ManaAbilityCostResolutionMode::AutoResolved
    );
    let parked_under_outer_root = !matches!(pending.resume, ManaAbilityResume::Priority);
    cursor.parent.is_none()
        && (has_deferred_cost_events || !resolves_automatically || parked_under_outer_root)
}

fn has_suspended_mana_parent(cursor: &ManaAbilityCostCursor) -> bool {
    matches!(
        cursor.parent.as_deref(),
        Some(ManaAbilityCostParent {
            lifecycle: ManaAbilityCostParentLifecycle::Suspended,
            ..
        })
    )
}

/// CR 605.3b + CR 605.4a + CR 608.2c: finish a mana ability whose mana was added and
/// whose later instructions have all been followed: count the activation, resolve what
/// the tap triggered at once, hand over its events, and go on where it was used.
///
/// The one end of an activation, whether its later instructions ran in the same action
/// or waited for a player and the parked root was resumed.
fn finish_produced_mana_ability(
    state: &mut GameState,
    pending: PendingManaAbility,
    mut cursor: ManaAbilityCostCursor,
    produced: ProducedManaEvents,
    events: &mut Vec<GameEvent>,
    cost_event_start: usize,
) -> Result<WaitingFor, EngineError> {
    let resolves_automatically = matches!(
        cursor.resolution_mode,
        ManaAbilityCostResolutionMode::AutoResolved
    );
    let is_ultimate_root = cursor.parent.is_none();
    let settles_completed_frame = settles_completed_mana_frame(&pending, &cursor);
    let parent = has_suspended_mana_parent(&cursor)
        .then(|| cursor.parent.take())
        .flatten();
    if !resolves_automatically {
        complete_mana_ability_activation(
            state,
            pending.source_id,
            pending.ability_index,
            pending.announced_usage_key.clone(),
            pending.player,
            events,
        );
    }
    // CR 605.4a: A triggered mana ability resolves immediately after the mana
    // ability that triggered it, before the enclosing payment path collects
    // ordinary triggers or resumes its payment prompt.
    match produced {
        ProducedManaEvents::Live { start } => settle_selected_tap_mana_triggers(
            state,
            events,
            start,
            pending.source_id,
            &pending.selected_taps_for_mana,
        ),
        ProducedManaEvents::Ledger => {
            // What the triggered mana abilities do happens now, so their own events
            // belong to this action and not to the saved ledger.
            let ledger_len = cursor.deferred_cost_events.len();
            settle_selected_tap_mana_triggers(
                state,
                &mut cursor.deferred_cost_events,
                0,
                pending.source_id,
                &pending.selected_taps_for_mana,
            );
            events.extend(cursor.deferred_cost_events.drain(ledger_len..));
        }
    }
    if let Some(parent) = parent {
        let mut parent_cursor = *parent.cursor;
        // CR 603.2 + CR 603.3b: Move the suspended child's frame-local batch
        // upward without replacing the ancestor's earlier ledger. Append the
        // child's current action exactly once before retrying the parent's
        // still-unpaid Mana component.
        append_suspended_child_cost_events(
            &mut parent_cursor,
            &mut cursor,
            &events[cost_event_start..],
        );
        let parent_event_start = events.len();
        return continue_mana_ability_cost_payment(
            state,
            *parent.pending,
            parent_cursor,
            events,
            parent_event_start,
        );
    }
    // CR 603.2 + CR 603.3b + CR 605.3b + CR 605.4a: EVERY completed root mana
    // frame settles through the one typed seam, whether or not its durable
    // ledger holds replacement-paused events and whatever it resumes to — and it
    // settles **before** `resume_mana_ability_root`, not after.
    //
    // Baseline had two bypasses here. The durable-ledger branch called the
    // typed seam; a `ManaPayment`/`UnlessPayment` resume with an empty ledger
    // called `process_triggers` directly (because the post-action pipeline is
    // guarded by `waiting_for == Priority` and would otherwise drop every
    // already-paid cost observer — Scavenger's Talent, Korvold, Mayhem Devil,
    // ...; #5963); and a `Priority` resume with an empty ledger fell through to
    // the pipeline's own generic scan. The first bypass could dispatch an
    // ordinary cost observer separately from this frame's synthetic reflexive;
    // the second could let the pipeline rediscover events the frame already
    // owns. The typed seam closes both: it journals every live occurrence it
    // claims into `consumed_before_priority_trigger_events`, so the pipeline's
    // scan is narrowed by the journal rather than by excluding the `Priority`
    // resume, and nothing double-fires (e.g. Kilo's becomes-tapped proliferate
    // under a standalone Relic activation).
    //
    // Settlement-before-resume is what makes CR 605.4a hold at a durable-ledger
    // root: this frame's accepted triggered mana must be spendable BY the thing
    // it resumes into (the automatic payment finalizer, the unless-payment
    // poll, the pay-to-end permission), exactly as it already is at the colour
    // and `TapLandForMana` roots. It is also the only ordering at which
    // `pending.resume` still exists, so the frame can name its own root in
    // `ManaTriggerFixedPointResume::Root` for an accepted pause instead of the
    // `Parent` variant, which is factually wrong for a parentless root.
    if settles_completed_frame {
        debug_assert!(cursor.parent.is_none());
        if let Some(pause) = settle_mana_ability_cost_events(
            state,
            std::mem::take(&mut cursor.deferred_cost_events),
            events,
            cost_event_start,
            ManaTriggerFixedPointResume::Root {
                player: pending.player,
                resume: Box::new(pending.resume.clone()),
            },
        ) {
            return Ok(pause);
        }
    }

    let resume = resume_mana_ability_root(state, pending.player, pending.resume, events)?;
    if super::casting::mana_ability_cost_payment_is_paused(state) {
        debug_assert!(is_ultimate_root);
        // A settled frame has nothing left to hand upward: its ledger was taken
        // and its live occurrences are already journaled, so re-deferring them
        // into the next root would let that root's durable segment — which the
        // journal does NOT filter — collect them a second time.
        if !settles_completed_frame {
            defer_cost_events_into_active_mana_root(
                state,
                cursor.deferred_cost_events,
                &events[cost_event_start..],
            );
        }
        return Ok(resume);
    }

    if settles_completed_frame {
        return Ok(
            super::triggers::preserve_order_triggers_resume(state, resume.clone())
                .unwrap_or(resume),
        );
    }

    Ok(resume)
}

/// CR 603.2 + CR 603.3b + CR 605.4a: The typed mana-cost root is the single
/// settlement authority for every event emitted before and after a replacement
/// pause. Deferred events were never scanned by their initiating action; current
/// events are scanned here even when the nominal resume is Priority.
fn settle_mana_ability_cost_events(
    state: &mut GameState,
    deferred: Vec<GameEvent>,
    events: &mut Vec<GameEvent>,
    current_start: usize,
    outer_resume: ManaTriggerFixedPointResume,
) -> Option<WaitingFor> {
    debug_assert!(
        !matches!(outer_resume, ManaTriggerFixedPointResume::Parent),
        "a parentless root must name its own resume, never the Parent variant"
    );
    collect_completed_mana_frame_events(state, deferred, events, current_start, outer_resume)
}

/// CR 603.2 + CR 603.3b + CR 605.4a: prepare the exact durable-plus-unconsumed-live
/// batch for one completed mana frame and drive it through the single
/// classifier/dispatcher fixed point.
///
/// Used for **every** completed mana frame, whether or not its durable ledger is
/// empty, so the no-ledger direct/colour/`TapLandForMana` shapes stop falling
/// through to a separate aggregate scan.
///
/// The historical inline output of the durable segment appears once in the
/// logical batch and once only as a public copy in the returned event vector;
/// the copies are excluded from the live logical segment while their live
/// occurrences are still journaled, so the durable tail and the copied public
/// tail are never concatenated into the trigger batch twice.
pub(crate) fn collect_completed_mana_frame_events(
    state: &mut GameState,
    mut deferred: Vec<GameEvent>,
    events: &mut Vec<GameEvent>,
    current_start: usize,
    outer_resume: ManaTriggerFixedPointResume,
) -> Option<WaitingFor> {
    let deferred_original_len = deferred.len();
    super::triggers::resolve_tap_mana_triggers_inline(state, &mut deferred, 0);
    let historical_copy_start = events.len();
    events.extend(deferred[deferred_original_len..].iter().cloned());
    let historical_copy_end = events.len();
    super::triggers::resolve_tap_mana_triggers_inline(state, events, current_start);

    // One chronological logical batch: the durable segment exactly once, then
    // every live event this frame owns that an earlier synchronous child or a
    // completed resume prefix has not already claimed.
    let consumed = state.consumed_before_priority_trigger_events.clone();
    let live_indices: Vec<usize> = (current_start..events.len())
        .filter(|index| !(historical_copy_start..historical_copy_end).contains(index))
        .filter(|index| {
            let occurrence = super::triggers::trigger_event_occurrence(events, *index);
            !consumed.iter().any(|claimed| {
                claimed.event == events[*index]
                    && claimed.occurrence == occurrence
                    && claimed
                        .scope
                        .consumes(super::triggers::TriggerCollectionRequester::Ordinary)
            })
        })
        .collect();
    let mut batch = deferred;
    batch.extend(live_indices.iter().map(|index| events[*index].clone()));

    let live_end = events.len();
    let pause = super::triggers::collect_mana_action_trigger_batch(state, &batch, outer_resume);

    // Only after the combined collection result is durably owned: claim every
    // exact live occurrence this frame is responsible for, by full-action index.
    let occurrences = (current_start..live_end)
        .map(
            |index| crate::game::triggers::ConsumedTriggerEventOccurrence {
                event: events[index].clone(),
                occurrence: super::triggers::trigger_event_occurrence(events, index),
                scope: crate::game::triggers::ConsumedTriggerEventScope::AllCollectors,
            },
        )
        .collect();
    super::triggers::resolve_and_apply_trigger_collection(
        state,
        crate::types::resolved_commands::ResolvedTriggerCollection::ConsumeBeforePriority {
            occurrences,
        },
    )
    .expect(
        "mana-ability cost-settlement consumed-before-priority trigger journal cause must be live",
    );
    pause
}

/// CR 603.2 + CR 603.3b: A parent payment can immediately pause again after
/// its child completes. Transfer the child's unscanned batch into that next
/// typed root so it remains exactly-once owned rather than being dropped.
fn defer_cost_events_into_active_mana_root(
    state: &mut GameState,
    deferred: Vec<GameEvent>,
    current: &[GameEvent],
) {
    let Some(PendingCostMoveResume::ManaAbilityPayment { cursor, .. }) =
        state.pending_cost_move_resume.as_mut()
    else {
        return;
    };
    let local_start = cursor
        .current_action_deferred_start
        .min(cursor.deferred_cost_events.len());
    let local_events = cursor.deferred_cost_events.split_off(local_start);
    let inherited_current_len = current.len().saturating_sub(local_events.len());
    cursor.deferred_cost_events.extend(deferred);
    cursor
        .deferred_cost_events
        .extend_from_slice(&current[..inherited_current_len]);
    cursor.current_action_deferred_start = cursor.deferred_cost_events.len();
    cursor.deferred_cost_events.extend(local_events);
}

/// CR 605.4a: convert one completed fixed point's typed outer continuation back
/// into the suspended mana frame's own wait, exactly once.
///
/// This is the resumed-occurrence counterpart of the tails
/// `finish_mana_ability_cost_payment` and `handle_choose_mana_color` run
/// synchronously. A production choice continues immediate resolution
/// (CR 605.3b + CR 608.2d), so any collected ordinary triggers remain deferred.
/// The frame that installed this continuation already took its ledger and
/// journaled its live occurrences before pausing.
pub(crate) fn resume_settled_mana_frame(
    state: &mut GameState,
    outer_resume: ManaTriggerFixedPointResume,
    events: &mut Vec<GameEvent>,
) -> Result<Option<WaitingFor>, EngineError> {
    match outer_resume {
        // A nested child frame's suspended parent cursor is the authority; no
        // wait is reconstructed here.
        ManaTriggerFixedPointResume::Parent => Ok(None),
        ManaTriggerFixedPointResume::Root { player, resume } => {
            let resumed = resume_mana_ability_root(state, player, *resume, events)?;
            if super::casting::mana_ability_cost_payment_is_paused(state) {
                return Ok(Some(resumed));
            }
            Ok(Some(
                super::triggers::preserve_order_triggers_resume(state, resumed.clone())
                    .unwrap_or(resumed),
            ))
        }
        ManaTriggerFixedPointResume::ColorChoice(choice) => {
            let ManaColorChoiceResume {
                player,
                choice,
                context,
            } = *choice;
            let resume = WaitingFor::ChooseManaColor {
                player,
                choice,
                context,
            };
            Ok(Some(resume))
        }
        ManaTriggerFixedPointResume::RecipientChoice(choice) => Ok(Some(choice.into_prompt())),
    }
}

/// CR 107.1c + CR 107.3a: answers a begun mana ability's `PayAmountChoice`
/// with `amount`, binding it to the cost axis `resource` names, and continues
/// the activation. The single continuation authority for the live action
/// handler and the manual window's witness search
/// (`casting::mana_ability_window_mana_witness`), so both bind the announced
/// amount the same way. `amount` must already lie in the prompt's range.
pub(crate) fn handle_mana_ability_pay_amount(
    state: &mut GameState,
    pending: &PendingManaAbility,
    resource: &PayableResource,
    amount: u32,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let mut pending = pending.clone();
    match resource {
        // CR 107.3a + CR 107.3i: for a literal "Remove X counters" mana-ability
        // cost (Saltcrusted Steppe class), CR 107.3i requires every instance of
        // X on the object to share the one announced value, so the announced
        // amount must ALSO bind the "Add X mana" quantity ref, or the mana
        // production resolves X to 0 despite the counters being removed
        // successfully. Only the answered leaf that is ITSELF the literal-X
        // sentinel binds `chosen_x` — `next_chosen_counter_leaf_is_literal_x`
        // checks the specific leaf this answer completes (by its position in
        // `chosen_counter_counts`), not just "some Counters prompt was
        // answered", so a composite cost combining a literal-X leaf with an
        // unrelated literal "any number of" leaf (CR 107.1c, e.g. Pentad Prism,
        // which has no `X` in its Oracle text) can't leak the wrong leaf's
        // amount into X. Each leaf's amount is appended independently rather
        // than overwriting a single scalar, so a composite cost with more than
        // one chosen-count leaf keeps them distinct.
        PayableResource::Counters => {
            if next_chosen_counter_leaf_is_literal_x(state, &pending) {
                pending.chosen_x = Some(amount);
            }
            pending.chosen_counter_counts.push(amount);
        }
        // CR 107.3a + CR 601.2b via CR 602.2b: the announced X of a mana
        // ability's `Pay X speed` (CR 702.179f) or `{X}` mana leg. The
        // activation's own cost cursor pays the leg with X concretized; nothing
        // is deducted here. A mana ability's `{X}` leg announcement is always
        // `ConcretizeX` (its only minter, `mana_abilities`, writes that
        // composition).
        PayableResource::Speed | PayableResource::TapCountX | PayableResource::Mana { .. } => {
            pending.chosen_x = Some(amount)
        }
        other @ (PayableResource::Energy | PayableResource::Life) => {
            return Err(EngineError::InvalidAction(format!(
                "Unexpected pay-amount resource {other:?} for mana ability"
            )));
        }
    }
    continue_mana_ability_activation(state, pending, events)
}

/// CR 602.2 + CR 734.1: continues a begun mana-ability activation none of whose costs is paid;
/// one that can no longer be completed is reversed alone, and what it was paying for goes on
/// (CR 734.2). `EngineError::ActivationReversed` is not reused: it restores the state from before
/// the submitted action, which would undo a mana ability completed in that action (CR 605.3b).
///
/// On a payment window search's copy ([`search_payment_window_on_copy`]) an activation that goes
/// back to nothing but priority is not reversed: the search drops the copy, so the error is
/// returned as it is and the position to go back to is never copied.
pub(super) fn continue_mana_ability_activation(
    state: &mut GameState,
    pending: PendingManaAbility,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if state.unasked_mana_tail == Some(UnaskedManaTail::PaymentWindowSearch)
        && matches!(pending.resume, ManaAbilityResume::Priority)
    {
        return advance_mana_ability_activation(state, pending, events);
    }
    let before = state.clone();
    let events_before = events.len();
    let (player, source_id, place) = (pending.player, pending.source_id, pending.chain_place());
    let resume = pending.resume.clone();
    advance_mana_ability_activation(state, pending, events).or_else(|_| {
        *state = before;
        events.truncate(events_before);
        super::play_trace::mana_ability_reversed(state, source_id, place);
        cancel_mana_ability_activation(state, player, source_id, resume, events)
    })
}

/// CR 401.5 + CR 734.1: retire the cancelled activation before resuming what
/// it was paying for. An enclosing activation on the same source keeps its look.
pub(super) fn cancel_mana_ability_activation(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    resume: ManaAbilityResume,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    retire_mana_activation_look(state, player, source_id, &resume);
    resume_mana_ability_root(state, player, resume, events)
}

pub(super) fn retire_mana_activation_look(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    resume: &ManaAbilityResume,
) {
    let same_source_is_enclosing = matches!(
        resume,
        ManaAbilityResume::ManaAbilityManaPayment { pending_mana_ability }
            if pending_mana_ability.suspended_chain().any(|outer| {
                outer.player == player && outer.source_id == source_id
            })
    ) || (resume.resumes_pending_cast()
        && state.pending_cast.as_deref().is_some_and(|outer| {
            outer.activation_ability_index.is_some()
                && outer.ability.controller == player
                && outer.object_id == source_id
        }));
    if !same_source_is_enclosing {
        super::visibility::retire_foreign_library_look(
            state,
            player,
            crate::types::game_state::ForeignLibraryLookAction::Activate(source_id),
        );
    }
}

pub(crate) fn resume_mana_ability_root(
    state: &mut GameState,
    mana_source_controller: PlayerId,
    resume: ManaAbilityResume,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // CR 601.2g + CR 605.3b: the single authority for the row policy of a
    // resumed automatic payment. A synchronous auto-tap never reaches this
    // root (its direct resolver resumes to `Priority`; the payment root is
    // promoted only when a cost move pauses). When the root continues an
    // automatic payment that suspended, however it got here (a cost-move
    // replacement, a triggered-mana prompt, a colour choice), the policy that
    // payment decided lived only in its call frames and is not persisted, so
    // every auto-tap below plans with every row: drawback avoidance applies
    // only to a payment that completes without suspending. Any other root (a
    // hand-activated mana ability retrying its activation, a prompt) keeps the
    // enclosing policy, so a fresh payment it starts still decides.
    let enclosing_row_policy = state.active_auto_tap_row_policy;
    if resume.resumes_automatic_payment() {
        state.active_auto_tap_row_policy = Some(super::casting_costs::AutoTapRowPolicy::AllRows);
    }
    let resumed = resume_mana_ability_root_payment(state, mana_source_controller, resume, events);
    state.active_auto_tap_row_policy = enclosing_row_policy;
    resumed
}

fn resume_mana_ability_root_payment(
    state: &mut GameState,
    mana_source_controller: PlayerId,
    resume: ManaAbilityResume,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    match resume {
        // CR 118.12 + CR 605.3b: the paused root resumes a choice its fresh
        // entry already gated.
        ManaAbilityResume::EffectPayCost {
            payer,
            return_to,
            ability,
            cost,
        } => match super::costs::resume_ability_cost_for_resolution(
            state,
            payer,
            cost.as_ref(),
            ability.as_ref(),
            events,
        )? {
            super::costs::PaymentOutcome::Paid => {
                super::effects::resolve_rider_with_parent_context(state, ability.as_ref(), events)
                    .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
                if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                    Ok(WaitingFor::Priority { player: return_to })
                } else {
                    Ok(state.waiting_for.clone())
                }
            }
            super::costs::PaymentOutcome::Paused { .. } => Ok(state.waiting_for.clone()),
            super::costs::PaymentOutcome::Failed { .. } => {
                state.cost_payment_failed_flag = true;
                super::effects::resolve_rider_with_parent_context(state, ability.as_ref(), events)
                    .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
                if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                    Ok(WaitingFor::Priority { player: return_to })
                } else {
                    Ok(state.waiting_for.clone())
                }
            }
        },
        ManaAbilityResume::PhyrexianCastPayment { caster, choices } => {
            super::casting_costs::resume_phyrexian_mana_payment(state, caster, &choices, events)
        }
        ManaAbilityResume::FinalizePendingManaPayment { player } => {
            super::casting_costs::resume_pending_automatic_mana_payment(state, player, events)
        }
        ManaAbilityResume::CompanionToHand { player, cost } => {
            super::companion::resume_companion_to_hand_payment(state, player, cost, events)
        }
        // CR 116.2i + CR 605.3b: the announced cost is locked; finish the roll
        // exactly once after its payment completes, including through a further
        // echo choice or a deferred life payment.
        ManaAbilityResume::PlanarDieRoll { player, cost } => {
            super::planechase::resume_paid_planar_die_roll(state, player, cost, events)
        }
        // CR 508.1d + CR 509.1c + CR 605.4a: finish the suspended combat
        // declaration once its tax bonus is in the pool. The frozen proposal
        // and price ride on the root, so nothing is re-derived or rescored.
        ManaAbilityResume::CombatTaxPayment {
            player,
            context,
            total_cost,
            per_creature,
            pending,
        } => super::engine_combat::resume_combat_tax_payment(
            state,
            player,
            context,
            total_cost,
            per_creature,
            pending,
            events,
        ),
        // CR 116.2b + CR 605.3b: NOT compiler-forced either — the `resume =>`
        // catch-all below would route a paused turn-face-up payment into
        // `resume_waiting_for`, which `unreachable!()`s for this family.
        ManaAbilityResume::TurnFaceUp {
            player,
            source,
            cost,
            announced_x,
            cost_source,
        } => super::morph::resume_turn_face_up_payment(
            state,
            player,
            source,
            cost,
            cost_source,
            announced_x,
            events,
        ),
        // CR 116.2c + CR 605.3b: NOT compiler-forced — the `resume =>` catch-all
        // below would silently route a paused pay-to-end payment into
        // `resume_waiting_for`, which `unreachable!()`s for this family.
        ManaAbilityResume::EndContinuousEffect {
            player,
            group,
            cost,
        } => super::end_continuous_effect::resume_end_continuous_effect_payment(
            state, player, group, cost, events,
        ),
        // CR 116.2m + CR 605.3b: NOT compiler-forced either — the `resume =>`
        // catch-all below would silently route a paused unlock payment into
        // `resume_waiting_for`, which `unreachable!()`s for this family.
        ManaAbilityResume::RoomUnlock {
            player,
            object_id,
            door,
            cost,
        } => super::room::resume_room_unlock_payment(state, player, object_id, door, cost, events),
        // CR 116.2h + CR 605.3b: NOT compiler-forced — the `resume =>`
        // catch-all below would silently route a paused foretell payment into
        // `resume_waiting_for`, which `unreachable!()`s for this family.
        ManaAbilityResume::Foretell {
            player,
            object_id,
            cost,
            payment_cost,
            turn_foretold,
        } => super::casting::resume_foretell_payment(
            state,
            player,
            object_id,
            cost,
            payment_cost,
            turn_foretold,
            events,
        ),
        // CR 605.3a + CR 602.2b: the window's activation completed; the pending
        // activation decides its payment again.
        ManaAbilityResume::ManaAbilityManaPayment {
            pending_mana_ability,
        } => continue_mana_ability_activation(state, *pending_mana_ability, events),
        ManaAbilityResume::OptionalEffectPayment { .. } => Ok(restore_optional_effect_offer(
            state,
            mana_source_controller,
            resume,
        )),
        resume => Ok(resume_waiting_for(mana_source_controller, resume)),
    }
}

/// CR 605.3a + CR 608.2d: the one stateful restoration of a mana root parked
/// at an optional "you may pay {cost}" offer, completed or cancelled.
/// [`resume_waiting_for`] rebuilds the prompt — the single authority for its
/// fields — and handing the offer frame's prompt back to it
/// ([`OptionalEffectPromptOwner::Frame`]) in the same step keeps the restored
/// prompt and the frame's ownership consistent. Every non-synchronous end of
/// an `OptionalEffectPayment` root (a settled colour choice, its own mana
/// payment window, a cancelled activation, a deferred life payment, an
/// activation retired because its payer left the game —
/// `engine_payment_choices::return_departed_payer_to_optional_offer`) routes
/// through here; the stack validator refuses a `ManaAbility` owner at the
/// restored prompt, so a path that skipped it would fail loudly.
pub(crate) fn restore_optional_effect_offer(
    state: &mut GameState,
    mana_source_controller: PlayerId,
    resume: ManaAbilityResume,
) -> WaitingFor {
    debug_assert!(matches!(
        resume,
        ManaAbilityResume::OptionalEffectPayment { .. }
    ));
    let wait = resume_waiting_for(mana_source_controller, resume);
    state.set_optional_effect_prompt_owner(OptionalEffectPromptOwner::Frame, &wait);
    wait
}

/// CR 800.4a + CR 605.3b + CR 608.2d: the player who used a mana ability leaves the game while
/// one of its later instructions waits for an answer. The question and what is left of the
/// ability go with them, and the prompt the ability was used from comes back, so the
/// departure is settled as one at that prompt. A no-op for every other parked payment.
///
/// What already happened stays: the tap and the added mana still trigger abilities
/// (CR 603.2). The question can belong to another player (the life of Grove of the
/// Burnwillows); it ends as well.
pub(crate) fn retire_departed_produced_activation(
    state: &mut GameState,
    leaving: &HashSet<PlayerId>,
) {
    let Some(tail) = state
        .pending_cost_move_resume
        .as_ref()
        .and_then(PendingCostMoveResume::produced_mana_tail)
        .copied()
    else {
        return;
    };
    let activator_left = matches!(
        &state.pending_cost_move_resume,
        Some(PendingCostMoveResume::ManaAbilityPayment { pending, .. })
            if leaving.contains(&pending.player)
    );
    if !activator_left {
        return;
    }
    let Some(root) = state.pending_cost_move_resume.take() else {
        return;
    };
    super::triggers::collect_triggers_into_deferred(state, &root.retained_cost_events());
    let PendingCostMoveResume::ManaAbilityPayment { pending, cursor } = root else {
        unreachable!("a produced mana tail belongs to a mana ability payment");
    };
    state.pending_replacement = None;
    state.replacement_may_cost_paused = false;
    state.pending_die_roll_instruction = None;
    // CR 120.3: what the ability's damage still owes (the life of lifelink). Only one damage
    // result can wait at a time, and it waits for the question that was open here.
    state.pending_damage_post_loss = None;
    state.pending_damage_post_counter = None;
    state
        .resolution_stack
        .abandon_frames_above(tail.resolution_depth);
    if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
        return;
    }
    // CR 605.3b: an ability used to pay for another mana ability goes back to what the
    // outermost one was used from.
    let mut pending = *pending;
    let mut parent = cursor.parent;
    while let Some(enclosing) = parent {
        pending = *enclosing.pending;
        parent = enclosing.cursor.parent;
    }
    let player = pending.player;
    let prompt = match pending.resume {
        offer @ ManaAbilityResume::OptionalEffectPayment { .. } => {
            restore_optional_effect_offer(state, player, offer)
        }
        window @ (ManaAbilityResume::Priority
        | ManaAbilityResume::ManaPayment { .. }
        | ManaAbilityResume::ManaSourceSelection { .. }
        | ManaAbilityResume::ManaAbilityManaPayment { .. }
        | ManaAbilityResume::UnlessPayment { .. }) => resume_waiting_for(player, window),
        // Automatic payments: no prompt was open, and an unpaid action ends with its player.
        ManaAbilityResume::CompanionToHand { .. }
        | ManaAbilityResume::PlanarDieRoll { .. }
        | ManaAbilityResume::TurnFaceUp { .. }
        | ManaAbilityResume::EndContinuousEffect { .. }
        | ManaAbilityResume::RoomUnlock { .. }
        | ManaAbilityResume::Foretell { .. }
        | ManaAbilityResume::CombatTaxPayment { .. }
        | ManaAbilityResume::EffectPayCost { .. }
        | ManaAbilityResume::PhyrexianCastPayment { .. }
        | ManaAbilityResume::FinalizePendingManaPayment { .. } => WaitingFor::Priority { player },
    };
    state.set_waiting_for(prompt);
}

/// CR 118.3b + CR 119.4 + CR 616.1: Finish the outer action after a
/// Phyrexian-style life component was paid and its replacement post-effects
/// completed. This path must not call the mana-payment authority again: the
/// selected mana units were already spent before the replacement choice
/// opened.
pub(crate) fn finish_mana_root_after_deferred_life_payment(
    state: &mut GameState,
    player: PlayerId,
    resume: ManaAbilityResume,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    match resume {
        ManaAbilityResume::Priority => Ok(WaitingFor::Priority { player }),
        ManaAbilityResume::ManaPayment {
            outer_player,
            convoke_mode,
        } => Ok(resume_waiting_for(
            player,
            ManaAbilityResume::ManaPayment {
                outer_player,
                convoke_mode,
            },
        )),
        ManaAbilityResume::ManaSourceSelection {
            player,
            options,
            convoke_mode,
        } => Ok(resume_waiting_for(
            player,
            ManaAbilityResume::ManaSourceSelection {
                player,
                options,
                convoke_mode,
            },
        )),
        ManaAbilityResume::UnlessPayment {
            outer_player,
            cost,
            pending_effect,
            trigger_event,
            effect_description,
            remaining,
            affected_object,
            repeat,
        } => {
            let remaining_cost = super::costs::remaining_cost_after_paid_mana_prefix(cost.as_ref());
            match remaining_cost {
                Some(cost) => {
                    // CR 118.12 + CR 605.3b + CR 616.1: Only the leading mana
                    // component was committed before the life-replacement
                    // pause. Resume the exact suffix before suppressing the
                    // unless effect.
                    super::engine_payment_choices::continue_unless_payment_after_paid_mana_prefix(
                        state,
                        outer_player.unwrap_or(player),
                        cost,
                        pending_effect,
                        trigger_event,
                        effect_description,
                        remaining,
                        affected_object,
                        repeat,
                        events,
                    )
                }
                None => super::engine_payment_choices::finish_successful_unless_payment(
                    state,
                    pending_effect,
                    &trigger_event,
                    events,
                    None,
                ),
            }
        }
        ManaAbilityResume::EffectPayCost {
            payer,
            return_to,
            ability,
            cost,
        } => {
            if let Some(remaining_cost) =
                super::costs::remaining_cost_after_paid_mana_prefix(cost.as_ref())
            {
                // CR 118.12 + CR 608.2c: Re-enter resolution through the
                // remaining PayCost suffix. The ordinary continuation authority
                // then pays it before handing off to the original rider.
                super::effects::prepend_remaining_pay_cost_before_parked_rider(
                    state,
                    ability.as_ref(),
                    payer,
                    remaining_cost,
                );
                Ok(WaitingFor::Priority { player: return_to })
            } else {
                super::effects::resolve_rider_with_parent_context(state, ability.as_ref(), events)
                    .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
                if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                    Ok(WaitingFor::Priority { player: return_to })
                } else {
                    Ok(state.waiting_for.clone())
                }
            }
        }
        ManaAbilityResume::CompanionToHand { player, .. } => Ok(
            super::companion::finish_paid_companion_to_hand(state, player, events),
        ),
        ManaAbilityResume::TurnFaceUp {
            player,
            source,
            announced_x,
            cost_source,
            ..
        // CR 702.37e + CR 107.3d: payment has completed, so commit the
        // turn-face-up action with its already-announced X value.
        } => super::morph::finish_paid_turn_face_up(
            state,
            player,
            source,
            cost_source,
            announced_x,
            events,
        ),
        ManaAbilityResume::EndContinuousEffect { player, group, .. } => Ok(
            super::end_continuous_effect::finish_paid_end_continuous_effect(
                state, player, group, events,
            ),
        ),
        // CR 116.2m + CR 709.5c: the deferred life component finished, so the
        // paid unlock commits its designation once.
        ManaAbilityResume::RoomUnlock {
            player,
            object_id,
            door,
            ..
        } => Ok(super::room::finish_paid_room_unlock(
            state, player, object_id, door, events,
        )),
        // CR 116.2h + CR 118.3b: the deferred life component finished, so the
        // paid foretell action exiles and stamps the card once.
        ManaAbilityResume::Foretell {
            player,
            object_id,
            cost,
            turn_foretold,
            ..
        } => super::casting::finish_paid_foretell(
            state,
            player,
            object_id,
            cost,
            turn_foretold,
            events,
        ),
        // CR 116.2i + CR 118.3b: the deferred life component finished, so the
        // paid roll commits once with its locked cost.
        ManaAbilityResume::PlanarDieRoll { player, .. } => {
            super::planechase::finish_paid_planar_die_roll(state, player, events);
            Ok(WaitingFor::Priority { player })
        }
        ManaAbilityResume::ManaAbilityManaPayment {
            pending_mana_ability,
        } => continue_mana_ability_activation(state, *pending_mana_ability, events),
        // CR 605.3a + CR 608.2d: the produced mana is already in the payer's
        // pool and the optional-effect payment has not begun, so the deferred
        // life component finishing simply returns to the parked offer; the
        // payment is spent from that pool when the player answers. The shared
        // restoration also releases the offer frame's mana-ability wait.
        ManaAbilityResume::OptionalEffectPayment { .. } => {
            Ok(restore_optional_effect_offer(state, player, resume))
        }
        ManaAbilityResume::PhyrexianCastPayment { .. }
        | ManaAbilityResume::FinalizePendingManaPayment { .. }
        | ManaAbilityResume::CombatTaxPayment { .. } => Err(EngineError::InvalidAction(
            "Cast mana payment reached the non-cast deferred-life continuation".to_string(),
        )),
    }
}

fn continue_mana_ability_cost_payment(
    state: &mut GameState,
    pending: PendingManaAbility,
    cursor: ManaAbilityCostCursor,
    events: &mut Vec<GameEvent>,
    cost_event_start: usize,
) -> Result<WaitingFor, EngineError> {
    let node = pending
        .rules_execution_node
        .unwrap_or_else(|| state.begin_activated_mana_journal_node(pending.source_id));
    state.with_rules_execution_node(node, |state| {
        continue_mana_ability_cost_payment_in_node(state, pending, cursor, events, cost_event_start)
    })
}

fn continue_mana_ability_cost_payment_in_node(
    state: &mut GameState,
    pending: PendingManaAbility,
    mut cursor: ManaAbilityCostCursor,
    events: &mut Vec<GameEvent>,
    cost_event_start: usize,
) -> Result<WaitingFor, EngineError> {
    // CR 605.3b + CR 608.2c: the mana was added and the later instructions are done. The
    // source may be gone by now, and nothing below is still owed.
    if matches!(
        cursor.activation,
        ManaAbilityActivationStage::Produced { .. }
    ) {
        return finish_produced_mana_ability(
            state,
            pending,
            cursor,
            ProducedManaEvents::Ledger,
            events,
            cost_event_start,
        );
    }
    let ability_def = mana_ability_definition(state, &pending)?;
    refuse_cost_consuming_reserved_source(state, pending.source_id, &ability_def.cost)?;
    // CR 118.11 + CR 616.1 + CR 602.2b: a counter leg's removal that waited on a
    // replacement choice is settled first: its measured count is this
    // activation's (a modified removal has still been paid), then the leg's
    // later removals are paid before any later component.
    if let Some(paused) = cursor.counter_removal.take() {
        let PausedCounterCostRemoval {
            in_flight,
            remaining,
            aggregate_credit: _,
            replacement_subtree: _,
        } = *paused;
        let settled =
            super::effects::counters::settled_in_flight_counter_removal(state, &in_flight);
        super::costs::credit_cost_removed_counters(&mut cursor.cost_removed_counters, settled);
        if let super::costs::CounterCostRemovalProgress::AwaitingReplacementChoice(paused) =
            super::costs::pay_counter_cost_removals(
                state,
                remaining,
                Some(&mut cursor.cost_removed_counters),
                None,
                events,
            )
        {
            cursor.counter_removal = Some(Box::new(paused));
            pause_mana_ability_cost_payment(state, None, pending, cursor, events, cost_event_start);
            return Ok(state.waiting_for.clone());
        }
    }
    while let Some(amount) = cursor.remaining_life_payments.first().copied() {
        cursor.remaining_life_payments.remove(0);
        // CR 118.3b + CR 119.4 + CR 616.1: Paying life is a life-loss event,
        // so competing replacements may pause this activation before the
        // payment is applied. Preserve its exact suffix and ordering player.
        match life_costs::pay_life_as_cast_or_activation_cost(state, pending.player, amount, events)
        {
            PayLifeCostResult::Paid { .. } => {}
            PayLifeCostResult::PaidWithDeferredSubstitution { .. } => {
                pause_mana_ability_cost_payment(
                    state,
                    None,
                    pending,
                    cursor,
                    events,
                    cost_event_start,
                );
                return Ok(state.waiting_for.clone());
            }
            PayLifeCostResult::DeferredReplacementChoice { choice_player, .. } => {
                pause_mana_ability_cost_payment(
                    state,
                    Some(choice_player),
                    pending,
                    cursor,
                    events,
                    cost_event_start,
                );
                return Ok(state.waiting_for.clone());
            }
            PayLifeCostResult::InsufficientLife | PayLifeCostResult::Prohibited => {
                return Err(EngineError::ActionNotAllowed(
                    "Cannot complete deferred Phyrexian life cost for mana ability".to_string(),
                ));
            }
        }
    }
    while let Some(cost) = cursor.remaining.first().cloned() {
        // CR 107.5 / CR 107.6 + CR 122.1d: source commitment for a TapCreatures
        // leg comes only from rotation symbols still owed in this unpaid suffix.
        // A `{Q}` already paid earlier no longer commits the source: it either
        // untapped it (no longer an Untap target) or removed a stun counter and
        // left it tapped (still a legal target for the later untap leg).
        let unpaid_suffix = match cursor.remaining.as_slice() {
            [only] => Some(only.clone()),
            costs if !costs.is_empty() => Some(AbilityCost::Composite {
                costs: costs.to_vec(),
            }),
            _ => None,
        };
        match pay_mana_ability_cost_component(
            state,
            pending.clone(),
            &mut cursor,
            &cost,
            unpaid_suffix.as_ref(),
            events,
            cost_event_start,
        )? {
            ManaAbilityPaymentProgress::Complete => {
                cursor.remaining.remove(0);
            }
            ManaAbilityPaymentProgress::Paused => return Ok(state.waiting_for.clone()),
        }
    }
    ensure_mana_ability_selection_cursor_consumed(&pending, &cursor)?;
    finish_mana_ability_cost_payment(state, pending, cursor, events, cost_event_start)
}

/// CR 601.2h + CR 602.2b + CR 605.3b + CR 616.1: Resume the precise unpaid
/// suffix of a mana ability's activation cost after the interrupted cost move
/// was delivered or fully replaced. Mana production and its inline subchain
/// run only when the cursor has no remaining components.
pub(crate) fn resume_mana_ability_cost_move(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let Some(PendingCostMoveResume::ManaAbilityPayment { pending, cursor }) =
        state.pending_cost_move_resume.take()
    else {
        unreachable!("mana ability cost-move resume requires its typed continuation")
    };
    continue_mana_ability_cost_payment(state, *pending, cursor, events, 0)
}

/// CR 605.3b + CR 605.1a: A mana ability with a non-mana clause in its
/// effect chain (e.g. painlands' "This land deals 1 damage to you.")
/// resolves that chain inline — mana abilities don't use the stack, so
/// the sub-ability runs as part of the same atomic resolution.
///
/// When the root ability is `Effect::Mana`, root production consumed only the root,
/// so its `sub_ability` (which may contain conditional `Effect::Mana` additions like
/// Urza's Tower or Ugin's Labyrinth) must execute. When the root is a non-Mana effect
/// (e.g. `Effect::RevealHand` for Metalworker), `produce_mana_from_ability` already
/// consumed the `Effect::Mana` sub-node, so we skip only that consumed node and resolve
/// any remaining sub-ability tail.
///
/// CR 106.12 + CR 106.12b: `tap_state` is this activation's tap state
/// (`ManaTapState::from_tap` of its {T} cost). The sub-chain is still this
/// mana ability resolving, so a "tapped for mana" replacement modifies its
/// productions too (Urza's Mine's "add {C}{C} instead" under Contamination).
/// The state rides the sub root as `SpellContext::mana_tap_state`, which every
/// link inherits.
///
/// CR 608.2c + CR 608.2d: an instruction of the sub-chain can wait for a player
/// (competing replacements of a painland's damage, tied rolls under an ignore
/// effect). The return value is then where the sub-chain started on the resolution
/// stack. The caller parks the activation there (`pause_produced_mana_ability`),
/// and the priority boundary resumes it once the sub-chain has finished.
///
/// CR 605.3b: when no player follows these instructions
/// ([`GameState::unasked_mana_tail`]), equal tied rolls are settled here. On a search's
/// copy, replacement orders are answered here too, with the outer work set aside.
fn resolve_mana_ability_sub_chain(
    state: &mut GameState,
    ability: &ResolvedAbility,
    tap_state: ManaTapState,
    resolution_mode: ManaAbilityCostResolutionMode,
    events: &mut Vec<GameEvent>,
) -> Option<ReplacementSubtreeBoundary> {
    let sub = ability.sub_ability.as_deref()?;
    // A non-Mana root (Metalworker's `RevealHand`) has already had its
    // `Effect::Mana` sub-node consumed by `produce_mana_from_ability`; only the
    // tail after that node remains to resolve.
    let sub = if matches!(ability.effect, Effect::Mana { .. }) {
        sub
    } else {
        match find_mana_effect(ability) {
            Some(production) => production.sub_ability.as_deref()?,
            None => sub,
        }
    };
    // CR 605.3b + CR 608.2c: the sub-chain resolves as its own depth-0 chain,
    // whose prelude resets `last_effect_amount`; carry the head's cost-removed
    // counter count onto the sub root so that prelude reseeds it ("then add an
    // additional {B} for each charge counter removed this way").
    // CR 106.12b: the sub root also carries this activation's tap state, which
    // that prelude leaves in place and every link inherits.
    let cost_removed = ability.context.cost_removed_counter_amount;
    let carried;
    let sub = if cost_removed.is_some() || tap_state.tapped_for_mana() {
        let mut owned = sub.clone();
        if let Some(removed) = cost_removed {
            owned.context.cost_removed_counter_amount = Some(removed);
        }
        owned.context.mana_tap_state = tap_state;
        carried = owned;
        &carried
    } else {
        sub
    };
    // Errors during the sub-chain are non-fatal — mana has already been
    // added to the pool and the cost has been paid. The damage/life clause
    // of a painland cannot legitimately fail in a well-formed game state.
    // CR 605.3b: the sub-chain is an inline subresolution; see
    // `GameState::mana_subresolution_depth`.
    // CR 608.2d: after a colour answer the answered prompt is still the wait here.
    // Only a question the sub-chain asks itself makes it wait, so it runs at
    // `Priority`, and the answered prompt is put back when nothing was asked.
    let answered_prompt =
        super::effects::waits_for_resolution_choice(&state.waiting_for).then(|| {
            let prompt = state.waiting_for.clone();
            state.set_waiting_for(WaitingFor::Priority {
                player: state.active_player,
            });
            prompt
        });
    let enclosing_unasked = state.unasked_mana_tail;
    let on_search_copy = enclosing_unasked.is_some_and(UnaskedManaTail::on_search_copy);
    if !on_search_copy && resolution_mode == ManaAbilityCostResolutionMode::AutoResolved {
        state.unasked_mana_tail = Some(UnaskedManaTail::AutomaticPayment);
    }
    let mut outer = on_search_copy.then(|| {
        let mut outer = OuterWork::default();
        outer.questions.swap_with(state);
        outer.other.swap_with(state);
        outer
    });
    let tail = ReplacementSubtreeBoundary::at(&state.resolution_stack);
    let progress = run_inline_mana_subresolution(state, |state| {
        super::effects::resolve_ability_chain_step(state, sub, events, 0)
    });
    state.staged_population_parent = None;
    state.unasked_mana_tail = enclosing_unasked;
    let mut waits = matches!(progress, Ok(super::effects::ResolutionProgress::Waiting));
    if let Some(outer) = outer.as_mut() {
        waits = waits && !answer_replacement_orders_on_copy(state, events);
        // CR 608.2d: a question that is still open keeps its own places. The caller parks
        // the activation there, and whoever searches drops this copy.
        if !waits {
            outer.questions.swap_with(state);
        }
        outer.other.swap_with(state);
    }
    if let Some(prompt) =
        answered_prompt.filter(|_| matches!(state.waiting_for, WaitingFor::Priority { .. }))
    {
        state.set_waiting_for(prompt);
    }
    waits.then_some(tail)
}

/// CR 616.1: answer the replacement orders that a mana ability's later instructions ask for
/// on a search's copy, each with its first option. `true` when those instructions have then
/// finished. `false` leaves the question that is still open, so the copy never passes for a
/// finished one.
///
/// Only one order is tried. The outer work must already be set aside ([`OuterWork`]),
/// because an answer goes on with whatever is parked. A replacement applies to an event once
/// (CR 614.5), so this ends.
fn answer_replacement_orders_on_copy(state: &mut GameState, events: &mut Vec<GameEvent>) -> bool {
    while matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
        let question = state.waiting_for.clone();
        match super::engine_replacement::handle_replacement_choice(state, 0, events) {
            Ok(waiting_for) => state.set_waiting_for(waiting_for),
            Err(error) => {
                tracing::debug!(?error, "a replacement order on a search's copy was refused");
                if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                    state.set_waiting_for(question);
                }
                return false;
            }
        }
    }
    matches!(state.waiting_for, WaitingFor::Priority { .. })
        && state.pending_replacement.is_none()
        && state.resolution_stack.is_empty()
}

/// CR 605.3b + CR 608.2c: everything that was already going on when a mana ability is used on
/// a search's copy. Answering a replacement order resumes parked work, so this is taken off
/// the copy while the ability's later instructions are followed.
#[derive(Default)]
struct OuterWork {
    questions: OuterQuestions,
    other: OtherOuterWork,
}

/// The places a question of the later instructions can occupy itself.
#[derive(Default)]
struct OuterQuestions {
    resolution_stack: Box<ResolutionStack>,
    pending_cost_move_resume: Option<PendingCostMoveResume>,
    pending_replacement: Option<PendingReplacement>,
    replacement_may_cost_paused: bool,
    pending_die_roll_instruction: Option<Box<PendingDieRollInstruction>>,
}

impl OuterQuestions {
    fn swap_with(&mut self, state: &mut GameState) {
        let Self {
            resolution_stack,
            pending_cost_move_resume,
            pending_replacement,
            replacement_may_cost_paused,
            pending_die_roll_instruction,
        } = self;
        std::mem::swap(resolution_stack, &mut state.resolution_stack);
        std::mem::swap(
            pending_cost_move_resume,
            &mut state.pending_cost_move_resume,
        );
        std::mem::swap(pending_replacement, &mut state.pending_replacement);
        std::mem::swap(
            replacement_may_cost_paused,
            &mut state.replacement_may_cost_paused,
        );
        std::mem::swap(
            pending_die_roll_instruction,
            &mut state.pending_die_roll_instruction,
        );
    }
}

/// The rest of what an answer can resume.
#[derive(Default)]
struct OtherOuterWork {
    pending_cast: Option<Box<PendingCast>>,
    pending_discard_for_cost: Option<Box<PendingDiscardForCostResume>>,
    pending_deferred_life_cost_resume: Option<DeferredLifeCostResume>,
    pending_combat_lifelink: Option<Box<PendingCombatLifelink>>,
    pending_player_scope_sacrifice_choice: Option<PendingPlayerScopeSacrificeChoice>,
    pending_single_discard: Option<Box<PendingSingleDiscard>>,
    pending_discard_batch: Option<Box<PendingDiscardBatch>>,
    pending_hero_event: Option<Box<PendingHeroEvent>>,
    pending_damage_post_loss: Option<Box<PendingDamagePostLoss>>,
    pending_damage_post_counter: Option<Box<PendingDamagePostCounter>>,
    pending_simultaneous_token_clause: Option<Box<PendingSimultaneousTokenClause>>,
    pending_simultaneous_unless: Option<Box<PendingSimultaneousUnless>>,
    pending_library_search_delivery: Option<Box<LibrarySearchDeliveryResume>>,
    pending_liminal_entry_resume: Option<PendingLiminalEntryResume>,
    pending_phase_transition_progress: Option<PhaseTransitionProgress>,
    deferred_step_trigger_resume: Option<crate::types::phase::Phase>,
    pending_team_draw_step: Vec<PlayerId>,
    resolving_stack_entry: Option<StackEntry>,
    return_result_frames: std::collections::BTreeMap<
        ReturnResultOccurrenceId,
        std::collections::BTreeMap<crate::types::ability::ReturnResultId, InstructionResult>,
    >,
}

impl OtherOuterWork {
    fn swap_with(&mut self, state: &mut GameState) {
        let Self {
            pending_cast,
            pending_discard_for_cost,
            pending_deferred_life_cost_resume,
            pending_combat_lifelink,
            pending_player_scope_sacrifice_choice,
            pending_single_discard,
            pending_discard_batch,
            pending_hero_event,
            pending_damage_post_loss,
            pending_damage_post_counter,
            pending_simultaneous_token_clause,
            pending_simultaneous_unless,
            pending_library_search_delivery,
            pending_liminal_entry_resume,
            pending_phase_transition_progress,
            deferred_step_trigger_resume,
            pending_team_draw_step,
            resolving_stack_entry,
            return_result_frames,
        } = self;
        std::mem::swap(pending_cast, &mut state.pending_cast);
        std::mem::swap(
            pending_discard_for_cost,
            &mut state.pending_discard_for_cost,
        );
        std::mem::swap(
            pending_deferred_life_cost_resume,
            &mut state.pending_deferred_life_cost_resume,
        );
        std::mem::swap(pending_combat_lifelink, &mut state.pending_combat_lifelink);
        std::mem::swap(
            pending_player_scope_sacrifice_choice,
            &mut state.pending_player_scope_sacrifice_choice,
        );
        std::mem::swap(pending_single_discard, &mut state.pending_single_discard);
        std::mem::swap(pending_discard_batch, &mut state.pending_discard_batch);
        std::mem::swap(pending_hero_event, &mut state.pending_hero_event);
        std::mem::swap(
            pending_damage_post_loss,
            &mut state.pending_damage_post_loss,
        );
        std::mem::swap(
            pending_damage_post_counter,
            &mut state.pending_damage_post_counter,
        );
        std::mem::swap(
            pending_simultaneous_token_clause,
            &mut state.pending_simultaneous_token_clause,
        );
        std::mem::swap(
            pending_simultaneous_unless,
            &mut state.pending_simultaneous_unless,
        );
        std::mem::swap(
            pending_library_search_delivery,
            &mut state.pending_library_search_delivery,
        );
        std::mem::swap(
            pending_liminal_entry_resume,
            &mut state.pending_liminal_entry_resume,
        );
        std::mem::swap(
            pending_phase_transition_progress,
            &mut state.pending_phase_transition_progress,
        );
        std::mem::swap(
            deferred_step_trigger_resume,
            &mut state.deferred_step_trigger_resume,
        );
        std::mem::swap(pending_team_draw_step, &mut state.pending_team_draw_step);
        std::mem::swap(resolving_stack_entry, &mut state.resolving_stack_entry);
        std::mem::swap(return_result_frames, &mut state.return_result_frames);
    }
}

/// CR 605.3b: mark a copy of the game that only a search reads. Mana abilities used on it
/// settle equal tied rolls and replacement orders themselves instead of asking a player.
///
/// The mark stays on the copy, so a color, sacrifice or reveal answered later on it keeps the
/// rule. Such a copy never becomes the game: its reader takes a verdict, a number or a
/// further copy from it.
pub(crate) fn follow_mana_tails_on_copy(copy: &mut GameState) {
    copy.unasked_mana_tail = Some(UnaskedManaTail::Search);
}

/// CR 601.2g + CR 605.3b: [`follow_mana_tails_on_copy`] for a copy that only the search of a
/// payment window reads ([`UnaskedManaTail::PaymentWindowSearch`]).
pub(super) fn search_payment_window_on_copy(copy: &mut GameState) {
    copy.unasked_mana_tail = Some(UnaskedManaTail::PaymentWindowSearch);
}

/// CR 605.3b: [`activate_mana_ability`] on a search's copy of the game
/// ([`follow_mana_tails_on_copy`]). A result other than `Priority` is a choice the search
/// answers itself, or a reason to drop the copy.
#[allow(clippy::too_many_arguments)]
pub(crate) fn activate_mana_ability_on_copy(
    copy: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_index: usize,
    ability_def: &AbilityDefinition,
    events: &mut Vec<GameEvent>,
    resume: ManaAbilityResume,
    color_override: Option<ProductionOverride>,
) -> Result<WaitingFor, EngineError> {
    follow_mana_tails_on_copy(copy);
    activate_mana_ability(
        copy,
        source_id,
        player,
        ability_index,
        ability_def,
        events,
        resume,
        color_override,
    )
}

/// CR 605.3b + CR 608.2c + CR 608.2d: whether a mana ability used by automatic payment would
/// stop for a question after its mana, on the current board. Such a source is left to the
/// player, who is then asked (competing replacements of a painland's damage). At a combat
/// tax the engine offers no mana ability by hand, so such a source can't help pay it.
///
/// A question asked while its cost is paid doesn't count: the payment stops and resumes there.
/// Equal tied rolls don't count either, because automatic payment settles them.
pub(super) fn automatic_activation_would_ask(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
    gates: &ManaActivationGates,
) -> bool {
    later_instructions_could_ask(source_id, ability, gates)
        && asks_on_a_copy(state, player, source_id, ability)
}

/// The exact half of [`automatic_activation_would_ask`]: use the ability on a copy of the game
/// and see whether it stops after its mana.
pub(super) fn asks_on_a_copy(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
) -> bool {
    // CR 605.3b: the mana part of the cost is paid by other sources and changes nothing the
    // later instructions read. The other parts are really paid, because those instructions
    // can read the result (a depletion land's last counter).
    let mut tried = ability.clone();
    tried.cost = ability.cost.as_ref().and_then(without_mana_components);
    super::perf_counters::record_state_clone_for_legality();
    let mut copy = state.clone();
    copy.pending_cast = None;
    copy.pending_replacement = None;
    copy.pending_cost_move_resume = None;
    copy.unasked_mana_tail = None;
    copy.set_waiting_for(WaitingFor::Priority { player });
    resolve_mana_ability(&mut copy, source_id, player, &tried, &mut Vec::new(), None).is_ok()
        && copy.has_produced_mana_root()
}

/// CR 608.2c: the instructions of a mana ability that follow its production.
pub(super) fn instructions_after_mana(ability: &AbilityDefinition) -> Option<&AbilityDefinition> {
    let production = std::iter::successors(Some(ability), |node| node.sub_ability.as_deref())
        .find(|node| matches!(&*node.effect, Effect::Mana { .. }));
    production.unwrap_or(ability).sub_ability.as_deref()
}

/// CR 608.2d + CR 616.1: whether an instruction after this ability's mana could stop for a
/// question on the board of `gates`. Copies nothing. `true` only means that the ability has to
/// be tried on a copy ([`asks_on_a_copy`]); `false` is exact.
pub(super) fn later_instructions_could_ask(
    source_id: ObjectId,
    ability: &AbilityDefinition,
    gates: &ManaActivationGates,
) -> bool {
    let Some(later) = instructions_after_mana(ability) else {
        return false;
    };
    // CR 614.1a: "instead" mana directly after the root is swapped into the root or dropped
    // before anything resolves (`apply_condition_instead_mana_swap`), so it is never a later
    // instruction itself. Anywhere else it stays in the chain.
    let replaces_root = matches!(&*ability.effect, Effect::Mana { .. })
        && matches!(&*later.effect, Effect::Mana { target: None, .. })
        && matches!(
            later.condition,
            Some(AbilityCondition::ConditionInstead { .. })
        );
    if replaces_root && happens_once(later) {
        return has_choice_of_its_own(later)
            || [&later.sub_ability, &later.else_ability]
                .into_iter()
                .flatten()
                .any(|next| instructions_could_ask(source_id, next, gates));
    }
    instructions_could_ask(source_id, later, gates)
}

fn instructions_could_ask(
    source_id: ObjectId,
    instructions: &AbilityDefinition,
    gates: &ManaActivationGates,
) -> bool {
    std::iter::successors(Some(instructions), |node| node.sub_ability.as_deref()).any(|node| {
        has_choice_of_its_own(node)
            || effect_could_ask(source_id, node, gates)
            || node
                .else_ability
                .as_deref()
                .is_some_and(|other| instructions_could_ask(source_id, other, gates))
    })
}

/// Whether the instruction asks for something before or besides its effect.
fn has_choice_of_its_own(node: &AbilityDefinition) -> bool {
    node.optional
        || node.optional_for.is_some()
        || node.unless_pay.is_some()
        || node.modal.is_some()
        || node.multi_target.is_some()
        || node.distribute.is_some()
        || node.repeat_until.is_some()
        || node.target_choice_timing != crate::types::ability::TargetChoiceTiming::Stack
}

fn happens_once(node: &AbilityDefinition) -> bool {
    node.player_scope.is_none() && node.repeat_for.is_none()
}

fn effect_could_ask(
    source_id: ObjectId,
    node: &AbilityDefinition,
    gates: &ManaActivationGates,
) -> bool {
    match &*node.effect {
        // CR 611.2a + CR 603.7a: these only record a continuous effect, a delayed trigger or a
        // gap in the card's support. Their resolvers make no event that could be replaced and
        // set no prompt, so there is nothing to ask until later.
        Effect::GenericEffect { .. }
        | Effect::CreateDelayedTrigger { .. }
        | Effect::Unimplemented { .. } => !happens_once(node),
        Effect::Sacrifice {
            target: TargetFilter::SelfRef,
            count: SacrificeSelection::Count(QuantityExpr::Fixed { value: 1 }),
            ..
        } => !happens_once(node) || own_sacrifice_could_ask(source_id, gates),
        Effect::RollDie { results, .. } => {
            !results.is_empty() || amount_could_ask(source_id, gates)
        }
        Effect::DealDamage { .. }
        | Effect::DamageAll { .. }
        | Effect::DamageEachPlayer { .. }
        | Effect::GainLife { .. }
        | Effect::LoseLife { .. }
        | Effect::PutCounter { .. }
        | Effect::PutCounterAll { .. }
        | Effect::RemoveCounter { .. } => amount_could_ask(source_id, gates),
        Effect::Mana {
            produced:
                ManaProduction::Fixed { .. }
                | ManaProduction::Colorless { .. }
                | ManaProduction::Mixed { .. },
            ..
        } => gates.tail_replacements().mana || amount_could_ask(source_id, gates),
        // An effect missing from this list costs a copy and never changes the answer.
        _ => true,
    }
}

/// CR 616.1: whether an effect could compete for the events of a roll, damage, life or counter
/// instruction. The protection is asked about for each source, because it can depend on it.
fn amount_could_ask(source_id: ObjectId, gates: &ManaActivationGates) -> bool {
    let state = gates.state;
    let source = state.objects.get(&source_id);
    gates.tail_replacements().amounts
        || state.players.iter().any(|player| {
            !super::static_abilities::all_preventing_player_protection_qualities(
                state,
                player.id,
                Some(source_id),
                source.map(|object| object.incarnation),
                source.map(|object| object.name.as_str()),
            )
            .is_empty()
        })
}

/// CR 616.1 + CR 701.21a: whether sacrificing the source could stop for a question. The causes
/// of `replacement::zone_move_may_pause`, with the replacements read once for the whole board; a
/// cause added there belongs here too. Only a finality counter (CR 122.1h) is left out: alone it
/// asks nothing, and an effect that competes with it is counted here. CR 731.3: the parts of a
/// merged permanent move one by one.
fn own_sacrifice_could_ask(source_id: ObjectId, gates: &ManaActivationGates) -> bool {
    gates.tail_replacements().graveyard_moves
        || gates.state.has_post_replacement_drain()
        || gates
            .state
            .objects
            .get(&source_id)
            .is_some_and(|source| !source.merged_components.is_empty())
}

impl TailReplacements {
    fn of(state: &GameState) -> Self {
        #[cfg(feature = "test-support")]
        super::perf_counters::record_mana_tail_replacement_walk();
        let mut found = TailReplacements {
            amounts: false,
            mana: false,
            graveyard_moves: false,
        };
        for definition in
            functioning_replacements(state).chain(state.pending_damage_replacements.iter())
        {
            match definition.event {
                ReplacementEvent::RollDice
                | ReplacementEvent::DamageDone
                | ReplacementEvent::DealtDamage
                | ReplacementEvent::GainLife
                | ReplacementEvent::LoseLife
                | ReplacementEvent::LifeReduced
                | ReplacementEvent::PayLife
                | ReplacementEvent::AddCounter
                | ReplacementEvent::RemoveCounter => found.amounts = true,
                ReplacementEvent::ProduceMana => found.mana = true,
                // The events a zone change can be replaced through. The destination leaves out
                // these lands' own "enters with counters".
                ReplacementEvent::ChangeZone
                | ReplacementEvent::Moved
                | ReplacementEvent::Counter
                | ReplacementEvent::Attached => {
                    found.graveyard_moves |= definition
                        .destination_zone
                        .is_none_or(|zone| zone == Zone::Graveyard);
                }
                // No instruction judged by these flags makes an event looked up under these
                // (`replacement_event_keys_for_event`).
                ReplacementEvent::Destroy
                | ReplacementEvent::Discard
                | ReplacementEvent::Draw
                | ReplacementEvent::DrawCards
                | ReplacementEvent::TurnFaceUp
                | ReplacementEvent::CreateToken
                | ReplacementEvent::Tap
                | ReplacementEvent::Untap
                | ReplacementEvent::Mill
                | ReplacementEvent::SearchFound
                | ReplacementEvent::Scry
                | ReplacementEvent::CoinFlip
                | ReplacementEvent::Transform
                | ReplacementEvent::Explore
                | ReplacementEvent::Connive
                | ReplacementEvent::AssembleContraption
                | ReplacementEvent::BeginPhase
                | ReplacementEvent::BeginTurn
                | ReplacementEvent::Cascade
                | ReplacementEvent::CopySpell
                | ReplacementEvent::DeclareBlocker
                | ReplacementEvent::GameLoss
                | ReplacementEvent::GameWin
                | ReplacementEvent::Learn
                | ReplacementEvent::LoseMana
                | ReplacementEvent::PlanarDiceResult
                | ReplacementEvent::Planeswalk
                | ReplacementEvent::Proliferate
                | ReplacementEvent::Other(_) => {}
            }
        }
        found
    }
}

/// `cost` without the mana to pay; `None` when nothing else is left.
fn without_mana_components(cost: &AbilityCost) -> Option<AbilityCost> {
    let mut costs = mana_ability_cost_components(cost);
    costs.retain(|component| !matches!(component, AbilityCost::Mana { .. }));
    match costs.len() {
        0 => None,
        1 => costs.pop(),
        _ => Some(AbilityCost::Composite { costs }),
    }
}

/// CR 605.3a + CR 605.3b + CR 608.2c: a mana ability activated while another
/// spell or ability is resolving (to pay a cost it asks for) resolves inline. It is not
/// a new resolution of that outer ability, so the outer resolution's own
/// "that color" (`named_color_this_resolution`) must survive it: the inline
/// chain starts with a fresh slot (its depth-zero entry resets it, and a color
/// it names stays its own) and the outer value is restored afterwards.
fn run_inline_mana_subresolution<T>(
    state: &mut GameState,
    run: impl FnOnce(&mut GameState) -> T,
) -> T {
    let outer_named_color = state.named_color_this_resolution.take();
    state.mana_subresolution_depth += 1;
    let result = run(state);
    state.mana_subresolution_depth -= 1;
    state.named_color_this_resolution = outer_named_color;
    result
}

pub(super) fn contains_duplicate_object_id(ids: &[ObjectId]) -> bool {
    ids.iter()
        .enumerate()
        .any(|(index, id)| ids[index + 1..].contains(id))
}

#[allow(clippy::too_many_arguments)]
fn pay_mana_ability_cost_with_choices<I, J, L>(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_index: Option<usize>,
    cost: &Option<AbilityCost>,
    enclosing_cost: Option<&AbilityCost>,
    events: &mut Vec<GameEvent>,
    chosen_tappers: &mut I,
    chosen_discards: &mut J,
    chosen_sacrificed_battlefield: &mut L,
    chosen_hybrid_payment: Option<&[ManaType]>,
    pinned_pool_units: &[ManaPipId],
    chosen_counter_count: Option<u32>,
    cost_removed_counters: &mut Option<u32>,
    chosen_x: Option<u32>,
    excluded_sources: &HashSet<ObjectId>,
    sub_cost_demand: Option<&mana_payment::ColorDemand>,
    parent: Option<&ManaAbilityCostParent>,
) -> Result<ManaAbilityCostComponentProgress, EngineError>
where
    I: Iterator<Item = ObjectId>,
    J: Iterator<Item = ObjectId>,
    L: Iterator<Item = ObjectId>,
{
    refuse_cost_consuming_reserved_source(state, source_id, cost)?;
    let granter = activated_ability_granting_object(state, source_id, ability_index);

    match cost {
        Some(AbilityCost::Tap) => tap_source(state, player, source_id, events)?,
        // CR 605.3a + CR 601.2h: Top-level mana sub-cost (e.g. hypothetical
        // `{R}: Add {G}{G}`). Composite costs route through the Composite arm.
        Some(AbilityCost::Mana { cost }) => {
            match pay_mana_sub_cost(
                state,
                source_id,
                player,
                ability_index,
                cost,
                chosen_hybrid_payment,
                pinned_pool_units,
                events,
                excluded_sources,
                sub_cost_demand,
                parent,
            )? {
                ManaAbilityCostComponentProgress::Complete => {}
                paused @ ManaAbilityCostComponentProgress::HandedToReplacement { .. } => {
                    return Ok(paused)
                }
            }
        }
        // CR 605.1a (2026 amendment): unreachable by construction — an activated
        // ability whose cost moves a card to or from a library is no longer a mana
        // ability, so no `Mill` cost reaches this payer. Retained rather than
        // deleted because the `match` over `AbilityCost` is exhaustive and this is
        // the shared mana-ability cost payer; deleting the arm would require
        // inventing an error path for a case the classifier already prevents. If
        // `is_mana_ability` is ever relaxed, this arm is already correct.
        // CR 701.17a: mill puts cards from the top of a library into a graveyard.
        Some(AbilityCost::Mill { count }) => mill_for_mana_cost(state, player, *count, events)?,
        Some(AbilityCost::PayLife { amount }) => {
            // CR 119.4 + CR 903.4: QuantityExpr resolves against the activator's
            // current state (e.g. commander color identity count).
            let resolved =
                super::quantity::resolve_quantity(state, amount, player, source_id).max(0) as u32;
            match pay_life_cost(state, player, resolved, events)? {
                ManaAbilityCostComponentProgress::Complete => {}
                paused @ ManaAbilityCostComponentProgress::HandedToReplacement { .. } => {
                    return Ok(paused)
                }
            }
        }
        Some(AbilityCost::TapCreatures {
            requirement,
            filter,
            direction,
        }) => {
            // CR 605.1a + CR 701.26a + CR 701.26b: fixed-count and X-sentinel
            // forms are valid mana-ability tap/untap costs; the direction
            // selects which cost action pays each selected object.
            let count = requirement.fixed_count().ok_or_else(|| {
                EngineError::InvalidAction("Mana ability tap cost must have a bound count".into())
            })?;
            // CR 107.5 / CR 107.6 + CR 118.3: source commitment comes from the
            // enclosing ability cost, not the flattened leaf, so a composite
            // `{T}`+Tap or `{Q}`+Untap cost cannot let the source satisfy both.
            let exclude_source = enclosing_cost.is_some_and(|whole| {
                super::casting::tap_creatures_cost_excludes_source(
                    state, source_id, whole, *direction,
                )
            });
            for _ in 0..count {
                let chosen_id = chosen_tappers.next().ok_or_else(|| {
                    EngineError::InvalidAction(
                        "Missing tapped creature selection for mana ability".to_string(),
                    )
                })?;
                tap_selected_creature_for_mana_cost(
                    state,
                    source_id,
                    player,
                    chosen_id,
                    filter,
                    granter,
                    exclude_source,
                    *direction,
                    events,
                )?;
            }
        }
        Some(AbilityCost::Discard {
            count,
            filter,
            selection,
            self_scope,
        }) => {
            if selection.is_random() {
                return Err(EngineError::InvalidAction(
                    "Unsupported random discard cost for mana ability".to_string(),
                ));
            }
            if self_scope.is_source_card() {
                refuse_deferred_spell_object(state, source_id, "This source")?;
                match crate::game::effects::discard::discard_as_cost(
                    state, source_id, player, events,
                ) {
                    crate::game::effects::discard::DiscardOutcome::Complete => {}
                    crate::game::effects::discard::DiscardOutcome::NeedsReplacementChoice(_) => {}
                }
            } else {
                let resolved = super::quantity::resolve_quantity(state, count, player, source_id)
                    .max(0) as usize;
                for _ in 0..resolved {
                    let chosen_id = chosen_discards.next().ok_or_else(|| {
                        EngineError::InvalidAction(
                            "Missing discarded card selection for mana ability".to_string(),
                        )
                    })?;
                    discard_selected_card_for_mana_cost(
                        state,
                        source_id,
                        player,
                        chosen_id,
                        filter.as_ref(),
                        granter,
                        events,
                    )?;
                }
            }
        }
        // CR 118.3 + CR 605.3b: Self-sacrifice mana ability costs are paid
        // atomically before mana production. This is the Treasure / Eldrazi
        // Spawn / Lotus Petal shape.
        Some(AbilityCost::Sacrifice(cost))
            if matches!(cost.target, TargetFilter::SelfRef)
                && cost.requirement == crate::types::ability::SacrificeRequirement::count(1) =>
        {
            refuse_deferred_spell_object(state, source_id, "This source")?;
            // CR 118.3: the general bar was evaluated by
            // object_cant_be_sacrificed_by; only the CantPayCost half runs here.
            if super::static_abilities::player_cant_pay_sacrifice_cost(state, player, source_id)
                || super::static_abilities::object_cant_be_sacrificed_by(state, player, source_id)
            {
                return Err(EngineError::ActionNotAllowed(
                    "Cannot sacrifice this permanent as a cost".to_string(),
                ));
            }
            match sacrifice::sacrifice_permanent(state, source_id, player, events)? {
                sacrifice::SacrificeOutcome::Complete => {}
                sacrifice::SacrificeOutcome::Prohibited => {
                    return Err(EngineError::ActionNotAllowed(
                        "Cannot sacrifice this permanent as a cost".to_string(),
                    ));
                }
                sacrifice::SacrificeOutcome::NeedsReplacementChoice(_) => {
                    return Err(EngineError::InvalidAction(
                        "Mana ability sacrifice replacement pause must be owned by the activation cursor"
                            .to_string(),
                    ));
                }
            }
        }
        // CR 117.1 + CR 118.3 + CR 605.3b: Non-self sacrifice-from-battlefield
        // as a mana ability cost (Phyrexian Altar class). The interactive flow
        // has already captured the chosen permanents; verify each is still
        // legal and route through the sacrifice replacement pipeline.
        Some(AbilityCost::Sacrifice(cost))
            if !matches!(cost.target, TargetFilter::SelfRef)
                && cost.requirement.fixed_count().is_some() =>
        {
            let count = cost.requirement.fixed_count().expect("guarded above");
            let target = &cost.target;
            for _ in 0..count {
                let chosen_id = chosen_sacrificed_battlefield.next().ok_or_else(|| {
                    EngineError::InvalidAction(
                        "Missing sacrificed permanent selection for mana ability".to_string(),
                    )
                })?;
                if matches!(
                    sacrifice_selected_permanent_for_mana_cost(
                        state, source_id, player, chosen_id, target, granter, events,
                    )?,
                    sacrifice::SacrificeOutcome::NeedsReplacementChoice(_)
                ) {
                    return Err(EngineError::InvalidAction(
                        "Mana ability sacrifice replacement pause must be owned by the activation cursor"
                            .to_string(),
                    ));
                }
            }
        }
        Some(AbilityCost::Exile { .. }) => {
            return Err(EngineError::InvalidAction(
                "Mana ability exile costs must be paid by the activation cursor".to_string(),
            ));
        }
        // CR 605.2 + CR 701.59: Bare collect-evidence mana-ability cost. The
        // exile already happened interactively via the `CollectEvidenceChoice`
        // resume; no-op so the cost is neither re-paid nor errored.
        Some(AbilityCost::CollectEvidence { .. }) => {}
        // CR 107.3a/.3c + CR 702.179f: Bare `Pay X speed` mana-ability cost
        // (Chicago Loop). Concretize the announced X into a Fixed cost, then
        // delegate to the single-authority cost payer.
        Some(AbilityCost::PaySpeed { amount }) => {
            let cost = match chosen_x {
                Some(x) => AbilityCost::PaySpeed {
                    amount: QuantityExpr::Fixed { value: x as i32 },
                },
                None => AbilityCost::PaySpeed {
                    amount: amount.clone(),
                },
            };
            if matches!(
                super::costs::pay_ability_cost_for_activation(
                    state,
                    player,
                    source_id,
                    &cost,
                    ability_index,
                    cost_removed_counters,
                    events,
                )?,
                super::costs::PaymentOutcome::Paused { .. }
            ) {
                return Err(EngineError::InvalidAction(
                    "Mana ability replacement pause must be owned by the activation cursor"
                        .to_string(),
                ));
            }
        }
        // Self-contained components (Untap, Exert, PayEnergy, self-ReturnToHand,
        // non-draw EffectCost) delegate to the single-authority cost payer.
        Some(c) if is_self_contained_mana_subcost(c) => {
            if matches!(
                super::costs::pay_ability_cost_for_activation(
                    state,
                    player,
                    source_id,
                    c,
                    ability_index,
                    cost_removed_counters,
                    events,
                )?,
                super::costs::PaymentOutcome::Paused { .. }
            ) {
                return Err(EngineError::InvalidAction(
                    "Mana ability replacement pause must be owned by the activation cursor"
                        .to_string(),
                ));
            }
        }
        // CR 601.2b: Standalone RemoveCounter-on-self mana-ability cost
        // (Pentad Prism, Crystalline Crawler, Druids' Repository class).
        Some(AbilityCost::RemoveCounter {
            count,
            counter_type,
            target: None,
            ..
        }) => {
            let count = match *count {
                // CR 107.3a (literal "Remove X counters", e.g. Saltcrusted
                // Steppe) and CR 107.1c (literal "any number of" counters, e.g.
                // Pentad Prism) are two distinct rules with two distinct Oracle
                // phrasings, but both require a player-chosen count announced
                // before costs are paid, so both sentinels read that one
                // pre-announced value here. `is_chosen_remove_counter_cost_count`
                // is the single predicate for "this sentinel needs a choice" —
                // do not re-derive the equivalence by matching both sentinels
                // in an `|` arm, which would imply they share one rule.
                count if is_chosen_remove_counter_cost_count(count) => {
                    let announced = chosen_counter_count.ok_or_else(|| {
                        EngineError::InvalidAction(
                            "Missing counter count for mana ability".to_string(),
                        )
                    })?;
                    // CR 118.3 + CR 601.2h: a player can't pay a cost without
                    // the resources to pay it in full. The prompt gate already
                    // reserves overlapping earlier leaves' announced amounts
                    // when sizing this leaf's `max`
                    // (`next_unchosen_remove_counter_leaf_bounds`), so this is a
                    // defense-in-depth re-check against the object's CURRENT
                    // counters at the moment of payment — `remove_counters_for_mana_cost`
                    // would otherwise silently pay LESS than announced via its
                    // `available.min` clamp (which exists for the unrelated
                    // "remove all" semantics), rather than refusing an
                    // impossible aggregate.
                    let available =
                        removable_counter_count_for_mana_cost(state, source_id, counter_type);
                    if announced > available {
                        return Err(EngineError::InvalidAction(
                            "Cannot pay counter-removal cost: insufficient counters remaining"
                                .to_string(),
                        ));
                    }
                    announced
                }
                REMOVE_COUNTER_COST_ALL => {
                    removable_counter_count_for_mana_cost(state, source_id, counter_type)
                }
                count => count,
            };
            let removals =
                plan_counter_removals_for_mana_cost(state, source_id, counter_type, count);
            // CR 605.3b + CR 602.2b + CR 601.2h: the mana ability's production
            // reads the count actually removed, credited to this activation's
            // own cursor ledger (`produce_mana_from_ability`). CR 616.1: a
            // removal waiting on a replacement choice is handed to the cursor,
            // which settles it on resume.
            if let super::costs::CounterCostRemovalProgress::AwaitingReplacementChoice(paused) =
                super::costs::pay_counter_cost_removals(
                    state,
                    removals,
                    Some(cost_removed_counters),
                    None,
                    events,
                )
            {
                return Ok(ManaAbilityCostComponentProgress::HandedToReplacement {
                    remaining_life_payments: Vec::new(),
                    counter_removal: Some(Box::new(paused)),
                    choice_player: None,
                });
            }
        }
        Some(other) => {
            return Err(EngineError::InvalidAction(format!(
                "Unsupported mana ability cost: {other:?}"
            )));
        }
        None => {}
    }

    Ok(ManaAbilityCostComponentProgress::Complete)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ManaAbilityCostComponentProgress {
    Complete,
    /// CR 118.3b + CR 119.4 + CR 616.1: the component is paid, but its payment
    /// is waiting on the replacement pipeline, which now owns delivering it: a
    /// life payment whose replacement is still ordering or running its
    /// interactive post-effect, or a mana sub-cost whose mana is spent and whose
    /// Phyrexian life (`remaining_life_payments` is the unpaid suffix) paused
    /// the same way. Resuming continues after the component rather than paying
    /// it again. A payment that pauses before it spends anything (a nested
    /// source's own cost) never reaches here: that child parks its own cursor.
    /// `counter_removal` is a counter-removal component whose current removal
    /// waits on a replacement choice (CR 118.11): the cursor settles it by
    /// measurement on resume and then pays its later removals.
    HandedToReplacement {
        remaining_life_payments: Vec<u32>,
        counter_removal: Option<Box<PausedCounterCostRemoval>>,
        choice_player: Option<PlayerId>,
    },
}

/// CR 118.10 + CR 601.2g-h: whether this mana ability's cost removes `source_id`
/// from its current zone (sacrifice, return to hand, exile, discard), which
/// would make any pending cast reservation on `source_id` unpayable at commit.
fn cost_removes_self_from_zone(cost: &Option<AbilityCost>) -> bool {
    cost_removes_self_from_battlefield(cost)
        || cost_has_component(cost, |c| {
            matches!(
                c,
                AbilityCost::Exile {
                    filter: Some(TargetFilter::SelfRef),
                    ..
                }
            ) || matches!(
                c,
                AbilityCost::Discard { self_scope, .. } if self_scope.is_source_card()
            )
        })
}

fn cost_consumes_reserved_source(
    state: &GameState,
    source_id: ObjectId,
    cost: &Option<AbilityCost>,
) -> bool {
    source_consuming_reservation(state, source_id, cost).is_some()
}

/// The pending spell's hold on `source_id` that this mana ability's cost would
/// break by removing the source from its zone.
fn source_consuming_reservation(
    state: &GameState,
    source_id: ObjectId,
    cost: &Option<AbilityCost>,
) -> Option<DeferredObjectReservation> {
    deferred_spell_object_reservation(state, source_id)
        .filter(|_| cost_removes_self_from_zone(cost))
}

/// CR 118.10 + CR 601.2g: refuse a mana ability whose cost would remove a
/// source the pending spell holds.
fn refuse_cost_consuming_reserved_source(
    state: &GameState,
    source_id: ObjectId,
    cost: &Option<AbilityCost>,
) -> Result<(), EngineError> {
    match source_consuming_reservation(state, source_id, cost) {
        Some(reservation) => Err(EngineError::ActionNotAllowed(
            reservation.refusal("This source"),
        )),
        None => Ok(()),
    }
}

/// CR 605.1a + CR 701.17a-b: Pay a `Mill` cost component of a mana ability by
/// milling `count` cards from the activating player's library into their
/// graveyard. Routes through the replacement pipeline (mirroring `mill::resolve`
/// and the rad-counter handler) so graveyard-redirect replacements (Rest in
/// Peace / Leyline of the Void) apply and "a card was put into a graveyard"
/// triggers see the milled cards.
///
/// Millikin (`{T}, Mill a card: Add {C}`) **was** the canonical case and is no
/// longer a mana ability under CR 605.1a's 2026 library criterion, so this
/// function is unreachable from the mana fast path — see the
/// `Some(AbilityCost::Mill { .. })` arm of the mana-ability cost payer above,
/// which records why the arm is retained rather than deleted. The mill mechanics
/// below remain correct for a relaxed classifier or a future non-library mill
/// cost.
fn mill_for_mana_cost(
    state: &mut GameState,
    player: PlayerId,
    count: u32,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let proposed = crate::types::proposed_event::ProposedEvent::Mill {
        player_id: player,
        count,
        destination: Zone::Graveyard,
        applied: Default::default(),
    };
    match super::replacement::replace_event(state, proposed, events) {
        super::replacement::ReplacementResult::Execute(event) => {
            // CR 616.1: a per-card `Moved` ordering choice parks the prompt
            // (`state.waiting_for` left set, tail in the active BatchDelivery frame);
            // bail like `mill::resolve` does so the surfaced prompt is not
            // clobbered. The parked activation resumes the remaining cost
            // components and mana production.
            if !super::effects::mill::apply_mill_after_replacement(state, event, events).map_err(
                |e| EngineError::InvalidAction(format!("Mill cost could not be paid: {e:?}")),
            )? {
                return Ok(());
            }
        }
        // CR 701.17b: "mill as many as you can" — a fully replaced-away or empty
        // library still pays the cost (milling zero cards is legal).
        super::replacement::ReplacementResult::Prevented => {}
        super::replacement::ReplacementResult::NeedsChoice(choosing_player) => {
            state.set_waiting_for(super::replacement::replacement_choice_waiting_for(
                choosing_player,
                state,
            ));
        }
    }
    Ok(())
}

/// Single-authority delegation gate: self-contained mana-ability cost components
/// (non-interactive, non-mana, non-tap, no `chosen_*` selection) that the
/// activated-ability cost payer (`super::costs::pay_ability_cost`) already
/// resolves correctly. Routing these through that one authority — rather than
/// duplicating each CR-annotated body here — keeps replacement routing and rule
/// annotations in a single place (CLAUDE.md: "single authority for ability
/// costs"). Covers Untap ({Q}, Pili-Pala), Exert (Arena of Glory / Oasis
/// Ritualist), PayEnergy (Aether Hub class), self-`ReturnToHand` (Grinning
/// Ignus), and `EffectCost` put-counter-on-self (Wall of Roots).
///
/// `PaySpeed` is deliberately excluded: Chicago Loop's `Pay X speed: Add X mana`
/// couples a player-announced X to both cost and effect (CR 601.2b), which the
/// non-announcing delegation path cannot express — it is handled on its own.
///
/// `CollectEvidence` is also deliberately excluded: Cryptex's `Collect evidence 3`
/// is paid interactively via the `CollectEvidenceChoice` prompt that
/// `advance_mana_ability_activation` surfaces before mana production (CR 701.59),
/// so it is a no-op in the cost-payment match rather than a delegated payment.
///
/// A draw `EffectCost` is excluded. CR 605.3b: a mana ability resolves
/// immediately, so a delegated component may pause only when the cost payer
/// leaves the activation's `Cast` cost-move root for this cursor to adopt (the
/// self-`ReturnToHand` move does). The `Draw` leg pauses on a replacement choice
/// (Dredge) with no such root. It is also never part of a mana ability: CR 605.1a
/// disqualifies any ability whose cost moves a card from a library, so
/// `is_mana_ability` already rejects it and this exclusion keeps a direct
/// resolution call from reaching the delegated payer. A refused component falls
/// through to the cost payer's "Unsupported mana ability cost" error.
///
/// An `EffectCost` that puts chosen cards into the library is excluded too: it
/// needs the payer's choice, and CR 605.1a likewise disqualifies its ability.
///
/// So is one that puts counters on a permanent the payer chooses.
///
/// The self put-counter `EffectCost` stays admitted because Wall of Roots pays
/// through it, but it does not yet meet that contract: a CR 616.1 replacement
/// choice on its counter placement pauses without a `Cast` root.
fn is_self_contained_mana_subcost(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::EffectCost { effect } => {
            !matches!(effect.as_ref(), Effect::Draw { .. })
                && cost.chosen_cards_to_library_cost().is_none()
                && cost.counters_on_chosen_permanent_cost().is_none()
        }
        AbilityCost::Untap
        | AbilityCost::Exert
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::ReturnToHand {
            filter: Some(TargetFilter::SelfRef),
            ..
        } => true,
        // CR 122.1 + CR 601.2b: Pentad Prism / Everflowing Chalice — bare
        // self-RemoveCounter mana-ability costs (no tap) delegate to the
        // activated-ability cost payer. "Remove any number" stays on the
        // interactive mana-ability path in `advance_mana_ability_activation`.
        AbilityCost::RemoveCounter {
            target: None,
            count,
            ..
        } => !crate::types::ability::is_chosen_remove_counter_cost_count(*count),
        _ => false,
    }
}

fn pay_life_cost(
    state: &mut GameState,
    player: PlayerId,
    amount: u32,
    events: &mut Vec<GameEvent>,
) -> Result<ManaAbilityCostComponentProgress, EngineError> {
    // CR 118.3 + CR 119.4 + CR 119.8: Delegate to the single-authority helper
    // so mana-ability life costs honor the replacement pipeline and the
    // CantLoseLife lock identically to every other pay-life path.
    match life_costs::pay_life_as_cast_or_activation_cost(state, player, amount, events) {
        PayLifeCostResult::Paid { .. } => Ok(ManaAbilityCostComponentProgress::Complete),
        // CR 118.3b + CR 616.1: in both deferred outcomes the life-loss event
        // belongs to the replacement pipeline, which delivers it, exactly as
        // the cast path treats them (`DeferredLifeCostResume::Cast`).
        PayLifeCostResult::PaidWithDeferredSubstitution { .. } => {
            Ok(ManaAbilityCostComponentProgress::HandedToReplacement {
                remaining_life_payments: Vec::new(),
                counter_removal: None,
                choice_player: None,
            })
        }
        PayLifeCostResult::DeferredReplacementChoice { choice_player, .. } => {
            Ok(ManaAbilityCostComponentProgress::HandedToReplacement {
                remaining_life_payments: Vec::new(),
                counter_removal: None,
                choice_player: Some(choice_player),
            })
        }
        PayLifeCostResult::InsufficientLife | PayLifeCostResult::Prohibited => Err(
            EngineError::ActionNotAllowed("Cannot pay life cost for mana ability".to_string()),
        ),
    }
}

/// CR 605.3a + CR 605.1a: Extract the nested `ManaCost` from an ability cost
/// that contains a mana sub-cost (either at top level or inside a Composite).
/// Returns `None` for costs with no mana payment component.
pub(crate) fn mana_sub_cost_of(cost: &Option<AbilityCost>) -> Option<&ManaCost> {
    match cost {
        Some(AbilityCost::Mana { cost }) => Some(cost),
        Some(AbilityCost::Composite { costs }) => costs.iter().find_map(|c| match c {
            AbilityCost::Mana { cost } => Some(cost),
            _ => None,
        }),
        _ => None,
    }
}

/// CR 605.3a + CR 605.3b: True iff this cost resolves with NO player prompt once
/// the produced color is pre-chosen — i.e. it hits none of the five interactive
/// cost gates that `advance_mana_ability_activation` checks before producing
/// mana (discard, tap-creatures, non-self exile, non-self sacrifice, and the
/// mana sub-cost handled by `find_*`/`mana_sub_cost_of` directly above/below).
/// This is the eligibility gate for bulk activation: only such sources can be
/// batched behind a single shared color decision (CR 605.3b — no stack, resolves
/// immediately).
///
/// Deny-by-default whitelist — only `Tap`, self-sacrifice (`SelfRef`, the
/// Treasure/Gold cost shape), and `Composite`s built solely from those qualify.
/// Every other cost variant — including any added later — is treated as
/// choice-bearing and excluded, so a new interactive cost can never silently
/// become batchable. Kept beside the gate matchers so the whitelist stays in
/// lockstep if a sixth gate is introduced.
fn cost_resolves_without_choice(cost: &Option<AbilityCost>) -> bool {
    cost.as_ref().is_none_or(cost_component_choice_free)
}

/// CR 605.3a: True iff a single cost node resolves with no player prompt. The
/// full-tree building block behind [`cost_resolves_without_choice`]: a
/// `Composite` qualifies only when **every** component qualifies, so a
/// self-sacrifice component sitting beside a choice-bearing sibling (Lion's Eye
/// Diamond's `Discard`) is correctly rejected. Shared with
/// `mana_sources::has_unambiguous_self_sacrifice_component` so the auto-tap
/// eligibility gate applies the identical whole-tree invariant rather than a
/// per-component `any` match.
pub(crate) fn cost_component_choice_free(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::Tap => true,
        AbilityCost::Sacrifice(cost)
            if matches!(cost.target, TargetFilter::SelfRef)
                && cost.requirement == crate::types::ability::SacrificeRequirement::count(1) =>
        {
            true
        }
        AbilityCost::Composite { costs } => costs.iter().all(cost_component_choice_free),
        _ => false,
    }
}

/// CR 605.3a: The controller's *other* permanents that could be activated for
/// the same `SingleColor` mana choice — identical ability definition, choice-
/// free cost, and currently activatable (untapped, on the battlefield, not
/// summoning-sick, via the shared `mana_ability_ready_without_simulation` gate).
/// These are the sources `GameAction::ChooseManaColor` may bulk-activate with the
/// chosen color. `exclude` is the just-activated source (already cost-paid, so
/// omitted). Sorted by id for deterministic ordering across the WASM/multiplayer
/// boundary.
///
/// CR 605.3b + CR 608.2d: none when a later instruction might ask a player something. Each
/// such source is used on its own. A roll counts as soon as an effect changes it, because
/// whether it ties isn't known before the dice are rolled.
fn batch_eligible_siblings(
    state: &GameState,
    player: PlayerId,
    exclude: ObjectId,
    ability_def: &AbilityDefinition,
) -> Vec<ObjectId> {
    // A permanent may carry the same ability definition more than once (granted by
    // multiple Auras/effects). Checking only the first matching index would wrongly
    // reject the source when that copy is unavailable (e.g. a once-each-turn
    // restriction) while a later identical copy is ready, so test whether *any*
    // matching ability index is ready.
    let mut siblings: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter_map(|id| {
            let obj = state.objects.get(&id)?;
            (id != exclude
                && obj.controller == player
                && obj.abilities.iter().enumerate().any(|(index, ability)| {
                    ability == ability_def
                        && !cost_consumes_reserved_source(state, id, &ability_def.cost)
                        && mana_ability_ready_without_simulation(
                            state,
                            player,
                            id,
                            index,
                            ability_def,
                        )
                }))
            .then_some(id)
        })
        .collect();
    siblings.sort_unstable_by_key(|id| id.0);
    // CR 118.3 + CR 601.2g: individually expendable siblings may
    // collectively leave no assignment for a queued exile. A bulk choice
    // consumes a prefix, so only advertise a jointly payable sequence.
    if siblings.len() > 1 && cost_removes_self_from_zone(&ability_def.cost) {
        if let Some(pending) = state
            .pending_cast
            .as_deref()
            .or_else(|| state.waiting_for.pending_cast_ref())
        {
            let mut removed = Vec::new();
            siblings.retain(|&id| {
                removed.push(id);
                if strands_battlefield_exile(state, pending, &removed) {
                    removed.pop();
                    return false;
                }
                true
            });
        }
    }
    // Ask about a sibling: the source that was just used has already paid its cost.
    if siblings.first().is_some_and(|&sibling| {
        later_roll_is_replaced(state, player, ability_def)
            || automatic_activation_would_ask(
                state,
                player,
                sibling,
                ability_def,
                &ManaActivationGates::compute(state),
            )
    }) {
        return Vec::new();
    }
    siblings
}

/// CR 614.1a + CR 706.6: whether a mana ability rolls dice after its mana while an effect
/// would replace a die roll of `player`, who activates it.
fn later_roll_is_replaced(
    state: &GameState,
    player: PlayerId,
    ability: &AbilityDefinition,
) -> bool {
    std::iter::successors(instructions_after_mana(ability), |node| {
        node.sub_ability.as_deref()
    })
    .any(|node| {
        let Effect::RollDie { sides, .. } = &*node.effect else {
            return false;
        };
        let roll = crate::types::proposed_event::ProposedEvent::RollDice {
            player_id: player,
            count: 1,
            sides: *sides,
            ignore_rules: Vec::new(),
            applied: HashSet::new(),
        };
        !super::replacement::find_applicable_replacements(
            state,
            &roll,
            super::replacement::replacement_registry(),
        )
        .is_empty()
    })
}

/// CR 113.6: the replacement effects that function where their object is. A card in a library
/// or a hand has its definitions too, and they do nothing there.
fn functioning_replacements(
    state: &GameState,
) -> impl Iterator<Item = &crate::types::ability::ReplacementDefinition> {
    super::functioning_abilities::active_replacements(state)
        .filter(|(_, object, definition)| {
            super::functioning_abilities::replacement_functions_in_zone(object, definition)
        })
        .map(|(_, _, definition)| definition)
}

/// CR 107.4e + CR 601.2h: Enumerate legal per-hybrid-shard color assignments
/// for a mana-ability mana sub-cost. Each returned vector aligns 1:1 with
/// hybrid shards in `cost` in printed order. A plan is included iff a clone
/// of `pool` can be fully debited when each hybrid shard is pinned to the
/// chosen color.
///
/// For a cost with zero hybrid shards the result is `[vec![]]` when the pool
/// covers the cost (representing the trivial empty-choice plan), or empty
/// when the pool cannot cover. Callers short-circuit the single-plan case
/// into auto-pay.
fn enumerate_hybrid_payment_plans(
    state: &GameState,
    pending: &PendingManaAbility,
    cost: &ManaCost,
    ctx: &PaymentContext<'_>,
) -> Vec<Vec<ManaType>> {
    let pool = &state.players[pending.player.0 as usize].mana_pool;
    // CR 609.4b: Use the same concession for preview and final debit.
    let permission = super::casting::player_mana_spend_permission_for_payment(
        state,
        pending.player,
        Some(pending.source_id),
        Some(ctx),
    );
    let hybrid_pairs = hybrid_shard_pairs(cost);
    let mut plans = Vec::new();
    enumerate_plans_rec(&hybrid_pairs, &mut Vec::new(), &mut |plan| {
        if select_cost_with_plan(
            pool,
            cost,
            plan,
            ctx,
            permission,
            None,
            &pending.pinned_pool_units,
        )
        .is_ok()
        {
            plans.push(plan.to_vec());
        }
    });
    plans
}

/// List the (a, b) color pairs for each hybrid shard in printed order.
/// Only pure hybrid shards (`{W/U}` style) contribute — Phyrexian hybrid
/// shards resolve via the mana-payment life-fallback path and
/// colorless-hybrid (`{C/W}`) defers to the auto-pay preference, which
/// matches how casting treats them.
fn hybrid_shard_pairs(cost: &ManaCost) -> Vec<(ManaType, ManaType)> {
    let ManaCost::Cost { shards, .. } = cost else {
        return Vec::new();
    };
    shards
        .iter()
        .filter_map(|&shard| match mana_payment::shard_to_mana_type(shard) {
            mana_payment::ShardRequirement::Hybrid(a, b) => Some((a, b)),
            _ => None,
        })
        .collect()
}

fn enumerate_plans_rec(
    hybrid_pairs: &[(ManaType, ManaType)],
    chosen: &mut Vec<ManaType>,
    visit: &mut impl FnMut(&[ManaType]),
) {
    let Some((&(first, second), remaining)) = hybrid_pairs.split_first() else {
        visit(chosen);
        return;
    };
    chosen.push(first);
    enumerate_plans_rec(remaining, chosen, visit);
    chosen.pop();
    if first != second {
        chosen.push(second);
        enumerate_plans_rec(remaining, chosen, visit);
        chosen.pop();
    }
}

/// CR 107.4e + CR 601.2h: Select the exact units that pay `cost` using `plan` for hybrid
/// shards. Non-hybrid shards (single, Phyrexian, snow, colorless-hybrid,
/// hybrid-Phyrexian, two-generic-hybrid, X) are routed through the same
/// auto-pay rules the casting flow uses via `mana_payment::pay_from_pool`, but
/// with the hybrid shards already resolved, the plan is unambiguous.
///
/// Implementation: build a scratch cost with hybrid shards rewritten to
/// single-color shards per `plan`, then delegate to the shared selector. This keeps
/// every shard-kind's payment rules in one place.
fn select_cost_with_plan(
    pool: &ManaPool,
    cost: &ManaCost,
    plan: &[ManaType],
    ctx: &PaymentContext<'_>,
    permission: Option<crate::types::mana::ManaSpendPolicy>,
    demand: Option<&mana_payment::ColorDemand>,
    pins: &[ManaPipId],
) -> Result<Vec<crate::types::mana::ManaUnit>, mana_payment::PaymentError> {
    use crate::types::mana::ManaCostShard;
    let ManaCost::Cost { shards, generic } = cost else {
        return Ok(Vec::new());
    };
    let mut plan_cursor = 0usize;
    let rewritten_shards: Vec<ManaCostShard> = shards
        .iter()
        .map(|&shard| match mana_payment::shard_to_mana_type(shard) {
            mana_payment::ShardRequirement::Hybrid(..) => {
                let color = plan[plan_cursor];
                plan_cursor += 1;
                mana_type_to_single_shard(color)
            }
            _ => shard,
        })
        .collect();
    let scratch_cost = ManaCost::Cost {
        shards: rewritten_shards,
        generic: *generic,
    };
    // CR 106.6: Route through the restriction-aware payment path so the
    // player's context (activation or spell) gates eligible mana units.
    // CR 107.4f: Mana-ability sub-cost payment doesn't surface a player-side
    // ShardChoice and is paid implicitly during ability resolution; pass an
    // empty `LifePaymentColors` since K'rrik substitution does not apply to
    // mana abilities' own activation costs in any printed exemplar today.
    mana_payment::select_mana_payment(
        pool,
        &scratch_cost,
        demand,
        Some(ctx),
        permission,
        None,
        crate::types::mana::LifePaymentColors::EMPTY,
        // CR 118.3a: pool units the player directed in the manual window are spent first.
        pins,
    )
    .map(|(spent, _life)| spent)
}

/// Map a `ManaType` to the printed-shard variant that requires exactly that
/// color (used to pin hybrid shards after the player's color choice).
fn mana_type_to_single_shard(color: ManaType) -> crate::types::mana::ManaCostShard {
    use crate::types::mana::ManaCostShard;
    match color {
        ManaType::White => ManaCostShard::White,
        ManaType::Blue => ManaCostShard::Blue,
        ManaType::Black => ManaCostShard::Black,
        ManaType::Red => ManaCostShard::Red,
        ManaType::Green => ManaCostShard::Green,
        ManaType::Colorless => ManaCostShard::Colorless,
    }
}

/// CR 605.3a + CR 602.2b + CR 601.2g-h: Pay a mana sub-cost for an activated
/// mana ability. If `hybrid_plan` is provided, hybrid shards are pinned to the
/// colors chosen by `PayManaAbilityMana` and debited from the current pool.
/// Otherwise, use the shared activation mana-payment building block so the
/// player may activate other mana abilities while paying this activation cost.
#[allow(clippy::too_many_arguments)]
fn pay_mana_sub_cost(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    ability_index: Option<usize>,
    cost: &ManaCost,
    hybrid_plan: Option<&[ManaType]>,
    pins: &[ManaPipId],
    events: &mut Vec<GameEvent>,
    excluded_sources: &HashSet<ObjectId>,
    sub_cost_demand: Option<&mana_payment::ColorDemand>,
    parent: Option<&ManaAbilityCostParent>,
) -> Result<ManaAbilityCostComponentProgress, EngineError> {
    let Some(hybrid_plan) = hybrid_plan else {
        // CR 605.3c: Every source already in `excluded_sources` is an ancestor
        // mana-ability activation that is synchronously suspended on the call
        // stack mid-payment (its cost is still being paid; it has not yet
        // resolved). CR 605.3c ("Once a player begins to activate a mana
        // ability, that ability can't be activated again until it has
        // resolved") applies to each ancestor link individually, so the entire
        // in-flight chain must be excluded from auto-tap — not just `source_id`.
        // Extending the chain here (rather than rebuilding it from
        // `{source_id}`) is what makes a 2-source cross-payment, an N-source
        // chain, or a self-loop terminate instead of recursing infinitely.
        let mut excluded_sources = excluded_sources.clone();
        excluded_sources.insert(source_id);
        // CR 601.2g + CR 605.3b: a sub-cost that funds an outer automatic
        // payment (`sub_cost_demand` is that payment's reserved colours, kept on
        // the cursor across a pause) never chooses its rows on its own: deciding
        // per sub-cost could spend a source a sibling still needs. Inside the
        // live payment it takes the policy that payment published; with no live
        // payment (its parent resumed after a pause) it plans with every row.
        let enclosing_row_policy = state.active_auto_tap_row_policy;
        if sub_cost_demand.is_some() && enclosing_row_policy.is_none() {
            state.active_auto_tap_row_policy =
                Some(super::casting_costs::AutoTapRowPolicy::AllRows);
        }
        let payment = super::casting::pay_ability_mana_cost_excluding_with_parent(
            state,
            player,
            source_id,
            ability_index,
            cost,
            events,
            &excluded_sources,
            sub_cost_demand,
            parent,
        );
        state.active_auto_tap_row_policy = enclosing_row_policy;
        let payment = payment?;
        let choice_player = state
            .pending_replacement
            .is_some()
            .then(|| state.waiting_for.acting_player())
            .flatten();
        return Ok(match payment {
            super::casting::ManaCostPayment::Paid(()) => ManaAbilityCostComponentProgress::Complete,
            // CR 107.4f + CR 118.3b: `ManaCostPayment::Paused` is returned only
            // after the mana was spent, when a Phyrexian life payment paused on
            // a replacement; the suffix it reports is still owed.
            super::casting::ManaCostPayment::Paused {
                remaining_life_payments,
                ..
            } => ManaAbilityCostComponentProgress::HandedToReplacement {
                remaining_life_payments,
                counter_removal: None,
                choice_player,
            },
        });
    };

    // CR 106.6: The mana sub-cost of a mana ability is paid as part of an
    // ability activation — spend-restrictions must be evaluated through
    // `allows_activation` (via `PaymentContext::Activation`), not through the
    // pool's restriction-blind `pay_cost`. Without this, activation-only
    // mana (e.g. Heart of Ramos) would silently pay through for the {R} half
    // of a hypothetical "{R}: Add {G}{G}" mana ability.
    let activation_context = match parent {
        Some(parent) => {
            super::casting::pending_mana_ability_payment_context(state, &parent.pending)
        }
        None => super::casting::activation_payment_context(state, source_id, ability_index),
    };
    let ctx = activation_context.as_payment_context();
    state.restamp_pool_pip_ids(player);
    let spent = select_cost_with_plan(
        &state.players[player.0 as usize].mana_pool,
        cost,
        hybrid_plan,
        &ctx,
        super::casting::player_mana_spend_permission_for_payment(
            state,
            player,
            Some(source_id),
            Some(&ctx),
        ),
        sub_cost_demand,
        pins,
    )
    .map_err(|_| {
        EngineError::ActionNotAllowed("Mana pool cannot cover mana ability cost".to_string())
    })?;
    let recipient = state.mana_payment_recipient(source_id, player);
    state
        .resolve_and_apply_mana_spend(player, recipient, &spent)
        .map_err(|_| {
            EngineError::ActionNotAllowed("Mana pool changed before payment applied".to_string())
        })?;
    // CR 106.4 + CR 613.1: Spending pool mana only changes continuous effects
    // that read unspent mana (Omnath's "+1/+1 for each unspent green mana");
    // re-evaluate layers only when one exists, like every other pool spend.
    if mana_payment::has_unspent_mana_continuous_effects(state) {
        state.layers_dirty.mark_full();
    }
    // CR 605.3b: The player's mana pool mutation is the public signal; no
    // dedicated event exists for ability mana payments. The pool-diff is
    // surfaced via the standard state-update machinery.
    let _ = events;
    Ok(ManaAbilityCostComponentProgress::Complete)
}

/// CR 605.3b: Complete a `PayManaAbilityMana` prompt by validating the
/// submitted payment against the enumerated options and resuming activation.
pub fn handle_pay_mana_ability_mana(
    state: &mut GameState,
    options: &[Vec<ManaType>],
    pending: &PendingManaAbility,
    payment: &[ManaType],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if !options.iter().any(|opt| opt.as_slice() == payment) {
        return Err(EngineError::InvalidAction(
            "Chosen mana payment is not among the legal options".to_string(),
        ));
    }
    let mut updated = pending.clone();
    updated.chosen_mana_payment = Some(payment.to_vec());
    continue_mana_ability_activation(state, updated, events)
}

// CR 601.2b: every self-RemoveCounter mana-ability cost leaf whose count is
// one of the chosen-count sentinels (`is_chosen_remove_counter_cost_count`),
// in the SAME order `append_mana_ability_cost_components` flattens them for
// payment. Named neutrally (not "any_number") because the sentinel set spans
// two distinct rules with two distinct Oracle phrasings: literal "Remove X
// counters" (CR 107.3a) and literal "any number of" counters (CR 107.1c).
fn chosen_count_self_remove_counter_leaves(
    cost: &Option<AbilityCost>,
) -> Vec<(u32, &CounterMatch)> {
    let Some(cost) = cost.as_ref() else {
        return Vec::new();
    };
    let mut flattened = Vec::new();
    append_mana_ability_cost_component_refs(cost, &mut flattened);
    flattened
        .into_iter()
        .filter_map(|cost| match cost {
            AbilityCost::RemoveCounter {
                count,
                counter_type,
                target: None,
                ..
            } if is_chosen_remove_counter_cost_count(*count) => Some((*count, counter_type)),
            _ => None,
        })
        .collect()
}

// CR 118.3 + CR 601.2h: whether two `RemoveCounter` counter-type matchers can
// draw from overlapping counters on the same object. `Any` overlaps every
// type (including another `Any`); two `OfType` matchers overlap only when
// they name the same counter type.
fn counter_match_overlaps(a: &CounterMatch, b: &CounterMatch) -> bool {
    match (a, b) {
        (CounterMatch::Any, _) | (_, CounterMatch::Any) => true,
        (CounterMatch::OfType(a), CounterMatch::OfType(b)) => a == b,
    }
}

// CR 118.3 + CR 601.2h: a player can't pay a cost without the resources to
// pay it in full. When a composite cost carries more than one chosen-count
// `RemoveCounter` leaf that draws from the SAME pool — two `OfType` leaves of
// the same type, or two `Any` leaves (an `Any` mixed with a DIFFERENT
// `OfType` leaf is refused earlier — `chosen_count_remove_counter_leaves_mix_any_with_typed`
// — before this function is ever reached, since that specific pairing isn't
// reservable this way) — the amount already announced for an EARLIER
// overlapping leaf must be reserved before sizing a LATER leaf's prompt —
// otherwise two leaves could each announce up to the object's full available
// count against counters that can only be removed once, and payment would
// silently underpay the later leaf via `remove_counters_for_mana_cost`'s
// `available.min` clamp (which exists for the unrelated "remove all"
// semantics, not to rescue an over-announced chosen count) instead of
// refusing the impossible aggregate.
fn reserved_overlapping_counter_count(
    leaves: &[(u32, &CounterMatch)],
    chosen: &[u32],
    counter_type: &CounterMatch,
) -> u32 {
    leaves
        .iter()
        .zip(chosen.iter())
        .filter(|(other, _)| counter_match_overlaps(other.1, counter_type))
        .map(|(_, amount)| *amount)
        .sum()
}

// CR 118.3 + CR 601.2h: the next chosen-count self-RemoveCounter leaf that
// has not yet been answered, together with the maximum legal announcement
// for it — the object's current count for that type MINUS whatever earlier,
// overlapping leaves already reserved. `pending.chosen_counter_counts.len()`
// is the count of leaves already answered, in flattened order, so the next
// unanswered leaf is always at that index.
fn next_unchosen_remove_counter_leaf_bounds(
    state: &GameState,
    source_id: ObjectId,
    cost: &Option<AbilityCost>,
    already_chosen: &[u32],
    chosen_x: Option<u32>,
) -> Option<(u32, u32)> {
    let leaves = chosen_count_self_remove_counter_leaves(cost);
    let leaf_index = already_chosen.len();
    let &(count, counter_type) = leaves.get(leaf_index)?;
    let available = removable_counter_count_for_mana_cost(state, source_id, counter_type);
    let reserved = reserved_overlapping_counter_count(&leaves, already_chosen, counter_type);
    let mut max = available.saturating_sub(reserved);

    // CR 107.3a + CR 107.3i + CR 118.3: every literal-X leaf uses the same
    // announced X. Reserve enough counters for all still-unanswered X leaves
    // sharing each pool before offering a count for this leaf.
    let remaining_x = |matcher: &CounterMatch| {
        leaves[leaf_index..]
            .iter()
            .filter(|(leaf_count, leaf_matcher)| {
                *leaf_count == REMOVE_COUNTER_COST_X
                    && counter_match_overlaps(leaf_matcher, matcher)
            })
            .count() as u32
    };
    if count == REMOVE_COUNTER_COST_X {
        for &(leaf_count, matcher) in &leaves[leaf_index..] {
            if leaf_count != REMOVE_COUNTER_COST_X {
                continue;
            }
            let available = removable_counter_count_for_mana_cost(state, source_id, matcher);
            let reserved = reserved_overlapping_counter_count(&leaves, already_chosen, matcher);
            max = max.min(available.saturating_sub(reserved) / remaining_x(matcher));
        }
        if let Some(x) = chosen_x {
            return Some((x, max.min(x)));
        }
    } else if let Some(x) = chosen_x {
        max = max.saturating_sub(remaining_x(counter_type).saturating_mul(x));
    }
    Some((0, max))
}

// CR 601.2b: `append_mana_ability_cost_components` (used for payment) clones
// each leaf; this borrowing twin walks the same recursion for read-only
// lookups (the prompt gate and the literal-X classifier below) without
// cloning every cost leaf on each check.
fn append_mana_ability_cost_component_refs<'a>(
    cost: &'a AbilityCost,
    remaining: &mut Vec<&'a AbilityCost>,
) {
    match cost {
        AbilityCost::Composite { costs } => {
            for cost in costs {
                append_mana_ability_cost_component_refs(cost, remaining);
            }
        }
        cost => remaining.push(cost),
    }
}

// CR 107.3i: whether the next unanswered chosen-count self-RemoveCounter leaf
// (the one `pending.chosen_counter_counts.len()` indexes) is the literal-X
// sentinel rather than the "any number of" sentinel — only a literal-X leaf's
// announced count also binds `PendingManaAbility::chosen_x`, since CR 107.3i
// requires every instance of X on the object to share that one value, and
// "any number of" has no X in its Oracle text at all.
pub(crate) fn next_chosen_counter_leaf_is_literal_x(
    state: &GameState,
    pending: &PendingManaAbility,
) -> bool {
    let Ok(ability_def) = mana_ability_definition(state, pending) else {
        return false;
    };
    chosen_count_self_remove_counter_leaves(&ability_def.cost)
        .into_iter()
        .map(|(count, _)| count)
        .nth(pending.chosen_counter_counts.len())
        == Some(REMOVE_COUNTER_COST_X)
}

pub(super) fn removable_counter_count_for_mana_cost(
    state: &GameState,
    source_id: ObjectId,
    counter_type: &CounterMatch,
) -> u32 {
    let Some(obj) = state.objects.get(&source_id) else {
        return 0;
    };
    match counter_type {
        // CR 122.1: exact total clamped to u32. The count feeds only "can remove
        // at least N" availability checks, so clamping preserves every such answer.
        CounterMatch::Any => {
            u32::try_from(counter_type.count_in(obj.counters(Reader::Ability))).unwrap_or(u32::MAX)
        }
        CounterMatch::OfType(counter_type) => obj
            .counters(Reader::Ability)
            .get(counter_type)
            .copied()
            .unwrap_or(0),
    }
}

/// CR 118.3 + CR 122.1 + CR 601.2h: plan a mana ability's remove-counter cost
/// leaf as removals from `source_id`, before any counter moves. `Any` takes
/// counters type by type, in `CounterType` order (issue #4878: the counter map
/// is a default-RandomState HashMap, so its own order is per-process).
fn plan_counter_removals_for_mana_cost(
    state: &GameState,
    source_id: ObjectId,
    counter_type: &CounterMatch,
    mut count: u32,
) -> Vec<PendingCounterRemoval> {
    match counter_type {
        CounterMatch::OfType(counter_type) => vec![PendingCounterRemoval {
            object_id: source_id,
            counter_type: counter_type.clone(),
            count,
        }],
        CounterMatch::Any => {
            let mut counters: Vec<(CounterType, u32)> = state
                .objects
                .get(&source_id)
                .map(|obj| {
                    obj.counters(Reader::Ability)
                        .iter()
                        .map(|(counter_type, count)| (counter_type.clone(), *count))
                        .collect()
                })
                .unwrap_or_default();
            counters.sort_by(|a, b| a.0.cmp(&b.0));
            let mut removals = Vec::new();
            for (counter_type, available) in counters {
                if count == 0 {
                    break;
                }
                let to_remove = available.min(count);
                if to_remove > 0 {
                    removals.push(PendingCounterRemoval {
                        object_id: source_id,
                        counter_type,
                        count: to_remove,
                    });
                    count -= to_remove;
                }
            }
            removals
        }
    }
}

/// Tap a permanent as part of paying a mana ability cost.
fn tap_source(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let obj = state
        .objects
        .get(&source_id)
        .ok_or_else(|| EngineError::InvalidAction("Object not found".to_string()))?;
    if obj.tapped {
        return Err(EngineError::ActionNotAllowed(
            "Cannot activate tap ability: permanent is tapped".to_string(),
        ));
    }
    // CR 701.26a + CR 508.1f: route the {T} mana-ability tap through the single
    // authority so a "can't become tapped" source is refused.
    crate::game::restrictions::tap_permanent_for_cost(state, player, source_id, events)?;
    Ok(())
}

fn tap_creature_cost_choice(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    cost: &Option<AbilityCost>,
    suspended_sources: &[ObjectId],
) -> Option<(
    usize,
    usize,
    Vec<ObjectId>,
    TapCreaturesSelectionMode,
    TapStateChange,
)> {
    let cost = cost.as_ref()?;
    let (requirement, filter, direction) = super::casting::find_tap_creatures_cost(cost)?;
    let count = requirement.fixed_count()? as usize;
    if count == 0 {
        return None;
    }
    // CR 701.26a/b + CR 118.3 + CR 614.17b: delegate candidate eligibility to
    // the shared casting authority (Tap: untapped/controller/can-tap/source-{T}
    // exclusion; Untap: tapped/not-prevented/source-{Q} exclusion, filter-
    // carried controller scope).
    let creatures: Vec<ObjectId> = super::casting::find_eligible_tap_creatures_for_cost(
        state,
        player,
        source_id,
        granting_object,
        cost,
        filter,
        direction,
    )
    .into_iter()
    .filter(|id| !suspended_sources.contains(id))
    .collect();
    Some((
        count,
        count,
        creatures,
        TapCreaturesSelectionMode::Fixed,
        direction,
    ))
}

pub(crate) fn discard_cost_choice(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
) -> Option<(usize, Vec<ObjectId>)> {
    let cost = ability.cost.as_ref()?;
    let payer = super::casting::DiscardCostPayer::Definition(ability.granting_object);
    // Mana-ability interactive discard applies only to a player-CHOSEN discard leg; a
    // non-Chosen discard (e.g. random / top-of-hand) is not a mid-activation card selection,
    // so this interactive surfacing does not handle it. (Pre-existing scope; keeps blast
    // radius nil.) `find_non_self_discard` is the single detector shared with the
    // casting/activation path; the `Chosen` gate below is the ONLY mana-specific divergence.
    let (_count, _filter, selection) = super::casting::find_non_self_discard(cost)?;
    if selection != CardSelectionMode::Chosen {
        return None;
    }
    // Single authority for the zero-count auto-pay + payability rules (CR 601.2h + CR 701.9a):
    // delegate to `resolve_non_self_discard_requirement` so the mana path stays aligned with the
    // activation path in one place. `Ok(Some)` => interactive selection; `Ok(None)` => zero-card
    // discard paid by doing nothing (skip the leg). `Err` (fewer eligible cards than the nonzero
    // count) is unreachable here because `cost_payability` already gated activation on hand size,
    // so `unwrap_or_default()`'s `None` fallback is the correct "no selection to surface" result.
    let (count, mut eligible) =
        super::casting::resolve_non_self_discard_requirement(state, player, source_id, cost, payer)
            .unwrap_or_default()?;
    if let Some((pending_spell, reserved)) = state
        .pending_cast
        .as_ref()
        .filter(|pending| pending.ability.controller == player)
        .and_then(|pending| {
            pending
                .deferred_hand_discard_cost
                .as_ref()
                .and_then(|cost| {
                    cost.reserved_count()
                        .map(|count| (pending.object_id, count))
                })
        })
    {
        eligible.retain(|&id| id != pending_spell);
        if eligible.len() < count + reserved {
            return None;
        }
    }
    Some((count, eligible))
}

/// CR 117.1 + CR 118.3: Match non-self `AbilityCost::Exile` shapes. Returns
/// `(count, effective_zone, filter)` if found, else `None`.
fn find_exile_cost(cost: &AbilityCost) -> Option<(u32, Zone, Option<&TargetFilter>)> {
    match cost {
        AbilityCost::Exile {
            count,
            zone,
            filter,
        } if !matches!(filter, Some(TargetFilter::SelfRef)) => Some((
            *count,
            exile_cost_effective_zone(*zone, filter.as_ref()),
            filter.as_ref(),
        )),
        AbilityCost::Composite { costs } => costs.iter().find_map(find_exile_cost),
        _ => None,
    }
}

/// CR 117.1 + CR 118.3 + CR 605.3b: Surface eligible objects for a non-self
/// exile mana ability cost. Library costs are deterministic top-card payment,
/// not a player choice, so they are prepared separately.
pub(crate) fn exile_cost_choice(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
) -> Option<(usize, Zone, Vec<ObjectId>)> {
    let (count, zone, filter) = find_exile_cost(ability.cost.as_ref()?)?;
    let granter = ability.granting_object;
    if zone == Zone::Library {
        return None;
    }
    let cards = eligible_exile_cost_objects(state, player, source_id, granter, zone, filter, count)
        .into_iter()
        .filter(|id| !deferred_spell_object_reserved(state, *id))
        .collect();
    Some((count as usize, zone, cards))
}

fn prepare_deterministic_exile_cost_selection(
    state: &GameState,
    pending: &PendingManaAbility,
    cost: &Option<AbilityCost>,
) -> Result<Option<PendingManaAbility>, EngineError> {
    let Some((count, Zone::Library, filter)) = cost.as_ref().and_then(find_exile_cost) else {
        return Ok(None);
    };
    if count == 0 {
        return Ok(None);
    }
    if filter.is_some() {
        return Err(EngineError::InvalidAction(
            "Unsupported filtered library exile cost for mana ability".to_string(),
        ));
    }
    let chosen = eligible_exile_cost_objects(
        state,
        pending.player,
        pending.source_id,
        None,
        Zone::Library,
        None,
        count,
    );
    if chosen.len() < count as usize {
        return Err(EngineError::ActionNotAllowed(
            "Not enough cards in library to exile for mana ability cost".to_string(),
        ));
    }
    let captured = chosen.first().and_then(|id| {
        state.objects.get(id).map(|obj| {
            // CR 608.2h + CR 106.7: include what the object could produce
            // as it last existed ("the sacrificed land could produce").
            let lki = super::mana_sources::snapshot_with_produceable_mana_types(state, obj);
            CostPaidObjectSnapshot::capture(obj, lki)
        })
    });
    let mut updated = pending.clone();
    updated.chosen_exiled = chosen;
    updated.cost_paid_object = captured;
    Ok(Some(updated))
}

/// CR 117.1 + CR 118.3 + CR 605.3b: Surface eligible battlefield permanents
/// for an `AbilityCost::Sacrifice(SacrificeCost::count(!SelfRef, 1))` mana ability cost.
/// Delegates eligibility to the casting cost helper so mana and non-mana
/// activation costs share the same battlefield/controller/filter semantics.
///
/// This is the single candidate authority for a non-self sacrifice mana cost:
/// the activation seam surfaces these choices, and the castability gate reads
/// the same set before activation (`could_produce::census` over
/// `CouldProducePopulation::CostCandidates`). CR 118.10: a permanent
/// already committed to a pending spell's sacrifice cost is excluded here, so
/// both readers agree on it. `None` means the cost has no non-self sacrifice.
pub(crate) fn sacrifice_cost_choice(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
) -> Option<(usize, Vec<ObjectId>)> {
    let sacrifice = super::casting::find_non_self_sacrifice_cost(ability.cost.as_ref()?)?;
    let count = sacrifice.requirement.fixed_count()?;
    let filter = &sacrifice.target;
    let granter = ability.granting_object;
    // CR 118.10: a permanent committed to a pending spell's deferred object
    // cost can't also pay this cost.
    let permanents =
        super::casting::find_eligible_sacrifice_targets(state, player, source_id, granter, filter)
            .into_iter()
            .filter(|id| !deferred_spell_object_reserved(state, *id))
            .collect();
    Some((count as usize, permanents))
}

/// CR 601.2g + CR 605.3a: Whether paying this mana ability's cost asks the
/// player to choose an object (a card to discard, a creature to tap, a card to
/// exile, a permanent to sacrifice, evidence to collect): the object choices
/// `advance_mana_ability_activation` makes, a forced discard included. Auto-tap
/// never makes these choices, so it never spends a card.
pub(crate) fn cost_requires_object_choice(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
) -> bool {
    discard_cost_choice(state, player, source_id, ability).is_some()
        || ability
            .cost
            .as_ref()
            .and_then(super::casting::find_tap_creatures_cost)
            .is_some_and(|(requirement, _, _)| {
                requirement.fixed_count().is_some_and(|count| count > 0)
            })
        || ability
            .cost
            .as_ref()
            .is_some_and(super::casting_costs::activation_has_announced_tap_count)
        || exile_cost_choice(state, player, source_id, ability).is_some()
        || sacrifice_cost_choice(state, player, source_id, ability).is_some()
        || ability
            .cost
            .as_ref()
            .and_then(collect_evidence_cost_amount)
            .is_some()
}

/// CR 601.2g + CR 605.3a: Whether `cost` has any component that
/// [`cost_requires_object_choice`] could ask the player to choose objects for,
/// on any board. Judged on the cost's shape alone, so a mana ability for which
/// it is `false` asks for no object on any board the payment window reaches.
pub(crate) fn cost_may_require_object_choice(cost: &AbilityCost) -> bool {
    super::casting::find_non_self_discard(cost).is_some()
        || super::casting::find_tap_creatures_cost(cost).is_some()
        || find_exile_cost(cost).is_some()
        || super::casting::find_non_self_sacrifice_cost(cost).is_some()
        || collect_evidence_cost_amount(cost).is_some()
}

/// CR 118.3 + CR 608.2k + CR 608.2h + CR 106.7: The objects a mana ability's
/// object-referencing cost could be paid with, as its own choice prompts offer
/// them: the candidates for the cost-paid object its yield may read. Exile,
/// sacrifice, and untap-direction `TapCreatures` selections are the unified
/// candidate authority; `None` when the cost chooses no such object. Only
/// untap direction creates a cost-paid candidate (a Tap-direction cost binds no
/// referent), and a single-object `PendingManaAbility` still consumes only the
/// selected snapshot at resolution.
pub(crate) fn cost_paid_object_candidates(
    state: &GameState,
    player: PlayerId,
    source_id: ObjectId,
    ability: &AbilityDefinition,
) -> Option<Vec<ObjectId>> {
    exile_cost_choice(state, player, source_id, ability)
        .map(|(_, _, cards)| cards)
        .or_else(|| {
            sacrifice_cost_choice(state, player, source_id, ability)
                .map(|(_, permanents)| permanents)
        })
        .or_else(|| {
            let (_, _, creatures, _, direction) = tap_creature_cost_choice(
                state,
                player,
                source_id,
                ability.granting_object,
                &ability.cost,
                &[],
            )?;
            direction.is_untap().then_some(creatures)
        })
}

#[allow(clippy::too_many_arguments)]
fn tap_selected_creature_for_mana_cost(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    chosen_id: ObjectId,
    filter: &TargetFilter,
    granter: Option<ObjectIncarnationRef>,
    exclude_source: bool,
    direction: TapStateChange,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    if exclude_source && chosen_id == source_id {
        return Err(EngineError::ActionNotAllowed(if direction.is_untap() {
            "Source cannot satisfy both untap costs".to_string()
        } else {
            "Source cannot satisfy both tap costs".to_string()
        }));
    }

    let obj = state
        .objects
        .get(&chosen_id)
        .ok_or_else(|| EngineError::InvalidAction("Selected creature not found".to_string()))?;
    if obj.zone != Zone::Battlefield
        || match direction {
            TapStateChange::Tap => obj.controller != player || obj.tapped,
            // CR 701.26b + CR 614.17b: untap cost needs a tapped permanent and
            // must respect prevention; controller comes from the filter.
            TapStateChange::Untap => {
                !obj.tapped || crate::game::replacement::untap_would_be_prevented(state, chosen_id)
            }
        }
    {
        return Err(EngineError::ActionNotAllowed(if direction.is_untap() {
            "Selected permanent is not a tapped permanent that can untap".to_string()
        } else {
            "Selected creature is not an untapped creature you control".to_string()
        }));
    }
    if !matches_target_filter(
        state,
        chosen_id,
        filter,
        // "You" in a cost is the cost's payer (CR 109.5 when paying for a spell or an
        // activated ability).
        &FilterContext::from_source_with_controller(source_id, player)
            .with_granting_object(granter),
    ) {
        return Err(EngineError::ActionNotAllowed(
            "Selected creature does not satisfy mana ability cost".to_string(),
        ));
    }

    match direction {
        TapStateChange::Tap => {
            crate::game::restrictions::tap_permanent_for_cost(state, player, chosen_id, events)?;
        }
        TapStateChange::Untap => {
            crate::game::restrictions::untap_permanent_for_cost(state, chosen_id, events)?;
        }
    }
    Ok(())
}

fn discard_selected_card_for_mana_cost(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    chosen_id: ObjectId,
    filter: Option<&TargetFilter>,
    granter: Option<ObjectIncarnationRef>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let player_state = state
        .players
        .get(player.0 as usize)
        .ok_or_else(|| EngineError::InvalidAction("Player not found".to_string()))?;
    if !player_state.hand.contains(&chosen_id) || chosen_id == source_id {
        return Err(EngineError::ActionNotAllowed(
            "Selected card is not eligible to discard for mana ability".to_string(),
        ));
    }
    // CR 118.10: One payment cannot apply to both this mana ability cost
    // and a pending spell's deferred object cost.
    refuse_deferred_spell_object(state, chosen_id, "Selected card")?;
    if let Some(target_filter) = filter {
        if !matches_target_filter(
            state,
            chosen_id,
            target_filter,
            // "You" in a cost is the cost's payer (CR 109.5 when paying for a spell or an
            // activated ability).
            &FilterContext::from_source_with_controller(source_id, player)
                .with_granting_object(granter),
        ) {
            return Err(EngineError::ActionNotAllowed(
                "Selected card does not satisfy mana ability discard cost".to_string(),
            ));
        }
    }
    match crate::game::effects::discard::discard_as_cost(state, chosen_id, player, events) {
        crate::game::effects::discard::DiscardOutcome::Complete => Ok(()),
        crate::game::effects::discard::DiscardOutcome::NeedsReplacementChoice(_) => Ok(()),
    }
}

fn sacrifice_selected_permanent_for_mana_cost(
    state: &mut GameState,
    source_id: ObjectId,
    player: PlayerId,
    chosen_id: ObjectId,
    filter: &TargetFilter,
    granter: Option<ObjectIncarnationRef>,
    events: &mut Vec<GameEvent>,
) -> Result<sacrifice::SacrificeOutcome, EngineError> {
    let obj = state.objects.get(&chosen_id).ok_or_else(|| {
        EngineError::InvalidAction("Selected permanent for sacrifice cost not found".to_string())
    })?;
    if obj.zone != Zone::Battlefield || obj.controller != player {
        return Err(EngineError::ActionNotAllowed(
            "Selected permanent is not on the battlefield under your control".to_string(),
        ));
    }
    // CR 118.10: One payment cannot apply to both this mana ability cost
    // and a pending spell's deferred object cost.
    refuse_deferred_spell_object(state, chosen_id, "Selected permanent")?;
    if !matches_target_filter(
        state,
        chosen_id,
        filter,
        // "You" in a cost is the cost's payer (CR 109.5 when paying for a spell or an
        // activated ability).
        &FilterContext::from_source_with_controller(source_id, player)
            .with_granting_object(granter),
    ) {
        return Err(EngineError::ActionNotAllowed(
            "Selected permanent does not match the sacrifice cost filter".to_string(),
        ));
    }
    // CR 118.3: the general bar was evaluated by object_cant_be_sacrificed_by;
    // only the CantPayCost half runs here.
    if super::static_abilities::player_cant_pay_sacrifice_cost(state, player, chosen_id)
        || super::static_abilities::object_cant_be_sacrificed_by(state, player, chosen_id)
    {
        return Err(EngineError::ActionNotAllowed(
            "Selected permanent cannot be sacrificed as a cost".to_string(),
        ));
    }
    sacrifice::sacrifice_permanent(state, chosen_id, player, events)
}

fn cost_has_source_tap_component(cost: &Option<AbilityCost>) -> bool {
    match cost {
        Some(AbilityCost::Tap) => true,
        Some(AbilityCost::Composite { costs }) => {
            costs.iter().any(|cost| matches!(cost, AbilityCost::Tap))
        }
        _ => false,
    }
}

pub(crate) fn resume_waiting_for(
    mana_source_controller: PlayerId,
    resume: ManaAbilityResume,
) -> WaitingFor {
    match resume {
        ManaAbilityResume::Priority => WaitingFor::Priority {
            player: mana_source_controller,
        },
        ManaAbilityResume::ManaPayment {
            outer_player,
            convoke_mode,
        } => WaitingFor::ManaPayment {
            player: outer_player.unwrap_or(mana_source_controller),
            convoke_mode,
        },
        ManaAbilityResume::ManaSourceSelection {
            player,
            options,
            convoke_mode,
        } => WaitingFor::ManaSourceSelection {
            player,
            options,
            convoke_mode,
        },
        // The window itself; `resume_mana_ability_root` re-enters the pending
        // activation instead, after the caller's completed-frame triggers.
        ManaAbilityResume::ManaAbilityManaPayment {
            pending_mana_ability,
        } => WaitingFor::ManaAbilityManaPayment {
            player: pending_mana_ability.player,
            pending_mana_ability,
        },
        ManaAbilityResume::UnlessPayment {
            outer_player,
            cost,
            pending_effect,
            trigger_event,
            effect_description,
            remaining,
            affected_object,
            repeat,
        } => WaitingFor::UnlessPayment {
            player: outer_player.unwrap_or(mana_source_controller),
            cost: *cost,
            pending_effect,
            trigger_event,
            effect_description,
            remaining,
            affected_object,
            repeat,
        },
        // CR 605.3a + CR 608.2d: the parked optional-effect offer, restored
        // verbatim so the completed mana ability returns to the exact prompt.
        ManaAbilityResume::OptionalEffectPayment {
            player,
            decision_subject_id,
            source_id,
            source_display_name,
            description,
            may_trigger_key,
            same_card_may_trigger_choice_available,
        } => WaitingFor::OptionalEffectChoice {
            player,
            decision_subject_id,
            source_id,
            source_display_name,
            description,
            may_trigger_key,
            same_card_may_trigger_choice_available,
        },
        ManaAbilityResume::EffectPayCost { .. }
        | ManaAbilityResume::PhyrexianCastPayment { .. }
        | ManaAbilityResume::FinalizePendingManaPayment { .. }
        | ManaAbilityResume::CombatTaxPayment { .. }
        | ManaAbilityResume::CompanionToHand { .. }
        // CR 116.2c + CR 116.2i + CR 116.2b + CR 116.2m + CR 116.2h: like
        // `CompanionToHand`, the pay-to-end, planar-die, turn-face-up,
        // Room-unlock, and foretell special actions are resumed by
        // `resume_mana_ability_root`'s named arms, never here.
        | ManaAbilityResume::EndContinuousEffect { .. }
        | ManaAbilityResume::RoomUnlock { .. }
        | ManaAbilityResume::Foretell { .. }
        | ManaAbilityResume::PlanarDieRoll { .. }
        | ManaAbilityResume::TurnFaceUp { .. } => {
            unreachable!("effect-cost resume is handled by resume_mana_ability_root")
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::types::ability::ChooseOneOfKind;
    use std::collections::HashSet;
    use std::sync::Arc;

    use super::*;
    use crate::game::casting_costs::AutoTapRowPolicy;
    use crate::game::scenario::{GameScenario, P0};

    use crate::game::test_fixtures::mana_fixture_roles;

    #[test]
    fn persisted_recipient_choice_resumes_the_same_paid_activation_and_cast_once() {
        use crate::game::scenario::GameRunner;
        use crate::types::actions::GameAction;
        use crate::types::game_state::PersistedGameState;
        use crate::types::mana::parse_mtgjson_mana_cost;
        use crate::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let chimes = scenario
            .add_artifact_from_oracle(
                P0,
                "Victory Chimes",
                "Untap this artifact during each other player's untap step.\n{T}: A player of your choice adds {C}.",
            )
            .id();
        let ring = scenario
            .add_artifact_to_hand_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.")
            .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
            .id();
        let flare = scenario
            .add_enchantment_from_oracle(
                P0,
                "Mana Flare",
                "Whenever a player taps a land for mana, that player adds one mana of any type that land produced.",
            )
            .id();
        let turf = scenario
            .add_land_from_oracle(
                P0,
                "Gruul Turf",
                "This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {R}{G}.",
            )
            .id();
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&ring].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: ring,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Manual,
            })
            .unwrap();
        let payment = runner.state().waiting_for.clone();
        assert!(matches!(
            payment,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        let selection = mana_sources::activatable_mana_source_selections(runner.state(), P0)
            .into_iter()
            .find(|selection| selection.source.object_id == chimes)
            .unwrap();
        runner
            .act(GameAction::ActivateManaSource { selection })
            .unwrap();
        let recipient_prompt = runner.state().waiting_for.clone();
        let pending = recipient_prompt
            .continued_mana_ability()
            .expect("Chimes is paid and waiting for its recipient")
            .clone();
        assert_eq!(pending.source_id, chimes);
        assert!(runner.state().objects[&chimes].tapped);

        // Seed a deferred tap event at the paid-frame boundary. Chimes has no
        // mana sub-cost that could populate this ledger.
        let mut cursor = mana_ability_cost_cursor(
            &None,
            &HashSet::new(),
            None,
            ManaAbilityCostResolutionMode::Interactive,
            None,
        );
        cursor.activation = ManaAbilityActivationStage::Published;
        cursor.deferred_cost_events.push(GameEvent::TappedForMana {
            player_id: P0,
            source_id: turf,
            produced: vec![ManaType::Red, ManaType::Green],
            tap_state: ManaTapState::FromTap,
        });
        let state = runner.state_mut();
        let action = super::super::lifecycle::enter_action_frame();
        state.waiting_for =
            finish_mana_ability_cost_payment(state, pending.clone(), cursor, &mut Vec::new(), 0)
                .unwrap();
        drop(action);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ChooseManaColor { player: P0, .. }
        ));
        let parked = state.pending_triggered_mana_resume.as_ref().unwrap();
        assert_eq!(parked.current.pending.source_id, flare);
        let ManaTriggerFixedPointResume::RecipientChoice(choice) = &parked.outer_resume else {
            panic!("expected the paid recipient choice behind Mana Flare");
        };
        assert_eq!(choice.pending, pending);

        let saved = serde_json::to_string(&PersistedGameState::capture(state.clone())).unwrap();
        let restored = serde_json::from_str::<PersistedGameState>(&saved)
            .unwrap()
            .into_game_state()
            .unwrap();
        let mut runner = GameRunner::from_state(restored);
        runner
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            })
            .unwrap();
        assert_eq!(runner.state().waiting_for, recipient_prompt);
        assert!(runner.state().pending_triggered_mana_resume.is_none());

        let production = runner
            .act(GameAction::ChooseOption {
                choice: P0.0.to_string(),
            })
            .unwrap();
        assert_eq!(runner.state().waiting_for, payment);
        let pool = &runner.state().players[0].mana_pool;
        assert_eq!(pool.count_color(ManaType::Colorless), 1);
        assert_eq!(pool.count_color(ManaType::Red), 1);
        assert!(production.events.iter().all(|event| !matches!(
            event,
            GameEvent::AbilityActivated { source_id, .. } if *source_id == chimes
        )));
        // CR 605.3b: the mana ability never used the stack; only the spell
        // being paid for sits there provisionally (CR 601.2a).
        assert!(runner
            .state()
            .stack
            .iter()
            .all(|entry| entry.source_id != chimes));

        let cast = runner.act(GameAction::PassPriority).unwrap();
        assert_eq!(
            cast.events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::SpellCast { object_id, .. } if *object_id == ring
                ))
                .count(),
            1
        );
        assert_eq!(runner.state().objects[&ring].zone, Zone::Stack);
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(runner.state().stack[0].source_id, ring);
        assert_eq!(runner.state().players[0].mana_pool.total(), 1);
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&ring].zone, Zone::Battlefield);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }

    /// CR 605.1b: the static triggered-mana-ability classifier is the
    /// conjunction of the mode half (observes a mana event) and the body half
    /// (could add mana, untargeted). Scaffolding rows — the behavior proof is
    /// the Raggadragga runtime test; the body half's own legs are pinned by
    /// `could_be_triggered_mana_ability_body`'s suite.
    #[test]
    fn triggered_mana_ability_definition_is_mode_and_body_conjunction() {
        let mana_body = || {
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Mana {
                    produced: ManaProduction::Colorless {
                        count: QuantityExpr::Fixed { value: 1 },
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
        };
        let non_mana_body = || {
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            )
        };
        let classified = |mode: TriggerMode, execute: Option<AbilityDefinition>| {
            let mut def = TriggerDefinition::new(mode);
            def.execute = execute.map(Box::new);
            is_triggered_mana_ability_definition(&def)
        };

        // Mana modes x mana body = true.
        for mode in [
            TriggerMode::TapsForMana,
            TriggerMode::ManaAbilityProduced,
            TriggerMode::ManaAdded,
        ] {
            assert!(classified(mode.clone(), Some(mana_body())), "{mode:?}");
        }
        // Mana modes x non-mana body = false (Treasure Nabber shape).
        for mode in [
            TriggerMode::TapsForMana,
            TriggerMode::ManaAbilityProduced,
            TriggerMode::ManaAdded,
        ] {
            assert!(!classified(mode.clone(), Some(non_mana_body())), "{mode:?}");
        }
        // Excluded modes x mana body = false (Lotus Cobra shape).
        for mode in [
            TriggerMode::Unknown("X".to_string()),
            TriggerMode::AbilityActivated,
            TriggerMode::ManaExpend,
            TriggerMode::Taps,
            TriggerMode::ChangesZone,
            TriggerMode::SpellCast,
            TriggerMode::Attacks,
        ] {
            assert!(!classified(mode.clone(), Some(mana_body())), "{mode:?}");
        }
        // No body = false on every mode.
        for mode in [
            TriggerMode::TapsForMana,
            TriggerMode::ManaAbilityProduced,
            TriggerMode::ManaAdded,
            TriggerMode::ChangesZone,
        ] {
            assert!(!classified(mode.clone(), None), "{mode:?}");
        }
    }

    /// CR 601.2g + CR 605.3b: a mana ability's own sub-cost that funds an outer
    /// automatic payment (`sub_cost_demand` present) never chooses its rows on
    /// its own. With no live payment (its parent resumed after a pause) it plans
    /// with every row; inside a live payment it takes that payment's policy; a
    /// standalone sub-cost (no outer demand) decides. Board: Arena of Glory and a
    /// Mountain fund a `{R}` sub-cost. Every row exerts Arena (its `{R}{R}` row,
    /// funded by the Mountain); deciding taps one land and leaves Arena unexerted.
    #[test]
    fn outer_payment_sub_cost_never_decides_its_rows_alone() {
        let exerted = |demand: Option<mana_payment::ColorDemand>,
                       active: Option<AutoTapRowPolicy>| {
            let mut scenario = GameScenario::new();
            scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
            let arena = scenario
                .add_land_from_oracle(
                    P0,
                    "Arena of Glory",
                    "{T}: Add {R}.\n{R}, {T}, Exert this land: Add {R}{R}.",
                )
                .id();
            scenario.add_basic_land(P0, ManaColor::Red);
            let funded = scenario
                .add_artifact_from_oracle(P0, "Sub-cost Witness", "{R}, {T}: Add {C}{C}.")
                .id();
            let mut runner = scenario.build();
            let state = runner.state_mut();
            state.active_auto_tap_row_policy = active;
            let sub_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            };
            let progress = pay_mana_sub_cost(
                state,
                funded,
                P0,
                Some(0),
                &sub_cost,
                None,
                &[],
                &mut Vec::new(),
                &HashSet::new(),
                demand.as_ref(),
                None,
            )
            .expect("reach: the {R} sub-cost is paid");
            assert!(matches!(
                progress,
                ManaAbilityCostComponentProgress::Complete
            ));
            assert_eq!(
                state.active_auto_tap_row_policy, active,
                "the sub-cost payment restores the enclosing window"
            );
            state
                .transient_continuous_effects
                .iter()
                .filter(|effect| effect.affected == TargetFilter::SpecificObject { id: arena })
                .any(|effect| {
                    effect.modifications.iter().any(|modification| {
                        matches!(
                            modification,
                            ContinuousModification::AddStaticMode {
                                mode: StaticMode::CantUntap
                            }
                        )
                    })
                })
        };

        assert!(
            !exerted(None, None),
            "a standalone sub-cost decides and avoids the exert"
        );
        assert!(
            exerted(Some([0; 5]), None),
            "reach: an outer payment's sub-cost with no live payment plans with every row"
        );
        assert!(
            !exerted(
                Some([0; 5]),
                Some(AutoTapRowPolicy::WithoutAvoidableDrawbacks)
            ),
            "inside a live payment the sub-cost takes that payment's policy"
        );
    }

    /// **CR 605.4a — the acceptance decision is THREADED, not re-derived.**
    ///
    /// `is_triggered_mana_ability` answers CR 605.1b about a
    /// *classification-time* graph, and it is deliberately raw: a target
    /// anywhere makes it false. `is_resolving_triggered_mana` answers a
    /// different question at a different time — "is the occurrence currently
    /// executing an accepted triggered mana ability?" — because
    /// `resolve_ability_chain` may materialize an engine resolution-context
    /// referent into the overloaded `targets` vector partway through the very
    /// resolution whose status is being asked about. CR 605.4a says that
    /// occurrence stays stackless; re-asking the raw predicate would say
    /// otherwise and hand the body to the ordinary prompt path.
    ///
    /// Rows:
    ///
    /// * **(a) no marker, qualifying graph** ⇒ true, delegated;
    /// * **(b) no marker, targeted graph** ⇒ false, delegated. (a)+(b) are the
    ///   two-sided reach guard that the delegation is real rather than a
    ///   constant;
    /// * **(c) no marker, wrong firing event** ⇒ false, so the ambient
    ///   `current_trigger_event` is genuinely consulted;
    /// * **(d) marker live, targeted graph** ⇒ **true** — the delta. This is
    ///   exactly the clone shape (b) rejects, so the two rows differ only by
    ///   the marker;
    /// * **(e) marker cleared again** ⇒ (b)'s answer returns, proving the
    ///   marker is scope-shaped rather than sticky.
    ///
    /// REVERT-PROBE: delete the marker short-circuit so the helper always
    /// delegates ⇒ (d) flips to false while (a), (b), (c) and (e) still pass.
    /// The inverse probe — returning `true` whenever the marker is `None` — is
    /// caught by (b) and (c).
    #[test]
    fn the_accepted_occurrence_marker_is_the_resolution_time_classification_authority() {
        use crate::types::ability::{ManaProduction, QuantityExpr};
        use crate::types::resolved_commands::{RulesExecutionNodeRef, SettlementNodeOrdinal};

        let mana_effect = || Effect::Mana {
            produced: ManaProduction::Colorless {
                count: QuantityExpr::Fixed { value: 1 },
            },
            restrictions: vec![],
            grants: vec![],
            expiry: None,
            target: None,
        };
        let untargeted = ResolvedAbility::new(mana_effect(), vec![], ObjectId(1), PlayerId(0));
        // The post-injection clone: identical body, but the resolver has
        // written a context referent into the overloaded `targets` vector.
        let injected = ResolvedAbility::new(
            mana_effect(),
            vec![crate::types::ability::TargetRef::Player(PlayerId(1))],
            ObjectId(1),
            PlayerId(0),
        );

        let mut state = GameState::new_two_player(42);
        state.current_trigger_event = Some(GameEvent::ManaAdded {
            player_id: PlayerId(0),
            mana_type: ManaType::Colorless,
            source_id: ObjectId(1),
            tap_state: ManaTapState::default(),
        });

        // (a) + (b): both truth values are reachable through delegation.
        assert!(
            is_resolving_triggered_mana(&state, &untargeted),
            "(a) with no accepted occurrence live this must BE the raw classifier"
        );
        assert!(
            !is_resolving_triggered_mana(&state, &injected),
            "(b) CR 605.1b at classification time: a target in the graph rejects"
        );

        // (c) the ambient firing event is genuinely part of the delegation.
        let restore_event = state.current_trigger_event.take();
        assert!(
            !is_resolving_triggered_mana(&state, &untargeted),
            "(c) CR 605.1b(b): no qualifying firing event, no triggered mana ability"
        );
        state.current_trigger_event = restore_event;

        // (d) THE DELTA: inside an accepted occurrence the same rejected clone
        // is still the accepted occurrence's own body.
        let node = RulesExecutionNodeRef::TriggeredMana(SettlementNodeOrdinal(1));
        state.active_rules_execution_node = Some(node);
        state.active_accepted_triggered_mana_node = Some(node);
        assert!(
            is_resolving_triggered_mana(&state, &injected),
            "(d) CR 605.4a: a resolution-context referent injected AFTER acceptance \
             does not make an already-accepted occurrence begin using the stack"
        );

        // (e) the marker is scope-shaped: restoring it restores (b)'s answer.
        state.active_accepted_triggered_mana_node = None;
        state.active_rules_execution_node = None;
        assert!(
            !is_resolving_triggered_mana(&state, &injected),
            "(e) outside the occurrence the raw classification-time answer returns"
        );
    }

    /// Matrix rows 15c + 20 — CR 605.1a classification is unchanged. This reader
    /// also bypasses `Effect::target_filter()`.
    ///
    /// CR 605.1a: a mana ability "doesn't require a target." Any declared role —
    /// recipient OR count source, context-ref or not — means the ability names a
    /// target and must use the stack. Writing this with `surfaced_filters()`
    /// would wrongly PROMOTE the ten context-ref cards to mana abilities, letting
    /// them resolve without the stack. The `target: None` positive is the reach
    /// guard: a blanket `return false` would satisfy every negative below.
    #[test]
    fn is_mana_ability_classification_unchanged_for_every_fixture_role() {
        use crate::types::ability::{ManaProduction, QuantityExpr};

        let mk = |target| {
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Colorless {
                        count: QuantityExpr::Fixed { value: 1 },
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target,
                },
            )
        };

        for (name, role) in mana_fixture_roles() {
            assert!(
                !is_mana_ability(&mk(Some(role))),
                "{name}: a declared mana role means the ability targets (CR 605.1a)                  and must use the stack"
            );
        }

        // Jeska's Will shape: a COUNT-SOURCE-only role is still a target.
        assert!(
            !is_mana_ability(&mk(Some(
                crate::types::ability::ManaTargetRole::CountSource {
                    count_source: crate::types::ability::TargetFilter::Player,
                }
            ))),
            "a count-source-only mana ability targets and is not a mana ability"
        );

        // Reach guard / positive: an unqualified mana ability IS one.
        assert!(
            is_mana_ability(&mk(None)),
            "an unqualified mana ability (Cabal Coffers class) is still a mana ability"
        );
    }

    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityCondition, AbilityCost, AbilityKind, AbilityTag, ActivationRestriction, Comparator,
        ContinuousModification, ControllerRef, CopyRetargetPermission, DelayedTriggerCondition,
        DevotionColors, Duration, Effect, EffectKind, FilterProp, LinkedExileScope,
        ManaContribution, ManaProduction, MultiTargetSpec, ObjectScope, PlayerFilter, PlayerScope,
        QuantityExpr, QuantityRef, SacrificeCost, StaticDefinition, TargetFilter,
        TriggerDefinition, TypeFilter, TypedFilter, REMOVE_COUNTER_COST_ANY_NUMBER,
        REMOVE_COUNTER_COST_X,
    };
    use crate::types::card_type::CoreType;
    use crate::types::counter::CounterType;
    use crate::types::game_state::{ExileLink, ExileLinkKind, PendingReplacement};
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::mana::{
        CouldProduceMeasure, ManaColor, ManaCost, ManaCostShard, ManaRestriction, ManaType,
        ManaUnit,
    };
    use crate::types::proposed_event::{DrawEventStage, ProposedEvent, ReplacementId};
    use crate::types::statics::{CostPaymentProhibition, ProhibitionScope, StaticMode};
    use crate::types::triggers::TriggerMode;
    use crate::types::zones::Zone;

    fn make_mana_ability(produced: ManaProduction) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap)
    }

    #[test]
    fn post_delivery_mana_cost_pause_preserves_its_live_prompt() {
        let mut state = GameState::new_two_player(42);
        state.pending_replacement = Some(PendingReplacement {
            damage_batch_id: Default::default(),
            damage_delivery_owner: None,
            settled_damage_guards: Default::default(),
            proposed: ProposedEvent::Draw {
                player_id: PlayerId(0),
                count: 1,
                stage: DrawEventStage::Individual,
                applied: HashSet::new(),
            },
            token_substitute: None,
            sacrifice_provenance: None,
            destroy_provenance: None,
            candidates: vec![ReplacementId {
                source: ObjectId(7),
                index: 0,
            }],
            search_found_candidates: Vec::new(),
            ordering_peers: Vec::new(),
            depth: 0,
            is_optional: false,
            choice_player: None,
            exile_controller: None,
            exile_duration: None,
            exile_tracking: crate::types::game_state::ZoneDeliveryExileTracking::None,
            excess_recipient: None,
            lifelink_bonus: 0,
            source_incarnation: None,
            may_cost_paid: false,
            may_cost_remaining: None,
            delivery_boundary: None,
            unrepresentable_life_change: Default::default(),
        });
        let live_prompt = WaitingFor::DiscardChoice {
            player: PlayerId(0),
            count: 1,
            cards: Vec::new(),
            source_id: ObjectId(7),
            effect_kind: EffectKind::Discard,
            up_to: false,
            unless_filter: None,
            discard_frame: None,
            occurrence_owner: Some(
                crate::types::game_state::DiscardOccurrenceOwner::EnclosingAction,
            ),
            min_count: 0,
            noun: Some(crate::types::game_state::DiscardNoun::Unrestricted),
        };
        state.waiting_for = live_prompt.clone();

        pause_pre_delivery_mana_cost_replacement_choice(&mut state, None);
        assert_eq!(
            state.waiting_for, live_prompt,
            "a post-delivery substitute has no ordering player and retains its live prompt"
        );

        pause_pre_delivery_mana_cost_replacement_choice(&mut state, Some(PlayerId(0)));
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::ReplacementChoice {
                    player: PlayerId(0),
                    candidate_count: 1,
                    ..
                }
            ),
            "an explicit pre-delivery ordering player still opens the replacement choice"
        );
    }

    #[test]
    fn targetless_mana_reflexive_produces_mana_now_and_waits_on_stack() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };
        let source = create_object(
            &mut state,
            CardId(9901),
            player,
            "Rubble Rouser fixture".to_string(),
            Zone::Battlefield,
        );
        let mut reflexive = AbilityDefinition::new(
            AbilityKind::Database,
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 2 },
                target: None,
            },
        );
        reflexive.condition = Some(AbilityCondition::WhenYouDo);
        reflexive.player_scope = Some(PlayerFilter::Opponent);
        let mana = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Green],
            contribution: ManaContribution::Base,
        })
        .sub_ability(reflexive);
        Arc::make_mut(&mut state.objects.get_mut(&source).unwrap().abilities).push(mana);
        let opponent_life = state.players[1].life;

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: source,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("activate targetless reflexive mana ability");

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
        assert_eq!(state.players[1].life, opponent_life);
        assert_eq!(state.stack.len(), 1);
        assert!(matches!(
            state.stack[0].kind,
            crate::types::game_state::StackEntryKind::TriggeredAbility { .. }
        ));
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));

        let mut safety = 4;
        while !state.stack.is_empty() && safety > 0 {
            crate::game::engine::apply_as_current(
                &mut state,
                crate::types::actions::GameAction::PassPriority,
            )
            .expect("pass priority to resolve reflexive");
            safety -= 1;
        }
        assert_eq!(state.players[1].life, opponent_life - 2);
    }

    #[test]
    fn scoped_mana_ability_tap_event_aggregates_recipient_dependent_production() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(9900),
            PlayerId(0),
            "Opponent Mana Source".to_string(),
            Zone::Battlefield,
        );
        for (index, (controller, color)) in [
            (PlayerId(0), ManaColor::Green),
            (PlayerId(1), ManaColor::Blue),
            (PlayerId(2), ManaColor::Red),
        ]
        .into_iter()
        .enumerate()
        {
            let land = create_object(
                &mut state,
                CardId(9901 + index as u64),
                controller,
                format!("{color:?} Land"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&land)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Land);
            Arc::make_mut(&mut state.objects.get_mut(&land).unwrap().abilities).push(
                make_mana_ability(ManaProduction::Fixed {
                    colors: vec![color],
                    contribution: ManaContribution::Base,
                }),
            );
        }
        let ability = make_mana_ability(ManaProduction::AnyProduceableBy {
            count: QuantityExpr::Fixed { value: 1 },
            measure: CouldProduceMeasure::Colors,
            land_filter: TargetFilter::Typed(
                TypedFilter::land().controller(ControllerRef::Opponent),
            ),
        })
        .player_scope(PlayerFilter::Opponent);
        let mut events = Vec::new();

        resolve_mana_ability(&mut state, source, PlayerId(0), &ability, &mut events, None).unwrap();

        assert_eq!(state.players[0].mana_pool.total(), 0);
        assert_eq!(state.players[1].mana_pool.total(), 1);
        assert_eq!(state.players[2].mana_pool.total(), 1);
        let recipient_colors = [
            state.players[1].mana_pool.unit_at(0).unwrap().color,
            state.players[2].mana_pool.unit_at(0).unwrap().color,
        ];
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::TappedForMana {
                player_id: PlayerId(0),
                source_id,
                produced,
                ..
            } if *source_id == source
                && *produced == recipient_colors
        )));
        let mut recipient_events: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ManaAbilityProduced {
                    player_id,
                    source_id,
                    produced,
                    ..
                } if *source_id == source => Some((*player_id, produced.clone())),
                _ => None,
            })
            .collect();
        recipient_events.sort_by_key(|(player, _)| *player);
        assert_eq!(
            recipient_events,
            vec![
                (PlayerId(1), vec![recipient_colors[0]]),
                (PlayerId(2), vec![recipient_colors[1]]),
            ],
            "each recipient receives one distinct aggregate ManaAbilityProduced event"
        );
    }

    fn gemstone_caverns_mana_ability() -> AbilityDefinition {
        let replacement = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: ManaColor::ALL.to_vec(),
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .condition(AbilityCondition::ConditionInstead {
            inner: Box::new(AbilityCondition::QuantityCheck {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::CountersOn {
                        scope: ObjectScope::Source,
                        counter_type: Some(CounterType::Generic("luck".to_string())),
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 1 },
            }),
        });

        let mut ability = make_mana_ability(ManaProduction::Colorless {
            count: QuantityExpr::Fixed { value: 1 },
        });
        ability.sub_ability = Some(Box::new(replacement));
        ability
    }

    use crate::game::test_fixtures::brushland_colored_ability;

    fn seed_pool_with(state: &mut GameState, player: PlayerId, color: ManaType, count: usize) {
        for _ in 0..count {
            state.players[player.0 as usize].mana_pool.add(ManaUnit {
                color,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: Vec::new(),
                grants: vec![],
                expiry: None,
            });
        }
    }

    fn seed_pool_with_restriction(
        state: &mut GameState,
        player: PlayerId,
        color: ManaType,
        restriction: ManaRestriction,
    ) {
        let _ = state.add_mana_to_pool(
            player,
            ManaUnit::new(color, ObjectId(0), false, vec![restriction]),
        );
    }

    fn expect_mana_ability_context(context: ManaChoiceContext) -> Box<PendingManaAbility> {
        match context {
            ManaChoiceContext::ManaAbility(pending) => pending,
            other => panic!("expected mana ability context, got {other:?}"),
        }
    }

    /// Skirk Prospector: "Sacrifice a Goblin: Add {R}". The sacrifice target is a
    /// *type* filter, not `SelfRef`, so the source survives and stays renewable.
    fn skirk_prospector_mana_ability() -> AbilityDefinition {
        make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Red],
            contribution: ManaContribution::Base,
        })
        .cost(AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Subtype("Goblin".to_string()))),
            1,
        )))
    }

    // ───────────────────────────────────────────────────────────────────────
    // CR 605.1a (2026 amendment) — the library-movement criterion.
    //
    // "An activated ability is a mana ability if ... its cost and effect don't
    // move any card to or from a library."
    //
    // Rows V1-V13 of the plan's verification matrix. Every negative below is
    // paired with a positive reach-guard in the SAME test, built from the SAME
    // builder with the minimal one-node delta, so a fixture that never reaches
    // the seam cannot pass vacuously.
    // ───────────────────────────────────────────────────────────────────────

    /// `{T}: Add {C}` — the minimal mana ability every row below perturbs.
    fn colorless_tap_mana_ability() -> AbilityDefinition {
        make_mana_ability(ManaProduction::Colorless {
            count: QuantityExpr::Fixed { value: 1 },
        })
    }

    /// `{T}: Add {C}` with the root activation cost replaced (CR 602.1a).
    fn mana_ability_with_cost(cost: AbilityCost) -> AbilityDefinition {
        colorless_tap_mana_ability().cost(cost)
    }

    /// A bare chain link carrying `effect` and no cost.
    fn link(effect: Effect) -> AbilityDefinition {
        AbilityDefinition::new(AbilityKind::Activated, effect)
    }

    /// `{T}: Add {C}` with `effect` chained as the `sub_ability` — an
    /// instruction this ability follows during its own resolution (CR 608.2c).
    fn mana_ability_with_sub_effect(effect: Effect) -> AbilityDefinition {
        let mut def = colorless_tap_mana_ability();
        def.sub_ability = Some(Box::new(link(effect)));
        def
    }

    /// `{T}: Add {C}` with a fully-specified chain link.
    fn mana_ability_with_sub(sub: AbilityDefinition) -> AbilityDefinition {
        let mut def = colorless_tap_mana_ability();
        def.sub_ability = Some(Box::new(sub));
        def
    }

    fn draw_one() -> Effect {
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        }
    }

    fn surveil_one() -> Effect {
        Effect::Surveil {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        }
    }

    fn scry_one() -> Effect {
        Effect::Scry {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        }
    }

    fn exile_cost(zone: Option<Zone>) -> AbilityCost {
        AbilityCost::Exile {
            count: 1,
            zone,
            filter: None,
        }
    }

    fn pay_life_one() -> AbilityCost {
        AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 1 },
        }
    }

    /// A `CreateDelayedTrigger` wrapping `effect` — CR 603.7a, a separate
    /// ability that resolves later (CR 603.3).
    fn delayed(effect: Effect) -> Effect {
        Effect::CreateDelayedTrigger {
            condition: DelayedTriggerCondition::AtNextPhase {
                phase: Phase::Upkeep,
            },
            effect: Box::new(link(effect)),
            uses_tracked_set: false,
        }
    }

    /// V1 — CR 605.1a + CR 701.17a: a **root** cost-side `Mill` disqualifies.
    /// Millikin / Deranged Assistant: `{T}, Mill a card: Add {C}`.
    #[test]
    fn mill_cost_is_not_a_mana_ability() {
        let millikin = mana_ability_with_cost(AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, AbilityCost::Mill { count: 1 }],
        });
        assert!(
            !is_mana_ability(&millikin),
            "CR 605.1a: a Mill cost moves a card from a library"
        );

        // Reach-guard, same builder, one-node delta: swap Mill for PayLife.
        let paid = mana_ability_with_cost(AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, pay_life_one()],
        });
        assert!(
            is_mana_ability(&paid),
            "the identical shape with a non-library cost IS a mana ability"
        );
    }

    /// V2 — cost recursion reaches `Composite`, `OneOf`, and `PerCounter.base`.
    /// The last two are exactly what `types::ability::cost_has_component` cannot
    /// see, which is why this criterion has its own recursive predicate.
    #[test]
    fn nested_cost_shapes_reach_the_library_predicate() {
        let composite = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
                AbilityCost::Tap,
                AbilityCost::Mill { count: 1 },
            ],
        };
        let one_of = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::OneOf {
                    costs: vec![
                        AbilityCost::Mill { count: 1 },
                        AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
                    ],
                },
            ],
        };
        let per_counter = AbilityCost::PerCounter {
            counter: CounterType::Generic("charge".to_string()),
            target: TargetFilter::SelfRef,
            base: Box::new(AbilityCost::Mill { count: 1 }),
        };
        for (label, cost) in [
            ("Composite", composite),
            ("OneOf nested in Composite", one_of),
            ("PerCounter base", per_counter),
        ] {
            assert!(
                !is_mana_ability(&mana_ability_with_cost(cost)),
                "{label}: nested Mill must disqualify"
            );
        }

        // Reach-guards: the same three shapes with PayLife in place of Mill.
        let composite_ok = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
                AbilityCost::Tap,
                pay_life_one(),
            ],
        };
        let one_of_ok = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::OneOf {
                    costs: vec![
                        pay_life_one(),
                        AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
                    ],
                },
            ],
        };
        let per_counter_ok = AbilityCost::PerCounter {
            counter: CounterType::Generic("charge".to_string()),
            target: TargetFilter::SelfRef,
            base: Box::new(pay_life_one()),
        };
        for (label, cost) in [
            ("Composite", composite_ok),
            ("OneOf nested in Composite", one_of_ok),
            ("PerCounter base", per_counter_ok),
        ] {
            assert!(
                is_mana_ability(&mana_ability_with_cost(cost)),
                "{label}: the non-library twin must stay a mana ability"
            );
        }
    }

    /// V2b — a cost on a **nested chain link** disqualifies. A root-only
    /// application of the cost criterion passes all three of these wrongly,
    /// because a `Mill` cost is not an `Effect` and no effect-shaped visitor can
    /// ever see it (CR 605.1a "its cost and effect" + CR 608.2c).
    #[test]
    fn mill_cost_on_a_chain_link_is_not_a_mana_ability() {
        let mill_link = || link(Effect::NoOp).cost(AbilityCost::Mill { count: 1 });
        let paid_link = || link(Effect::NoOp).cost(pay_life_one());

        let mut sub = colorless_tap_mana_ability();
        sub.sub_ability = Some(Box::new(mill_link()));
        assert!(!is_mana_ability(&sub), "sub_ability link cost");

        let mut els = colorless_tap_mana_ability();
        els.else_ability = Some(Box::new(mill_link()));
        assert!(!is_mana_ability(&els), "else_ability link cost");

        let mut modal = colorless_tap_mana_ability();
        modal.mode_abilities = vec![mill_link()];
        assert!(!is_mana_ability(&modal), "mode_abilities link cost");

        // Reach-guards: the same three links with a non-library cost. These
        // prove the walker reaches nested links at all, so the negatives above
        // are prunes of a real read rather than a miss.
        let mut sub_ok = colorless_tap_mana_ability();
        sub_ok.sub_ability = Some(Box::new(paid_link()));
        assert!(is_mana_ability(&sub_ok), "sub_ability link reached");

        let mut else_ok = colorless_tap_mana_ability();
        else_ok.else_ability = Some(Box::new(paid_link()));
        assert!(is_mana_ability(&else_ok), "else_ability link reached");

        let mut modal_ok = colorless_tap_mana_ability();
        modal_ok.mode_abilities = vec![paid_link()];
        assert!(is_mana_ability(&modal_ok), "mode_abilities link reached");
    }

    /// V2c — an `unless_pay` cost disqualifies. CR 118.12a routes the "unless
    /// [a player does something]" form into CR 118.12, which supplies "the
    /// action [do something] is a cost, **paid when the spell or ability
    /// resolves**" — so this arrives under CR 605.1a's *effect* limb via
    /// CR 608.2c, not under the CR 602.1a *activation cost* limb. Bare CR 118.12
    /// is the wrong citation for an "unless" form.
    #[test]
    fn unless_pay_mill_cost_is_not_a_mana_ability() {
        let mill_unless = crate::types::ability::UnlessPayModifier {
            kind: Default::default(),
            cost: AbilityCost::Mill { count: 1 },
            payer: TargetFilter::Opponent,
        };
        let paid_unless = crate::types::ability::UnlessPayModifier {
            kind: Default::default(),
            cost: pay_life_one(),
            payer: TargetFilter::Opponent,
        };

        assert!(
            !is_mana_ability(&colorless_tap_mana_ability().unless_pay(mill_unless.clone())),
            "CR 118.12a -> CR 118.12: an unless-pay Mill is a cost paid at resolution"
        );
        assert!(
            is_mana_ability(&colorless_tap_mana_ability().unless_pay(paid_unless.clone())),
            "reach-guard: the unless_pay leg is walked"
        );

        // Nested: an `unless_pay` on a chain link is reached too.
        assert!(!is_mana_ability(&mana_ability_with_sub(
            link(Effect::NoOp).unless_pay(mill_unless)
        )));
        assert!(is_mana_ability(&mana_ability_with_sub(
            link(Effect::NoOp).unless_pay(paid_unless)
        )));
    }

    /// V2e — the three **conditional** cost arms read their typed zone fields.
    ///
    /// This is the highest-consequence surface in the criterion, and it is the
    /// only one that fails DANGEROUS. Every other conditional fails safe (an
    /// ability wrongly keeps mana-ability status; zero cards affected today).
    /// These three fail by STRIPPING status: writing
    /// `AbilityCost::Exile { .. } => true` — dropping the zone read, a one-token
    /// slip — strips mana-ability status from 13 shipping cards: Elvish Spirit
    /// Guide, Simian Spirit Guide, Food Chain, Black Tulip, Cadaverous Bloom,
    /// Ether, Jack-o'-Lantern, Mirrored Lotus, Molt Tender, Rubble Rouser,
    /// Sunken Palace, Thornvault Forager, Titans' Nest.
    ///
    /// Both mutation directions are covered, and which assertion catches which
    /// is not symmetric:
    ///  - the **library** assertions fail under the `=> false` mutation;
    ///  - the **non-library** assertions fail under the `=> true` mutation.
    #[test]
    fn cost_axis_conditional_arms_read_their_typed_zone_fields() {
        // Library == disqualifying. Revert-failing for `=> false`.
        assert!(!is_mana_ability(&mana_ability_with_cost(exile_cost(Some(
            Zone::Library
        )))));
        assert!(!is_mana_ability(&mana_ability_with_cost(
            AbilityCost::ExileWithAggregate {
                filter: TargetFilter::SelfRef,
                function: crate::types::ability::AggregateFunction::Sum,
                property: crate::types::ability::ObjectProperty::ManaValue,
                comparator: Comparator::GE,
                value: 1,
                zone: Zone::Library,
            }
        )));
        assert!(!is_mana_ability(&mana_ability_with_cost(
            AbilityCost::ReturnToHand {
                count: 1,
                filter: None,
                from_zone: Some(Zone::Library),
            }
        )));

        // Non-library == still a mana ability. Revert-failing for `=> true`,
        // the strip-status direction, and therefore the PRIMARY guard for the
        // dangerous mutation — not optional decoration.
        //
        // `zone: None` is asserted EXPLICITLY and is the modal corpus value
        // (Black Tulip / Ether / Food Chain / Mirrored Lotus). It is `false`
        // because the classifier is static and cannot decide a missing zone on
        // EITHER payment path: `cost_payability::exile_cost_effective_zone` is
        // the authority for non-self costs only, and the `TargetFilter::SelfRef`
        // path short-circuits before it and resolves to the source's own current
        // zone (game state, which CR 605.2 forbids this classifier from
        // reading).
        for zone in [
            None,                    // black tulip / ether / food chain / mirrored lotus
            Some(Zone::Hand),        // elvish spirit guide / simian spirit guide
            Some(Zone::Graveyard),   // jack-o'-lantern / molt tender / titans' nest
            Some(Zone::Battlefield), // no shipping card, but the inferred default
        ] {
            assert!(
                is_mana_ability(&mana_ability_with_cost(exile_cost(zone))),
                "Exile {{ zone: {zone:?} }} must KEEP mana-ability status"
            );
        }
        assert!(is_mana_ability(&mana_ability_with_cost(
            AbilityCost::ExileWithAggregate {
                filter: TargetFilter::SelfRef,
                function: crate::types::ability::AggregateFunction::Sum,
                property: crate::types::ability::ObjectProperty::ManaValue,
                comparator: Comparator::GE,
                value: 1,
                zone: Zone::Graveyard,
            }
        )));
        // Grinning Ignus: `from_zone: None` means BATTLEFIELD.
        assert!(is_mana_ability(&mana_ability_with_cost(
            AbilityCost::ReturnToHand {
                count: 1,
                filter: None,
                from_zone: None,
            }
        )));
    }

    /// V3 — effect-side at the root `sub_ability` link. Chromatic Sphere:
    /// `{1}, {T}, Sacrifice this artifact: Add one mana of any color. Draw a
    /// card.`
    #[test]
    fn draw_in_sub_ability_is_not_a_mana_ability() {
        assert!(!is_mana_ability(&mana_ability_with_sub_effect(draw_one())));
        // Reach-guard: the identical fixture with Draw replaced by NoOp.
        assert!(is_mana_ability(&mana_ability_with_sub_effect(Effect::NoOp)));
    }

    /// V4 — effect-side at a **nested** `sub_ability` (depth >= 2). Deleting the
    /// recursive chain arm makes this pass wrongly.
    #[test]
    fn draw_at_nested_sub_ability_depth_is_not_a_mana_ability() {
        let mut inner = link(Effect::NoOp);
        inner.sub_ability = Some(Box::new(link(draw_one())));
        assert!(!is_mana_ability(&mana_ability_with_sub(inner)));

        let mut inner_ok = link(Effect::NoOp);
        inner_ok.sub_ability = Some(Box::new(link(Effect::NoOp)));
        assert!(is_mana_ability(&mana_ability_with_sub(inner_ok)));
    }

    /// V5 — effect-side at an `else_ability` link.
    #[test]
    fn draw_in_else_branch_is_not_a_mana_ability() {
        let mut def = colorless_tap_mana_ability();
        def.else_ability = Some(Box::new(link(draw_one())));
        assert!(!is_mana_ability(&def));

        let mut ok = colorless_tap_mana_ability();
        ok.else_ability = Some(Box::new(link(Effect::NoOp)));
        assert!(is_mana_ability(&ok));
    }

    /// V5b — effect-side in a `mode_abilities` entry.
    #[test]
    fn draw_in_a_mode_is_not_a_mana_ability() {
        let mut def = colorless_tap_mana_ability();
        def.mode_abilities = vec![link(draw_one())];
        assert!(!is_mana_ability(&def));

        let mut ok = colorless_tap_mana_ability();
        ok.mode_abilities = vec![link(Effect::NoOp)];
        assert!(is_mana_ability(&ok));
    }

    /// V6 — the criterion does NOT narrow ordinary mana abilities. This guards
    /// the over-narrowing direction across every shape the corpus actually
    /// carries, including a real `Exile`-cost card.
    #[test]
    fn library_criterion_does_not_narrow_ordinary_mana_abilities() {
        // Plain `{T}: Add {C}`.
        assert!(is_mana_ability(&colorless_tap_mana_ability()));
        // "Sacrifice a Goblin: Add {R}" — the existing builder.
        assert!(is_mana_ability(&skirk_prospector_mana_ability()));
        // Loot, the Pathfinder: `Exhaust — {G}, {T}: Add three mana of any one
        // color.` The only mana ability in the corpus carrying an `ability_tag`.
        let loot = make_mana_ability(ManaProduction::AnyOneColor {
            count: QuantityExpr::Fixed { value: 3 },
            color_options: ManaColor::ALL.to_vec(),
            contribution: ManaContribution::Base,
        })
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
                AbilityCost::Tap,
            ],
        });
        assert!(is_mana_ability(&loot));

        // Elvish Spirit Guide: "Exile this creature from your hand: Add {G}."
        // NOTE the wording — "this **creature**", not "this card"; "Exile this
        // card from your hand" is SIMIAN Spirit Guide. Same AST shape either
        // way: `Exile { zone: Some(Hand), filter: Some(SelfRef) }`.
        let spirit_guide = |zone: Option<Zone>| {
            make_mana_ability(ManaProduction::Fixed {
                colors: vec![ManaColor::Green],
                contribution: ManaContribution::Base,
            })
            .cost(AbilityCost::Exile {
                count: 1,
                zone,
                filter: Some(TargetFilter::SelfRef),
            })
        };
        assert!(
            is_mana_ability(&spirit_guide(Some(Zone::Hand))),
            "Elvish Spirit Guide must remain a mana ability"
        );
        // Minimal one-field delta, so the pair isolates the zone read itself.
        assert!(
            !is_mana_ability(&spirit_guide(Some(Zone::Library))),
            "the same cost with zone=Library is disqualifying"
        );

        // Paired negative for each positive shape: add a Mill cost.
        for def in [
            colorless_tap_mana_ability(),
            skirk_prospector_mana_ability(),
            loot,
        ] {
            let base_cost = def.cost.clone().unwrap_or(AbilityCost::Tap);
            let milled = def.cost(AbilityCost::Composite {
                costs: vec![base_cost, AbilityCost::Mill { count: 1 }],
            });
            assert!(
                !is_mana_ability(&milled),
                "a Mill cost disqualifies every shape"
            );
        }
    }

    /// V7 — `Scry` does NOT disqualify, but `Surveil` does. The two keyword
    /// actions differ on exactly the axis under test, which is why they must
    /// never share an arm: CR 701.22a scry puts cards on the bottom or top of
    /// **your library** (every card starts and ends in the same library), while
    /// CR 701.25a surveil can put them **into your graveyard**.
    ///
    /// A real shipping card depends on this: The Secret Lair, `{T}, Say the
    /// secret word: Add one mana of any color. Scry 1. You gain 1 life.`
    #[test]
    fn scry_does_not_disqualify_but_surveil_does() {
        assert!(
            is_mana_ability(&mana_ability_with_sub_effect(scry_one())),
            "CR 701.22a: scry reorders WITHIN a library — The Secret Lair"
        );
        assert!(
            !is_mana_ability(&mana_ability_with_sub_effect(surveil_one())),
            "CR 701.25a: surveil can put cards into a graveyard"
        );
    }

    /// V8 — library-adjacent effects that move nothing to or from a library.
    #[test]
    fn library_reorder_reveal_and_other_decks_do_not_disqualify() {
        let benign = [
            // CR 701.24a: "randomize the cards WITHIN it".
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
            // CR 701.20b: "Revealing a card doesn't cause it to leave the zone
            // it's in."
            Effect::RevealTop {
                player: TargetFilter::Controller,
                count: 1,
            },
            // CR 701.30a: the top card goes to the bottom or stays on top — of
            // its own library either way.
            Effect::Clash,
            // CR 901.4: plane and phenomenon cards remain in the COMMAND ZONE.
            Effect::ArrangePlanarDeckTop {
                count: QuantityExpr::Fixed { value: 2 },
                keep_on_top: QuantityExpr::Fixed { value: 1 },
            },
            // CR 701.51b + CR 718.2: the Attraction deck is in the command zone.
            Effect::OpenAttractions { count: 1 },
        ];
        for effect in benign {
            assert!(
                is_mana_ability(&mana_ability_with_sub_effect(effect.clone())),
                "{effect:?} moves no card to or from a library"
            );
        }
        // Paired negative in the same test: a Mill link in the same position.
        assert!(!is_mana_ability(&mana_ability_with_sub_effect(
            Effect::Mill {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
                destination: Zone::Graveyard,
                position: crate::types::ability::LibraryPosition::Top,
            }
        )));
    }

    /// V9 — the registered-later boundary holds at a chain-link root. Barbed
    /// Sextant / Brass Infiniscope put their draw inside a delayed triggered
    /// ability (CR 603.7a), which goes on the stack later as its own object
    /// (CR 603.3), so it is not an instruction THIS ability follows (CR 608.2c).
    #[test]
    fn delayed_trigger_payload_is_not_this_abilitys_effect() {
        assert!(
            is_mana_ability(&mana_ability_with_sub_effect(delayed(draw_one()))),
            "CR 603.7a: a delayed trigger's payload is a separate ability"
        );
        // Reach-guard: Chromatic Sphere — the SAME Draw, not wrapped.
        assert!(
            !is_mana_ability(&mana_ability_with_sub_effect(draw_one())),
            "the unwrapped Draw in the same position DOES disqualify"
        );
    }

    /// V9b — the boundary holds at DEPTH >= 1. This is the central falsifier: a
    /// design that prunes only at chain-link roots and then delegates to an
    /// unscoped walker reaches the delayed trigger's payload through any inline
    /// branch carrier and wrongly disqualifies.
    #[test]
    fn boundary_holds_under_an_inline_choice_carrier() {
        let wrapped = delayed(draw_one());

        let carriers: Vec<(&str, Effect)> = vec![
            (
                "ChooseOneOf",
                Effect::ChooseOneOf {
                    chooser: PlayerFilter::Controller,
                    branches: vec![link(wrapped.clone())],
                    kind: ChooseOneOfKind::Ordinary,
                },
            ),
            (
                "FlipCoin win branch",
                Effect::FlipCoins {
                    flips: crate::types::ability::CoinFlipRun::single(),
                    win_effect: Some(Box::new(link(wrapped.clone()))),
                    lose_effect: None,
                    flipper: TargetFilter::Controller,
                },
            ),
            (
                "RollDie result branch",
                Effect::RollDie {
                    count: QuantityExpr::Fixed { value: 1 },
                    sides: 20,
                    results: vec![crate::types::ability::DieResultBranch {
                        min: 1,
                        max: 20,
                        effect: Box::new(link(wrapped.clone())),
                    }],
                    modifier: None,
                },
            ),
            (
                "RevealFromHand on_decline",
                Effect::RevealFromHand {
                    filter: TargetFilter::Controller,
                    on_decline: Some(Box::new(link(wrapped.clone()))),
                },
            ),
        ];
        for (label, carrier) in &carriers {
            assert!(
                is_mana_ability(&mana_ability_with_sub_effect(carrier.clone())),
                "{label}: the boundary must hold one level down"
            );
        }

        // `AbilityCost::EffectCost` re-enters the effect walk from the cost
        // axis, so the scope must be threaded there too.
        assert!(is_mana_ability(&mana_ability_with_cost(
            AbilityCost::EffectCost {
                effect: Box::new(wrapped),
            }
        )));

        // Reach-guards: the same carriers with a BARE Draw, no wrapper. These
        // prove each carrier is descended at all, so the positives above are
        // boundary prunes rather than unreached subtrees.
        let bare_carriers: Vec<(&str, Effect)> = vec![
            (
                "ChooseOneOf",
                Effect::ChooseOneOf {
                    chooser: PlayerFilter::Controller,
                    branches: vec![link(draw_one())],
                    kind: ChooseOneOfKind::Ordinary,
                },
            ),
            (
                "FlipCoin win branch",
                Effect::FlipCoins {
                    flips: crate::types::ability::CoinFlipRun::single(),
                    win_effect: Some(Box::new(link(draw_one()))),
                    lose_effect: None,
                    flipper: TargetFilter::Controller,
                },
            ),
            (
                "RollDie result branch",
                Effect::RollDie {
                    count: QuantityExpr::Fixed { value: 1 },
                    sides: 20,
                    results: vec![crate::types::ability::DieResultBranch {
                        min: 1,
                        max: 20,
                        effect: Box::new(link(draw_one())),
                    }],
                    modifier: None,
                },
            ),
            (
                "RevealFromHand on_decline",
                Effect::RevealFromHand {
                    filter: TargetFilter::Controller,
                    on_decline: Some(Box::new(link(draw_one()))),
                },
            ),
        ];
        for (label, carrier) in &bare_carriers {
            assert!(
                !is_mana_ability(&mana_ability_with_sub_effect(carrier.clone())),
                "{label}: reach-guard — the carrier IS descended"
            );
        }
        assert!(!is_mana_ability(&mana_ability_with_cost(
            AbilityCost::EffectCost {
                effect: Box::new(draw_one()),
            }
        )));
    }

    /// V9c — the boundary covers the replacement family, the emblem, and the
    /// token's granted abilities. Each REGISTERS something rather than moving a
    /// card during this resolution: CR 614.1 primary (a replacement applying to
    /// a later event or to another object is NOT a self-replacement effect under
    /// CR 614.15, so CR 605.1a's carve-out does not reach it), CR 114.1 for the
    /// emblem, CR 111.1 for the token, CR 611.2 for
    /// a granted continuous effect.
    #[test]
    fn replacement_emblem_and_token_payloads_are_not_this_abilitys_effect() {
        fn granting_static(effect: Effect) -> StaticDefinition {
            let mut def = StaticDefinition::new(StaticMode::Continuous);
            def.modifications = vec![ContinuousModification::GrantAbility {
                definition: Box::new(link(effect)),
            }];
            def
        }

        let wrapped: Vec<(&str, Effect)> = vec![
            (
                "CreateDrawReplacement",
                Effect::CreateDrawReplacement {
                    replacement_effect: Box::new(link(draw_one())),
                },
            ),
            (
                "CreateEmblem",
                Effect::CreateEmblem {
                    kind: Default::default(),
                    statics: vec![granting_static(draw_one())],
                    triggers: vec![],
                },
            ),
            (
                "GenericEffect granted ability",
                Effect::GenericEffect {
                    static_abilities: vec![granting_static(draw_one())],
                    duration: Some(Duration::UntilEndOfTurn),
                    target: None,
                    end_cost: None,
                },
            ),
            (
                "Token granted ability",
                Effect::Token {
                    attack_requirement: None,
                    enters_blocking: None,
                    name: "Test".to_string(),
                    power: crate::types::ability::PtValue::Fixed(1),
                    toughness: crate::types::ability::PtValue::Fixed(1),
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
                    static_abilities: vec![granting_static(Effect::Mill {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                        destination: Zone::Graveyard,
                        position: crate::types::ability::LibraryPosition::Top,
                    })],
                    enter_with_counters: vec![],
                    additional_members: Vec::new(),
                },
            ),
        ];
        for (label, effect) in &wrapped {
            assert!(
                is_mana_ability(&mana_ability_with_sub_effect(effect.clone())),
                "{label}: the registered payload belongs to a later resolution \
                 or to another object"
            );
        }

        // Reach-guards: the unwrapped mover in the same chain position.
        assert!(!is_mana_ability(&mana_ability_with_sub_effect(draw_one())));
        assert!(!is_mana_ability(&mana_ability_with_sub_effect(
            Effect::Mill {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
                destination: Zone::Graveyard,
                position: crate::types::ability::LibraryPosition::Top,
            }
        )));
    }

    /// V9d — inline carriers are STILL descended (guards over-pruning). These
    /// are branches of this resolution (CR 608.2c), not separate abilities.
    #[test]
    fn inline_carriers_are_still_descended() {
        let movers: Vec<(&str, Effect)> = vec![
            (
                "ChooseOneOf",
                Effect::ChooseOneOf {
                    chooser: PlayerFilter::Controller,
                    branches: vec![link(draw_one()), link(Effect::NoOp)],
                    kind: ChooseOneOfKind::Ordinary,
                },
            ),
            (
                "FlipCoin lose branch",
                Effect::FlipCoins {
                    flips: crate::types::ability::CoinFlipRun::single(),
                    win_effect: None,
                    lose_effect: Some(Box::new(link(draw_one()))),
                    flipper: TargetFilter::Controller,
                },
            ),
            (
                "SeparateIntoPiles chosen pile",
                Effect::SeparateIntoPiles {
                    partition_subject: crate::types::ability::VoterScope::AllPlayers,
                    separator: None,
                    pile_chooser: None,
                    pile_faces: None,
                    object_filter: TargetFilter::Controller,
                    chooser: PlayerScope::Controller,
                    chosen_pile_effect: Box::new(link(draw_one())),
                    pile_source: crate::types::ability::PileSource::Battlefield,
                    unchosen_pile_effect: None,
                },
            ),
            (
                "Vote outcome template",
                Effect::Vote {
                    choices: vec!["a".to_string(), "b".to_string()],
                    per_choice_effect: vec![
                        Box::new(link(draw_one())),
                        Box::new(link(Effect::NoOp)),
                    ],
                    starting_with: ControllerRef::You,
                    voter_scope: crate::types::ability::VoterScope::AllPlayers,
                    tally_mode: crate::types::ability::VoteTally::PerVote,
                    subject: crate::types::ability::VoteSubject::Named,
                    visibility: crate::types::ability::VoteVisibility::Open,
                },
            ),
        ];
        for (label, effect) in &movers {
            assert!(
                !is_mana_ability(&mana_ability_with_sub_effect(effect.clone())),
                "{label}: an inline branch is part of THIS resolution"
            );
        }

        // Reach-guards: the same carriers with NoOp in place of Draw.
        let benign: Vec<Effect> = vec![
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Controller,
                branches: vec![link(Effect::NoOp), link(Effect::NoOp)],
                kind: ChooseOneOfKind::Ordinary,
            },
            Effect::FlipCoins {
                flips: crate::types::ability::CoinFlipRun::single(),
                win_effect: None,
                lose_effect: Some(Box::new(link(Effect::NoOp))),
                flipper: TargetFilter::Controller,
            },
            Effect::SeparateIntoPiles {
                partition_subject: crate::types::ability::VoterScope::AllPlayers,
                separator: None,
                pile_chooser: None,
                pile_faces: None,
                object_filter: TargetFilter::Controller,
                chooser: PlayerScope::Controller,
                chosen_pile_effect: Box::new(link(Effect::NoOp)),
                pile_source: crate::types::ability::PileSource::Battlefield,
                unchosen_pile_effect: None,
            },
            Effect::Vote {
                choices: vec!["a".to_string(), "b".to_string()],
                per_choice_effect: vec![Box::new(link(Effect::NoOp)), Box::new(link(Effect::NoOp))],
                starting_with: ControllerRef::You,
                voter_scope: crate::types::ability::VoterScope::AllPlayers,
                tally_mode: crate::types::ability::VoteTally::PerVote,
                subject: crate::types::ability::VoteSubject::Named,
                visibility: crate::types::ability::VoteVisibility::Open,
            },
        ];
        for effect in benign {
            assert!(is_mana_ability(&mana_ability_with_sub_effect(effect)));
        }
    }

    /// V10 — CR 603.12 reflexive links are excluded. Shaun & Rebecca, Agents:
    /// `{T}: Add {C}. When you do, mill two cards.` A reflexive triggered
    /// ability follows the rules for delayed triggered abilities (CR 603.7) and
    /// goes on the stack the next time a player would receive priority
    /// (CR 603.3) — the CR 603.12 exception is about WHEN the trigger condition
    /// is checked, not about when the ability resolves.
    #[test]
    fn reflexive_when_you_do_link_is_a_separate_ability() {
        let mill_two = || {
            link(Effect::Mill {
                count: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Controller,
                destination: Zone::Graveyard,
                position: crate::types::ability::LibraryPosition::Top,
            })
        };

        let reflexive = mill_two().condition(AbilityCondition::WhenYouDo);
        assert!(
            is_mana_ability(&mana_ability_with_sub(reflexive)),
            "CR 603.12 -> CR 603.7 -> CR 603.3: a 'when you do' link is a \
             SEPARATE triggered ability"
        );

        // Reach-guard: the same chain with no condition at all.
        assert!(
            !is_mana_ability(&mana_ability_with_sub(mill_two())),
            "an unconditioned Mill link is part of this resolution"
        );

        // And the guard must key on `WhenYouDo` ALONE. "If you do, ..." is
        // CR 608.2c — one instruction conditional on another within the SAME
        // resolution — and must keep being descended. Widening the guard to the
        // engine's broader reflexive predicate (which unions the two because it
        // answers the skip-on-decline question) fails this assertion.
        let if_you_do = mill_two().condition(AbilityCondition::EffectOutcome {
            signal: crate::types::ability::EffectOutcomeSignal::OptionalEffectPerformed,
        });
        assert!(
            !is_mana_ability(&mana_ability_with_sub(if_you_do)),
            "an 'if you do' rider is CR 608.2c, not CR 603.12"
        );
    }

    /// V10b — the reflexive boundary holds on the COST axis too, because both
    /// walkers consult ONE authority (`scope_prunes_nested_ability`). Removing
    /// that call from the cost walker fails this row while leaving V10 green.
    #[test]
    fn reflexive_link_cost_is_also_excluded() {
        let reflexive_cost = link(Effect::NoOp)
            .cost(AbilityCost::Mill { count: 1 })
            .condition(AbilityCondition::WhenYouDo);
        assert!(
            is_mana_ability(&mana_ability_with_sub(reflexive_cost)),
            "the reflexive link's cost is the SEPARATE ability's cost"
        );

        // Reach-guard: the identical link without the condition (V2b's shape),
        // proving the cost walker reaches nested links at all — so the positive
        // above is a prune, not a miss.
        let plain_cost = link(Effect::NoOp).cost(AbilityCost::Mill { count: 1 });
        assert!(!is_mana_ability(&mana_ability_with_sub(plain_cost)));
    }

    /// V11 — `Effect::Mana`'s `grants` are deliberately NOT descended. Gilanra,
    /// Caller of Wirewood: `{T}: Add {G}. When you spend this mana to cast a
    /// spell with mana value 6 or greater, draw a card.` The rider is a
    /// `ManaSpellGrant::TriggerOnSpend` — CR 603.3, a separate triggered ability
    /// that fires when the mana is LATER spent, in a different resolution.
    ///
    /// `Effect::Mana` is the root of 100% of this classifier's inputs, so a
    /// "helpful" descent into `grants` here would misclassify Gilanra and
    /// Path of Ancestry. A future descent fails this test.
    #[test]
    fn mana_spend_grant_rider_is_a_separate_ability() {
        let gilanra = {
            let mut def = make_mana_ability(ManaProduction::Fixed {
                colors: vec![ManaColor::Green],
                contribution: ManaContribution::Base,
            });
            if let Effect::Mana { grants, .. } = &mut *def.effect {
                grants.push(crate::types::mana::ManaSpellGrant::TriggerOnSpend {
                    filter: TargetFilter::Any,
                    ability: Box::new(link(draw_one())),
                });
            } else {
                panic!("make_mana_ability must build an Effect::Mana");
            }
            def
        };
        assert!(
            is_mana_ability(&gilanra),
            "CR 603.3: a TriggerOnSpend rider is a separate triggered ability"
        );

        // Reach-guard: the SAME Draw moved from `grants` to a plain chain link.
        assert!(!is_mana_ability(&mana_ability_with_sub_effect(draw_one())));
    }

    /// V12 — the zone-conditional effect arms read their typed fields, and
    /// `Effect::Dig` is UNCONDITIONAL.
    ///
    /// `DigSource` is **not** a library-vs-not axis: under `PriorLook` the cards
    /// are still in `player.library` (the look-only pass takes an iterator slice
    /// and returns without removing them), so the library is the origin under
    /// BOTH variants. A `source ==` test here — or a test on
    /// `destination`/`rest_destination` — reproduces the same error on a
    /// different field.
    #[test]
    fn zone_conditional_arms_read_their_typed_fields() {
        fn dig(source: crate::types::ability::DigSource) -> Effect {
            Effect::Dig {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 1 },
                destination: None,
                keep_count: Some(1),
                keep_count_expr: None,
                up_to: false,
                filter: TargetFilter::Any,
                rest_destination: None,
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: crate::types::ability::DigRestOrder::Preserve,
                reveal: false,
                enter_tapped: false,
                enters_attacking: false,
                source,
                enter_with_counters: vec![],
                second_keep: None,
                constraint: None,
            }
        }
        fn change_zone(origin: Option<Zone>, destination: Zone, target: TargetFilter) -> Effect {
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin,
                destination,
                target,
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
        fn search(source_zones: Vec<Zone>) -> Effect {
            Effect::SearchLibrary {
                zone_selection: Default::default(),
                source_zones,
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: crate::types::ability::SearchSelectionConstraint::None,
                split: None,
            }
        }
        fn counter(
            zone: Option<crate::types::ability::SpellStackToGraveyardReplacement>,
        ) -> Effect {
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: None,
                countered_spell_zone: zone,
            }
        }
        fn pay_cost(cost: AbilityCost) -> Effect {
            Effect::PayCost {
                cost,
                scale: None,
                payer: TargetFilter::Controller,
            }
        }

        // Library-touching configurations disqualify.
        let disqualifying: Vec<(&str, Effect)> = vec![
            ("SearchLibrary[Library]", search(vec![Zone::Library])),
            (
                "ChangeZone destination=Library",
                change_zone(None, Zone::Library, TargetFilter::SelfRef),
            ),
            (
                "ChangeZone origin=Library",
                change_zone(Some(Zone::Library), Zone::Graveyard, TargetFilter::SelfRef),
            ),
            (
                "ChangeZone origin=None, zone in the filter",
                change_zone(
                    None,
                    Zone::Battlefield,
                    TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature).properties(vec![
                        FilterProp::InZone {
                            zone: Zone::Library,
                        },
                    ])),
                ),
            ),
            (
                "Counter countered_spell_zone=Library",
                counter(Some(
                    crate::types::ability::SpellStackToGraveyardReplacement::Library {
                        position: crate::types::ability::LibraryPosition::Top,
                    },
                )),
            ),
            ("PayCost{Mill}", pay_cost(AbilityCost::Mill { count: 1 })),
            (
                "Dig{Library}",
                dig(crate::types::ability::DigSource::Library),
            ),
            (
                "Dig{PriorLook}",
                dig(crate::types::ability::DigSource::PriorLook),
            ),
        ];
        for (label, effect) in &disqualifying {
            assert!(
                !is_mana_ability(&mana_ability_with_sub_effect(effect.clone())),
                "{label} moves a card to or from a library"
            );
        }

        // Each CONDITIONAL arm with its non-library value — the reach-guards
        // that prove the arms are evaluated rather than hardcoded.
        let keeps: Vec<(&str, Effect)> = vec![
            ("SearchLibrary[Graveyard]", search(vec![Zone::Graveyard])),
            (
                "ChangeZone graveyard->battlefield",
                change_zone(Some(Zone::Graveyard), Zone::Battlefield, TargetFilter::Any),
            ),
            ("Counter{None}", counter(None)),
            ("PayCost{PayLife}", pay_cost(pay_life_one())),
            // For `Dig` the reach-guard is `Scry` — a genuine look-at-a-library
            // WITHOUT moving anything, which is the axis Dig actually differs
            // on. Round 2 used `Dig{PriorLook} => true` as this guard; that
            // pinned the wrong answer and is deliberately NOT reinstated.
            ("Scry", scry_one()),
        ];
        for (label, effect) in &keeps {
            assert!(
                is_mana_ability(&mana_ability_with_sub_effect(effect.clone())),
                "{label} must keep mana-ability status"
            );
        }
    }

    /// V12b — exactly ONE of `SpellStackToGraveyardReplacement`'s four carriers
    /// is read, and the asymmetry is the design.
    ///
    /// CR 605.1a scopes the criterion to "**its** cost and effect", so the
    /// question is not "does this field mention a library" but "whose resolution
    /// does the movement happen in".
    ///  - `Counter.countered_spell_zone` IS read. CR 608.2c cites Memory Lapse's
    ///    exact text ("Counter target spell. If that spell is countered this
    ///    way, put it on top of its owner's library instead of into its owner's
    ///    graveyard") as its OWN worked example of instructions this ability
    ///    follows; CR 701.6a puts the countered spell in the graveyard during
    ///    this resolution and the rider redirects that same event. Per CR 614.15
    ///    it is a SELF-replacement effect, which CR 605.1a's closing sentence
    ///    explicitly does NOT exclude.
    ///  - `FreeCastFromZones.graveyard_replacement` and
    ///    `CastingPermission::ExileWithAltCost.graveyard_replacement` are NOT
    ///    read. Each replaces the CAST SPELL'S OWN LATER RESOLUTION at its
    ///    CR 608.2n graveyard step ("as the final part of an instant or sorcery
    ///    spell's resolution"). That later resolution belongs to a different
    ///    object, so the rider is not this ability's own effect, so it is not a
    ///    self-replacement effect under CR 614.15, so CR 605.1a's closing
    ///    sentence says do not take it into account.
    ///
    /// Making the three arms symmetric fails this test, which is exactly its
    /// purpose. The configuration has ZERO cards today, so no census, coverage
    /// report, or card-level test can see it — this row is what makes the
    /// verdict durable against a later round re-deriving it.
    #[test]
    fn only_counter_reads_the_stack_to_graveyard_replacement() {
        use crate::types::ability::{
            CastingPermission, LibraryPosition, SpellStackToGraveyardReplacement,
        };

        let library_rider = || SpellStackToGraveyardReplacement::Library {
            position: LibraryPosition::Top,
        };
        let exile_with_alt_cost = |graveyard_replacement: Option<
            SpellStackToGraveyardReplacement,
        >| CastingPermission::ExileWithAltCost {
            source_id: None,
            cost_provenance: crate::types::ability::ExileGrantCostProvenance::Alternative,
            cost: ManaCost::generic(0),
            cast_transformed: false,
            constraint: None,
            granted_to: None,
            resolution_cleanup: None,
            duration: None,
            graveyard_replacement,
            enters_with_counter: None,
            enters_with_modifications: Default::default(),
            mana_spend_permission: None,
            cast_cost_modifier: None,
            single_use_group: None,
            alt_ability_cost: None,
        };
        let grant = |graveyard_replacement: Option<SpellStackToGraveyardReplacement>| {
            Effect::GrantCastingPermission {
                permission: exile_with_alt_cost(graveyard_replacement),
                target: TargetFilter::Any,
                grantee: crate::types::ability::PermissionGrantee::AbilityController,
            }
        };
        let free_cast =
            |zones: Vec<Zone>, graveyard_replacement: Option<SpellStackToGraveyardReplacement>| {
                Effect::FreeCastFromZones {
                    count: Some(1),
                    max_total_mv: None,
                    filter: TargetFilter::Any,
                    zones,
                    graveyard_replacement,
                }
            };

        // (1) `Counter`'s rider IS read: this ability's own resolution moves the
        // card from the stack to a library.
        assert!(!is_mana_ability(&mana_ability_with_sub_effect(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: None,
                countered_spell_zone: Some(library_rider()),
            }
        )));
        // ... and its positive control: the same node with no rider.
        assert!(is_mana_ability(&mana_ability_with_sub_effect(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: None,
                countered_spell_zone: None,
            }
        )));

        // (2) `FreeCastFromZones` reads `zones` ONLY.
        assert!(
            is_mana_ability(&mana_ability_with_sub_effect(free_cast(
                vec![Zone::Graveyard],
                Some(library_rider())
            ))),
            "graveyard_replacement is a rider on the CAST SPELL's later resolution"
        );
        // Positive control via the `zones` leg — proves the arm is reached and
        // genuinely discriminating rather than hardcoded `false`.
        assert!(
            !is_mana_ability(&mana_ability_with_sub_effect(free_cast(
                vec![Zone::Library],
                None
            ))),
            "the `zones` leg IS read"
        );

        // (3) `GrantCastingPermission` is not descended: the same answer with
        // and without the field, proving it is genuinely not consulted rather
        // than accidentally agreeing.
        assert!(is_mana_ability(&mana_ability_with_sub_effect(grant(Some(
            library_rider()
        )))));
        assert!(is_mana_ability(&mana_ability_with_sub_effect(grant(None))));

        // `GrantCastingPermission` is UNCONDITIONALLY false, so no input to it
        // can ever produce a `false` — both halves of the pair above assert
        // `true` and would also pass on a malformed fixture that never reached
        // the walked tree at all. This same-position control closes that hole:
        // a library mover at the identical depth MUST disqualify.
        assert!(
            !is_mana_ability(&mana_ability_with_sub_effect(
                Effect::PutAtLibraryPosition {
                    target: TargetFilter::SelfRef,
                    count: QuantityExpr::Fixed { value: 1 },
                    position: LibraryPosition::Top,
                    arranger: None,
                }
            )),
            "positive control: the chain position the grant occupies IS walked"
        );
    }

    /// V13 — `is_renewable_mana_ability` is NOT narrowed by the library
    /// criterion. The divergence IS the assertion: a Millikin stops being a
    /// rules mana ability (CR 605.1a criterion 4) while remaining a manabase
    /// permanent, which is why the development predicate composes on
    /// `produces_mana_on_activation` and not on `is_mana_ability`.
    #[test]
    fn renewable_predicate_survives_the_library_criterion() {
        let millikin = mana_ability_with_cost(AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, AbilityCost::Mill { count: 1 }],
        });
        assert!(
            !is_mana_ability(&millikin),
            "CR 605.1a criterion 4: Millikin's Mill cost disqualifies it"
        );
        assert!(
            is_renewable_mana_ability(&millikin),
            "but Millikin is still a standing manabase permanent — composing \
             the development predicate on the rules predicate would delete it \
             from manabase development and mulligan keep_tier"
        );
    }

    /// Row 4a — CR 701.21: one-shot self-sacrificing mana sources are NOT
    /// renewable. Gold is the constraint discriminator: its cost is a **bare**
    /// `Sacrifice` (not wrapped in a `Composite` like Treasure's), so a
    /// `Composite`-only implementation passes the Treasure assertion and fails
    /// this one. Driven through the production `predefined_token_abilities`
    /// materialization path, which is what actually lands on a live `GameObject`.
    #[test]
    fn treasure_and_gold_are_not_renewable_mana_abilities() {
        let treasure = crate::game::effects::token::predefined_token_abilities("Treasure");
        let gold = crate::game::effects::token::predefined_token_abilities("Gold");
        assert_eq!(treasure.len(), 1);
        assert_eq!(gold.len(), 1);

        // Positive control: both ARE mana abilities. This proves the exclusion
        // comes from the sacrifice clause and not from a failure to classify as
        // a mana ability at all.
        assert!(is_mana_ability(&treasure[0]));
        assert!(is_mana_ability(&gold[0]));

        assert!(
            !is_renewable_mana_ability(&treasure[0]),
            "Treasure ({{T}}, Sacrifice) is a one-shot source, not development"
        );
        assert!(
            !is_renewable_mana_ability(&gold[0]),
            "Gold's cost is a BARE Sacrifice — a Composite-only match misses it"
        );
    }

    /// Row 4b — CR 701.21a: sacrificing *another* permanent leaves the source on
    /// the battlefield, so a sac-outlet mana ability stays renewable. A
    /// filter-agnostic implementation (reusing `cost_includes_sacrifice` /
    /// `ManaSourcePenalty::Sacrifices`) fails this row.
    #[test]
    fn non_self_sacrifice_mana_outlet_stays_renewable() {
        assert!(
            is_renewable_mana_ability(&skirk_prospector_mana_ability()),
            "\"Sacrifice a Goblin: Add {{R}}\" keeps its source — still development"
        );

        // Paired negative: the identical shape with a SelfRef filter is excluded.
        let self_sac = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Red],
            contribution: ManaContribution::Base,
        })
        .cost(AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::SelfRef,
            1,
        )));
        assert!(!is_renewable_mana_ability(&self_sac));
    }

    /// A self-returning mana source (Grinning Ignus class) is a one-shot
    /// conversion from the standing manabase, whether its return cost is bare
    /// or composed with a tap cost.
    #[test]
    fn self_return_to_hand_mana_source_is_not_renewable() {
        let bare_return = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Red],
            contribution: ManaContribution::Base,
        })
        .cost(AbilityCost::ReturnToHand {
            count: 1,
            filter: Some(TargetFilter::SelfRef),
            from_zone: None,
        });
        assert!(!is_renewable_mana_ability(&bare_return));

        let composite_return = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Red],
            contribution: ManaContribution::Base,
        })
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::ReturnToHand {
                    count: 1,
                    filter: Some(TargetFilter::SelfRef),
                    from_zone: None,
                },
            ],
        });

        assert!(!is_renewable_mana_ability(&composite_return));
    }

    /// Row 4c — Powerstone and Treasure are both artifact tokens differing only in
    /// cost shape (bare `Tap` vs `Composite{Tap, Sacrifice}`), so this proves the
    /// discriminator is the sacrifice clause rather than the token-ness.
    #[test]
    fn powerstone_is_a_renewable_mana_ability() {
        let powerstone = crate::game::effects::token::predefined_token_abilities("Powerstone");
        assert_eq!(powerstone.len(), 1);
        assert!(is_renewable_mana_ability(&powerstone[0]));
    }

    #[test]
    fn mana_api_type_detected_as_mana_ability() {
        let def = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Green],
            contribution: ManaContribution::Base,
        });
        assert!(is_mana_ability(&def));
    }

    #[test]
    fn is_mana_ability_serialized_only_when_true() {
        // The AbilityDefinition Serialize impl emits the derived `is_mana_ability`
        // UI key (skip_serializing_if = is_false), so the client routes mana-tap
        // affordances off this engine flag instead of introspecting the effect AST.
        let mana = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Green],
            contribution: ManaContribution::Base,
        });
        let mana_json = serde_json::to_value(&mana).unwrap();
        assert_eq!(mana_json["is_mana_ability"], serde_json::json!(true));

        let non_mana = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
        )
        .cost(AbilityCost::Tap);
        let non_mana_json = serde_json::to_value(&non_mana).unwrap();
        assert!(non_mana_json.get("is_mana_ability").is_none());
    }

    /// Doubling Cube, "{3}, {T}: Double the amount of each type of unspent mana
    /// you have." — the shape the parser produces for it (checked against the
    /// parser in `doubling_cube_is_a_mana_ability`).
    fn doubling_cube_ability() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Double {
                target_kind: DoubleTarget::ManaPool { color: None },
                target: TargetFilter::Controller,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(3),
                },
                AbilityCost::Tap,
            ],
        })
    }

    /// The first activated ability of a creature built from verbatim Oracle text.
    fn parsed_creature_activated_ability(
        name: &str,
        power: i32,
        toughness: i32,
        oracle_text: &str,
    ) -> AbilityDefinition {
        let mut scenario = GameScenario::new();
        let id = scenario
            .add_creature_from_oracle(P0, name, power, toughness, oracle_text)
            .id();
        let runner = scenario.build();
        runner.state().objects[&id]
            .abilities
            .iter()
            .find(|a| a.kind == AbilityKind::Activated)
            .expect("an activated ability")
            .clone()
    }

    /// K1 — CR 605.1a + CR 701.10f: doubling a pool's mana adds mana, the
    /// ability has no target ("you" is a context reference), it is not a loyalty
    /// ability and moves nothing to or from a library — so Doubling Cube's
    /// ability is a mana ability, and the serialized UI flag says so.
    #[test]
    fn doubling_cube_is_a_mana_ability() {
        let cube = doubling_cube_ability();
        let mut scenario = GameScenario::new();
        let parsed_id = scenario
            .add_artifact_from_oracle(
                P0,
                "Doubling Cube",
                "{3}, {T}: Double the amount of each type of unspent mana you have.",
            )
            .id();
        let runner = scenario.build();
        let parsed = runner.state().objects[&parsed_id]
            .abilities
            .iter()
            .find(|a| a.kind == AbilityKind::Activated)
            .expect("Doubling Cube's activated ability");
        assert_eq!(parsed.effect, cube.effect, "the parser's effect shape");
        assert_eq!(parsed.cost, cube.cost, "the parser's cost shape");

        assert!(is_mana_ability(&cube));
        assert!(is_mana_ability(parsed));
        assert_eq!(
            serde_json::to_value(&cube).unwrap()["is_mana_ability"],
            serde_json::json!(true)
        );
        // Reach guard: the existing root-`Effect::Mana` admission still holds.
        assert!(is_mana_ability(&colorless_tap_mana_ability()));
    }

    /// K1 negatives — CR 605.1a "could add mana" + CR 701.10e: doubling counters
    /// adds no mana. Ferrafor, Young Yew's verbatim Oracle text.
    #[test]
    fn counter_doubling_is_not_a_mana_ability() {
        let ferrafor = parsed_creature_activated_ability(
            "Ferrafor, Young Yew",
            4,
            7,
            "When Ferrafor enters, create a number of 1/1 green Saproling creature tokens \
             equal to the number of counters among creatures target player controls.\n\
             {T}: Double the number of each kind of counter on target creature.",
        );
        assert!(
            matches!(
                *ferrafor.effect,
                Effect::Double {
                    target_kind: DoubleTarget::Counters { .. },
                    ..
                }
            ),
            "reach: Ferrafor's ability is a counter doubling: {:?}",
            ferrafor.effect
        );
        assert!(!is_mana_ability(&ferrafor));
    }

    /// K1 synthetic negatives (no printed card has these shapes): a pool doubling
    /// that declares a target fails CR 605.1a "doesn't require a target"; one
    /// with a loyalty cost fails "it's not a loyalty ability". Each is the Cube
    /// shape with one node changed, so the paired positive is
    /// `doubling_cube_is_a_mana_ability`.
    #[test]
    fn targeted_or_loyalty_pool_doubling_is_not_a_mana_ability() {
        let mut targeted = doubling_cube_ability();
        *targeted.effect = Effect::Double {
            target_kind: DoubleTarget::ManaPool { color: None },
            target: TargetFilter::Player,
        };
        assert!(!is_mana_ability(&targeted));

        let loyalty = doubling_cube_ability().cost(AbilityCost::Loyalty { amount: 1 });
        assert!(!is_mana_ability(&loyalty));

        assert!(is_mana_ability(&doubling_cube_ability()), "reach guard");
    }

    /// K2 — CR 701.10f: a pool doubling's yield is the pool already present, so
    /// it is not a standing manabase source; the development predicate keeps its
    /// pre-admission value.
    #[test]
    fn doubling_cube_is_not_a_renewable_mana_ability() {
        let cube = doubling_cube_ability();
        assert!(
            is_mana_ability(&cube),
            "reach: Doubling Cube is a mana ability"
        );
        assert!(!is_renewable_mana_ability(&cube));
        assert!(is_renewable_mana_ability(&colorless_tap_mana_ability()));
        let treasure = crate::game::effects::token::predefined_token_abilities("Treasure");
        assert!(!is_renewable_mana_ability(&treasure[0]));
    }

    /// K3 — CR 701.10f: `is_mana_source_ability` keeps the pre-admission
    /// mana-ability verdict for every input — Doubling Cube is a mana ability but
    /// adds no mana by itself; a Treasure is one mana available now.
    #[test]
    fn doubling_cube_is_not_a_mana_source_ability() {
        let cube = doubling_cube_ability();
        assert!(
            is_mana_ability(&cube),
            "reach: Doubling Cube is a mana ability"
        );
        assert!(!is_mana_source_ability(&cube));
        assert!(is_mana_source_ability(&colorless_tap_mana_ability()));
        let treasure = crate::game::effects::token::predefined_token_abilities("Treasure");
        assert!(is_mana_source_ability(&treasure[0]));

        // CR 605.1a "doesn't require a target": Jetfire, Ingenious Scientist's
        // targeted `Effect::Mana` is neither.
        let jetfire = parsed_creature_activated_ability(
            "Jetfire, Ingenious Scientist",
            3,
            4,
            "More Than Meets the Eye {3}{U} (You may cast this card converted for {3}{U}.)\n\
             Flying\n\
             Remove one or more +1/+1 counters from among artifacts you control: Target \
             player adds that much {C}. This mana can't be spent to cast nonartifact spells. \
             Convert Jetfire.",
        );
        assert!(
            matches!(
                *jetfire.effect,
                Effect::Mana {
                    target: Some(_),
                    ..
                }
            ),
            "reach: Jetfire's ability is a targeted mana effect: {:?}",
            jetfire.effect
        );
        assert!(!is_mana_ability(&jetfire));
        assert!(!is_mana_source_ability(&jetfire));
    }

    #[test]
    fn non_mana_api_type_not_detected() {
        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
        )
        .cost(AbilityCost::Tap);
        assert!(!is_mana_ability(&def));
    }

    #[test]
    fn targeted_mana_producing_ability_is_not_mana_ability() {
        // CR 605.1a: If a mana-producing ability has targets, it must use the stack.
        let mut def = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Green],
            contribution: ManaContribution::Base,
        });
        def.multi_target = Some(MultiTargetSpec::fixed(1, 1));
        assert!(!is_mana_ability(&def));
    }

    #[test]
    fn draw_ability_is_not_mana_ability() {
        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        )
        .cost(AbilityCost::Tap);
        assert!(!is_mana_ability(&def));
    }

    #[test]
    fn mana_with_delayed_trigger_sub_remains_mana_ability() {
        let mut head = make_mana_ability(ManaProduction::Colorless {
            count: QuantityExpr::Fixed { value: 2 },
        });
        head.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WhenNextEvent {
                    trigger: Box::new(TriggerDefinition::new(TriggerMode::SpellCast)),
                    or_trigger: None,
                    lifetime: crate::types::ability::DelayedTriggerLifetime::ThisTurn,
                },
                effect: Box::new(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::CopySpell {
                        target: TargetFilter::TriggeringSource,
                        retarget: CopyRetargetPermission::KeepOriginalTargets,
                        copier: None,
                        additional_modifications: Vec::new(),
                        starting_loyalty_from_casualty_sacrifice: false,
                    },
                )),
                uses_tracked_set: false,
            },
        )));
        assert!(
            is_mana_ability(&head),
            "CR 605.1: chained delayed triggers do not disqualify activated mana abilities"
        );
    }

    #[test]
    fn resolve_mana_ability_sub_chain_registers_delayed_trigger() {
        use crate::types::ability::{
            CopyRetargetPermission, DelayedTriggerCondition, FilterProp, TriggerDefinition,
            TypedFilter,
        };
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Magus Lucea Kane".to_string(),
            Zone::Battlefield,
        );

        let copy_effect = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CopySpell {
                target: TargetFilter::TriggeringSource,
                retarget: CopyRetargetPermission::MayChooseNewTargets,
                copier: None,
                additional_modifications: Vec::new(),
                starting_loyalty_from_casualty_sacrifice: false,
            },
        );
        let delayed = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WhenNextEvent {
                    trigger: Box::new({
                        let mut trigger = TriggerDefinition::new(TriggerMode::SpellCast);
                        trigger.valid_card = Some(TargetFilter::Typed(
                            TypedFilter::default().properties(vec![FilterProp::HasXInManaCost]),
                        ));
                        trigger.valid_target = Some(TargetFilter::Controller);
                        trigger
                    }),
                    or_trigger: None,
                    lifetime: crate::types::ability::DelayedTriggerLifetime::ThisTurn,
                },
                effect: Box::new(copy_effect),
                uses_tracked_set: false,
            },
        );
        let mut def = make_mana_ability(ManaProduction::Colorless {
            count: QuantityExpr::Fixed { value: 2 },
        });
        def.sub_ability = Some(Box::new(delayed));

        let mut events = Vec::new();
        resolve_mana_ability(&mut state, obj_id, PlayerId(0), &def, &mut events, None).unwrap();

        assert_eq!(state.delayed_triggers.len(), 1);
        assert!(state.objects.get(&obj_id).unwrap().tapped);
    }

    #[test]
    fn mana_with_roll_die_sub_remains_mana_ability() {
        // CR 605.1: mana abilities remain mana abilities regardless of other
        // generated effects (Vexing Puzzlebox rolls a d20 inline).
        let mut def = make_mana_ability(ManaProduction::AnyOneColor {
            count: QuantityExpr::Fixed { value: 1 },
            color_options: ManaColor::ALL.to_vec(),
            contribution: ManaContribution::Base,
        });
        def.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![],
                modifier: None,
            },
        )));
        assert!(is_mana_ability(&def));
    }

    #[test]
    fn resolve_mana_ability_sub_chain_emits_die_rolled() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1011),
            PlayerId(0),
            "Vexing Puzzlebox".to_string(),
            Zone::Battlefield,
        );
        let mut def = make_mana_ability(ManaProduction::AnyOneColor {
            count: QuantityExpr::Fixed { value: 1 },
            color_options: ManaColor::ALL.to_vec(),
            contribution: ManaContribution::Base,
        });
        def.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 20,
                results: vec![],
                modifier: None,
            },
        )));
        let mut events = Vec::new();
        resolve_mana_ability(&mut state, source, PlayerId(0), &def, &mut events, None).unwrap();
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::DieRolled {
                    sides: 20,
                    result: Some(_),
                    ..
                }
            )),
            "RollDie sub_ability must resolve inline after mana production"
        );
    }

    #[test]
    fn mana_with_mana_sub_remains_mana_ability() {
        let mut def = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Blue],
            contribution: ManaContribution::Base,
        });
        def.sub_ability = Some(Box::new(make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Red],
            contribution: ManaContribution::Base,
        })));
        assert!(is_mana_ability(&def));
    }

    #[test]
    fn resolve_mana_ability_produces_mana_and_taps() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );

        let def = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Green],
            contribution: ManaContribution::Base,
        });
        let mut events = Vec::new();
        resolve_mana_ability(&mut state, obj_id, PlayerId(0), &def, &mut events, None).unwrap();

        assert!(state.objects.get(&obj_id).unwrap().tapped);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::PermanentTapped { .. })));
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::ManaAdded { .. })));
    }

    #[test]
    fn condition_instead_mana_ability_without_counter_produces_base_mana() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Gemstone Caverns".to_string(),
            Zone::Battlefield,
        );
        let ability = gemstone_caverns_mana_ability();
        Arc::make_mut(&mut state.objects.get_mut(&source).unwrap().abilities).push(ability.clone());

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            source,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        assert_eq!(
            waiting,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        );
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            1
        );
        assert_eq!(state.players[0].mana_pool.total(), 1);
        assert!(state.objects.get(&source).unwrap().tapped);
    }

    #[test]
    fn condition_instead_mana_ability_with_luck_counter_prompts_for_any_color() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Gemstone Caverns".to_string(),
            Zone::Battlefield,
        );
        let ability = gemstone_caverns_mana_ability();
        let obj = state.objects.get_mut(&source).unwrap();
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Generic("luck".to_string()), 1);
        Arc::make_mut(&mut obj.abilities).push(ability.clone());

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            source,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        let WaitingFor::ChooseManaColor {
            player,
            choice: ManaChoicePrompt::SingleColor { options },
            context,
        } = waiting
        else {
            panic!("expected ChooseManaColor, got {waiting:?}");
        };
        assert_eq!(player, PlayerId(0));
        assert_eq!(
            options,
            vec![
                ManaType::White,
                ManaType::Blue,
                ManaType::Black,
                ManaType::Red,
                ManaType::Green,
            ]
        );

        let pending = expect_mana_ability_context(context);
        handle_choose_mana_color(
            &mut state,
            &pending,
            &ManaChoicePrompt::SingleColor {
                options: options.clone(),
            },
            ManaChoice::SingleColor(ManaType::Blue),
            &mut events,
        )
        .unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            0
        );
        assert_eq!(state.players[0].mana_pool.total(), 1);
        assert!(state.objects.get(&source).unwrap().tapped);
    }

    /// CR 305.2a + CR 608.2c + CR 605.1a + CR 605.3b: River of Tears, built end-
    /// to-end from its Oracle text via `parse_oracle_text`, swaps {U}→{B} at
    /// resolution exactly when the controller has played a land this turn. This
    /// exercises both branches of `apply_condition_instead_mana_swap` against the
    /// *parsed* AST (parser + runtime integration proof).
    #[test]
    fn river_of_tears_mana_swaps_blue_to_black_after_land_played() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "{T}: Add {U}. If you played a land this turn, add {B} instead.",
            "River of Tears",
            &[],
            &["Land".to_string()],
            &[],
        );
        assert_eq!(parsed.abilities.len(), 1, "single mana ability");
        let ability = parsed.abilities[0].clone();

        let mut state = GameState::new_two_player(42);

        // No land played this turn (lands_played_this_turn == 0): base {U}.
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "River of Tears".to_string(),
            Zone::Battlefield,
        );
        Arc::make_mut(&mut state.objects.get_mut(&source).unwrap().abilities).push(ability.clone());
        assert_eq!(state.players[0].lands_played_this_turn, 0);

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            source,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();
        assert_eq!(
            waiting,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        );
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 0);
        assert_eq!(state.players[0].mana_pool.total(), 1);
        assert!(state.objects.get(&source).unwrap().tapped);

        // A land has now been played this turn: the {U}→{B} instead-swap fires.
        state.players[0].mana_pool.clear();
        state.players[0].lands_played_this_turn = 1;
        let source2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "River of Tears".to_string(),
            Zone::Battlefield,
        );
        Arc::make_mut(&mut state.objects.get_mut(&source2).unwrap().abilities)
            .push(ability.clone());

        let mut events2 = Vec::new();
        activate_mana_ability(
            &mut state,
            source2,
            PlayerId(0),
            0,
            &ability,
            &mut events2,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 0);
        assert_eq!(state.players[0].mana_pool.total(), 1);
        assert!(state.objects.get(&source2).unwrap().tapped);
    }

    #[test]
    fn exhaust_mana_ability_only_once_is_enforced_and_emits_mana_event() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Loot, the Pathfinder".to_string(),
            Zone::Battlefield,
        );
        let mut def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Green],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .activation_restrictions(vec![ActivationRestriction::OnlyOnce]);
        def.ability_tag = Some(AbilityTag::Exhaust);
        Arc::make_mut(&mut state.objects.get_mut(&obj_id).unwrap().abilities).push(def.clone());

        let mut events = Vec::new();
        activate_mana_ability(
            &mut state,
            obj_id,
            PlayerId(0),
            0,
            &def,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();
        let second = activate_mana_ability(
            &mut state,
            obj_id,
            PlayerId(0),
            0,
            &def,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        );

        assert!(second.is_err());
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::KeywordAbilityActivated {
                ability_tag: AbilityTag::Exhaust,
                player_id: PlayerId(0),
                source_id,
                is_mana_ability: true,
            } if *source_id == obj_id
        )));
    }

    #[test]
    fn exhaust_prompted_mana_ability_records_after_choice() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Exhaust Filter".to_string(),
            Zone::Battlefield,
        );
        let mut def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    contribution: ManaContribution::Base,
                    color_options: vec![ManaColor::White, ManaColor::Blue],
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .activation_restrictions(vec![ActivationRestriction::OnlyOnce]);
        def.ability_tag = Some(AbilityTag::Exhaust);
        Arc::make_mut(&mut state.objects.get_mut(&obj_id).unwrap().abilities).push(def.clone());

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            obj_id,
            PlayerId(0),
            0,
            &def,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::KeywordAbilityActivated { .. })));
        let WaitingFor::ChooseManaColor {
            choice, context, ..
        } = waiting
        else {
            panic!("expected ChooseManaColor");
        };
        let pending = expect_mana_ability_context(context);

        handle_choose_mana_color(
            &mut state,
            &pending,
            &choice,
            ManaChoice::SingleColor(ManaType::White),
            &mut events,
        )
        .unwrap();
        let second = activate_mana_ability(
            &mut state,
            obj_id,
            PlayerId(0),
            0,
            &def,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        );

        assert!(second.is_err());
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::KeywordAbilityActivated {
                ability_tag: AbilityTag::Exhaust,
                player_id: PlayerId(0),
                source_id,
                is_mana_ability: true,
            } if *source_id == obj_id
        )));
    }

    // CR 106.6: A mana ability that attaches a spend restriction (Flamebraider:
    // "Spend this mana only to cast Elemental spells or activate abilities of
    // Elemental sources") must thread that restriction onto every produced
    // `ManaUnit`. Previously `produce_mana_from_ability` destructured
    // `Effect::Mana { produced, .. }` and discarded `restrictions`, so the
    // mana landed in the pool unrestricted.
    #[test]
    fn resolve_mana_ability_attaches_spend_restrictions() {
        use crate::types::ability::ManaSpendRestriction;
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Flamebraider".to_string(),
            Zone::Battlefield,
        );

        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyCombination {
                    count: QuantityExpr::Fixed { value: 2 },
                    color_options: vec![
                        ManaColor::White,
                        ManaColor::Blue,
                        ManaColor::Black,
                        ManaColor::Red,
                        ManaColor::Green,
                    ],
                },
                restrictions: vec![ManaSpendRestriction::SpellTypeOrAbilityActivation {
                    spell_type: "Elemental".to_string(),
                    ability: crate::types::mana::AbilityActivationScope::OfSpellType,
                }],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap);
        let mut events = Vec::new();
        resolve_mana_ability(&mut state, obj_id, PlayerId(0), &def, &mut events, None).unwrap();

        let pool = &state.players[0].mana_pool;
        assert_eq!(pool.total(), 2);
        // Every produced unit must carry the Elemental restriction.
        for unit in pool.units() {
            assert_eq!(
                unit.restrictions,
                vec![
                    crate::types::mana::ManaRestriction::OnlyForTypeSpellsOrAbilities {
                        spell_type: "Elemental".to_string(),
                        ability: crate::types::mana::AbilityActivationScope::OfSpellType,
                    }
                ],
                "Flamebraider mana must carry Elemental restriction"
            );
        }

        // Spending for a non-Elemental creature must fail.
        use crate::types::mana::{PaymentContext, SpellMeta};
        let goblin_spell = SpellMeta {
            types: vec!["Creature".to_string()],
            subtypes: vec!["Goblin".to_string()],
            ..Default::default()
        };
        let goblin_ctx = PaymentContext::Spell(&goblin_spell);
        let mut pool_clone = pool.clone();
        let first_color = pool_clone.unit_at(0).unwrap().color;
        assert!(
            pool_clone.spend_for(first_color, &goblin_ctx).is_none(),
            "Flamebraider mana must not be spendable on non-Elemental spells"
        );

        // Spending for an Elemental creature succeeds.
        let elemental_spell = SpellMeta {
            types: vec!["Creature".to_string()],
            subtypes: vec!["Elemental".to_string()],
            ..Default::default()
        };
        let elemental_ctx = PaymentContext::Spell(&elemental_spell);
        assert!(
            pool_clone.spend_for(first_color, &elemental_ctx).is_some(),
            "Flamebraider mana must be spendable on Elemental spells"
        );

        // CR 106.6: The ability-activation half of the OR. A non-Elemental
        // source's activation context must reject Elemental-restricted mana;
        // an Elemental source's activation context must accept it.
        let non_elemental_types = vec!["Creature".to_string()];
        let non_elemental_subtypes = vec!["Goblin".to_string()];
        let non_elemental_activation = PaymentContext::Activation {
            source_types: &non_elemental_types,
            source_subtypes: &non_elemental_subtypes,
            ability_tag: None,
            granted_mana_spending: None,
            mana_color_constraint: crate::types::mana::ActivationManaColorConstraint::Unrestricted,
        };
        let mut pool_clone2 = pool.clone();
        assert!(
            pool_clone2
                .spend_for(first_color, &non_elemental_activation)
                .is_none(),
            "Flamebraider mana must not pay non-Elemental source's ability cost"
        );

        let elemental_subtypes = vec!["Elemental".to_string()];
        let elemental_activation = PaymentContext::Activation {
            source_types: &non_elemental_types,
            source_subtypes: &elemental_subtypes,
            ability_tag: None,
            granted_mana_spending: None,
            mana_color_constraint: crate::types::mana::ActivationManaColorConstraint::Unrestricted,
        };
        assert!(
            pool_clone2
                .spend_for(first_color, &elemental_activation)
                .is_some(),
            "Flamebraider mana must pay an Elemental source's ability cost"
        );
    }

    #[test]
    fn resolve_mana_ability_fails_if_already_tapped() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&obj_id).unwrap().tapped = true;

        let def = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Green],
            contribution: ManaContribution::Base,
        });
        let mut events = Vec::new();
        let result = resolve_mana_ability(&mut state, obj_id, PlayerId(0), &def, &mut events, None);

        assert!(result.is_err());
    }

    #[test]
    fn resolve_mana_ability_colorless_produced() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Sol Ring".to_string(),
            Zone::Battlefield,
        );

        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap);
        let mut events = Vec::new();
        resolve_mana_ability(&mut state, obj_id, PlayerId(0), &def, &mut events, None).unwrap();

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            1
        );
    }

    /// CR 614.1a positive case: the `Add {C}{C}{C} instead` sub-ability is a
    /// replacement effect (the word "instead" per CR 614.1a). When its `And`
    /// condition is satisfied (all three Urza lands controlled), it replaces the
    /// base production with one production of three colorless mana.
    #[test]
    fn resolve_mana_ability_conditional_urza_swap() {
        let mut state = GameState::new_two_player(42);
        let tower = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Urza's Tower".to_string(),
            Zone::Battlefield,
        );
        let mine = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Urza's Mine".to_string(),
            Zone::Battlefield,
        );
        let plant = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Urza's Power Plant".to_string(),
            Zone::Battlefield,
        );
        for (id, subtype) in [(tower, "Tower"), (mine, "Mine"), (plant, "Power-Plant")] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Urza's".to_string());
            obj.card_types.subtypes.push(subtype.to_string());
        }

        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap)
        .sub_ability(
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Mana {
                    produced: ManaProduction::Colorless {
                        count: QuantityExpr::Fixed { value: 3 },
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .condition(AbilityCondition::ConditionInstead {
                inner: Box::new(AbilityCondition::And {
                    conditions: vec![
                        AbilityCondition::ControllerControlsMatching {
                            filter: TargetFilter::Typed(
                                TypedFilter::land()
                                    .subtype("Mine".to_string())
                                    .controller(ControllerRef::You),
                            ),
                        },
                        AbilityCondition::ControllerControlsMatching {
                            filter: TargetFilter::Typed(
                                TypedFilter::land()
                                    .subtype("Power-Plant".to_string())
                                    .controller(ControllerRef::You),
                            ),
                        },
                    ],
                }),
            }),
        );

        let mut events = Vec::new();
        resolve_mana_ability(&mut state, tower, PlayerId(0), &ability, &mut events, None).unwrap();

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            3
        );
    }

    /// CR 614.1a negative case: when the sub-ability's "instead" replacement
    /// (CR 614.1a) cannot fire because its condition is false (here, Urza's
    /// Power-Plant is missing), only the base `Add {C}` resolves and the
    /// `And { Mine, Power-Plant }` condition leaves the pool with one colorless. Mirrors
    /// `resolve_mana_ability_conditional_urza_swap` but omits Power-Plant.
    #[test]
    fn resolve_mana_ability_urza_swap_skips_when_companion_land_missing() {
        let mut state = GameState::new_two_player(42);
        let tower = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Urza's Tower".to_string(),
            Zone::Battlefield,
        );
        let mine = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Urza's Mine".to_string(),
            Zone::Battlefield,
        );
        // Note: no Urza's Power Plant — the `And` condition cannot be
        // satisfied, so the sub-ability must not fire.
        for (id, subtype) in [(tower, "Tower"), (mine, "Mine")] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Urza's".to_string());
            obj.card_types.subtypes.push(subtype.to_string());
        }

        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap)
        .sub_ability(
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Mana {
                    produced: ManaProduction::Colorless {
                        count: QuantityExpr::Fixed { value: 3 },
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .condition(AbilityCondition::ConditionInstead {
                inner: Box::new(AbilityCondition::And {
                    conditions: vec![
                        AbilityCondition::ControllerControlsMatching {
                            filter: TargetFilter::Typed(
                                TypedFilter::land()
                                    .subtype("Mine".to_string())
                                    .controller(ControllerRef::You),
                            ),
                        },
                        AbilityCondition::ControllerControlsMatching {
                            filter: TargetFilter::Typed(
                                TypedFilter::land()
                                    .subtype("Power-Plant".to_string())
                                    .controller(ControllerRef::You),
                            ),
                        },
                    ],
                }),
            }),
        );

        let mut events = Vec::new();
        resolve_mana_ability(&mut state, tower, PlayerId(0), &ability, &mut events, None).unwrap();

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            1,
            "with Power-Plant absent the And condition is false and only the base \
             Add {{C}} fires; pool = {:?}",
            state.players[0].mana_pool,
        );
    }

    #[test]
    fn resolve_mana_ability_fixed_multi_color_produces_each_unit() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Hybrid Source".to_string(),
            Zone::Battlefield,
        );

        let def = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::White, ManaColor::Blue],
            contribution: ManaContribution::Base,
        });
        let mut events = Vec::new();
        resolve_mana_ability(&mut state, obj_id, PlayerId(0), &def, &mut events, None).unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::White), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
        assert_eq!(state.players[0].mana_pool.total(), 2);
    }

    #[test]
    fn hand_self_exile_mana_ability_is_legal_and_exiles_source() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        state.turn_number = 2;
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };
        let source = create_object(
            &mut state,
            CardId(157),
            player,
            "Elvish Spirit Guide".to_string(),
            Zone::Hand,
        );

        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Green],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Exile {
            filter: Some(TargetFilter::SelfRef),
            zone: Some(Zone::Hand),
            count: 1,
        });
        ability.activation_zone = Some(Zone::Hand);
        Arc::make_mut(&mut state.objects.get_mut(&source).unwrap().abilities).push(ability);

        let actions = crate::ai_support::legal_actions(&state);
        assert!(actions.iter().any(|action| matches!(
            action,
            crate::types::actions::GameAction::ActivateAbility {
                source_id,
                ability_index: 0, ..
            } if *source_id == source
        )));

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: source,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("hand-zone self-exile mana ability should activate");

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
        assert_eq!(state.objects[&source].zone, Zone::Exile);
        assert!(!state.players[0].hand.contains(&source));
    }

    #[test]
    fn resolve_composite_cost_taps_and_sacrifices() {
        // CR 111.10a + CR 605.3b: Treasure — Composite {Tap, Sacrifice} mana ability
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Treasure".to_string(),
            Zone::Battlefield,
        );

        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Red],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            ],
        });

        let mut events = Vec::new();
        resolve_mana_ability(&mut state, obj_id, PlayerId(0), &def, &mut events, None).unwrap();

        // Mana was produced
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
        // Object was sacrificed (moved out of battlefield)
        let obj = state.objects.get(&obj_id);
        assert!(
            obj.is_none() || obj.unwrap().zone != Zone::Battlefield,
            "Treasure should be sacrificed (removed from battlefield)"
        );
        // Events include both tap and sacrifice
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::PermanentTapped { .. })));
    }

    /// CR 605.1a + CR 701.17a: Millikin — `{T}, Mill a card: Add {C}`. The mill
    /// is a non-mana cost component of a mana ability. Regression: before the
    /// `Mill` arm existed in the mana-ability cost payer, paying the cost errored
    /// (`Unsupported mana ability sub-cost: Mill`), so the readiness simulation
    /// in `can_activate_mana_ability_now` failed and the ability was never
    /// offered — the user could not tap Millikin for mana.
    ///
    /// **Premise note (CR 605.1a 2026 amendment):** the *ability-level* mill
    /// mechanics asserted below remain correct, but Millikin's ability is no
    /// longer reachable *as a mana ability* — its `Mill` cost moves a card from a
    /// library, so `is_mana_ability` now returns `false` for it. This test still
    /// passes because it drives the cost payer directly and never consults the
    /// classifier; see `mill_cost_is_not_a_mana_ability` for the classification.
    #[test]
    fn millikin_mills_a_card_and_adds_colorless() {
        let mut state = GameState::new_two_player(42);
        // Stock player 0's library so there is a card to mill.
        create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Library,
        );
        create_object(
            &mut state,
            CardId(21),
            PlayerId(0),
            "Island".to_string(),
            Zone::Library,
        );

        // Millikin is an artifact creature; mark it un-sick so the {T} gate passes.
        let id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Millikin".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.core_types.push(CoreType::Creature);
            obj.summoning_sick = false;
        }

        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, AbilityCost::Mill { count: 1 }],
        });
        Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(def.clone());

        let library_before = state.players[0].library.len();

        // The user-facing regression: the ability must be offered as activatable.
        assert!(
            can_activate_mana_ability_now(&state, PlayerId(0), id, 0, &def),
            "Millikin's {{T}}, Mill a card: Add {{C}} ability must be activatable"
        );

        let mut events = Vec::new();
        resolve_mana_ability(&mut state, id, PlayerId(0), &def, &mut events, None).unwrap();

        // {C} produced, source tapped, exactly one card milled to the graveyard.
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            1
        );
        assert!(state.objects.get(&id).unwrap().tapped);
        assert_eq!(state.players[0].library.len(), library_before - 1);
        assert_eq!(state.players[0].graveyard.len(), 1);
    }

    /// CR 118.3: Wall of Roots — `Put a -0/-1 counter on ~: Add {G}`. The cost is
    /// an `EffectCost` (put-counter-on-self), delegated to the single-authority
    /// cost payer. Regression: before the self-contained delegation arm, this
    /// errored and the ability was never offered.
    #[test]
    fn wall_of_roots_effect_cost_adds_green() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Wall of Roots".to_string(),
            Zone::Battlefield,
        );

        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Green],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::EffectCost {
            effect: Box::new(Effect::PutCounter {
                counter_type: CounterType::PowerToughness {
                    power: 0,
                    toughness: -1,
                },
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            }),
        });

        let mut events = Vec::new();
        resolve_mana_ability(&mut state, id, PlayerId(0), &def, &mut events, None).unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
        let counters = state.objects.get(&id).unwrap().counters(Reader::Outside);
        assert_eq!(
            counters
                .get(&CounterType::PowerToughness {
                    power: 0,
                    toughness: -1
                })
                .copied(),
            Some(1),
            "the -0/-1 counter cost was paid onto Wall of Roots"
        );
    }

    /// CR 605.3b + CR 605.1a: the delegation gate refuses a draw `EffectCost`,
    /// whose replacement-choice pause leaves no `Cast` root for the mana-ability
    /// cursor, and keeps admitting every component that existing mana abilities
    /// delegate (the kinds named in the predicate's doc).
    #[test]
    fn self_contained_mana_subcost_refuses_a_draw_effect_cost() {
        let draw_cost = AbilityCost::EffectCost {
            effect: Box::new(Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            }),
        };
        assert!(
            !is_self_contained_mana_subcost(&draw_cost),
            "a draw cost can pause without an activation root, so it must not be delegated"
        );

        let delegated_kinds = [
            AbilityCost::Untap,
            AbilityCost::Exert,
            AbilityCost::PayEnergy {
                amount: QuantityExpr::Fixed { value: 1 },
            },
            AbilityCost::ReturnToHand {
                count: 1,
                filter: Some(TargetFilter::SelfRef),
                from_zone: None,
            },
            // Wall of Roots: put-counter-on-self.
            AbilityCost::EffectCost {
                effect: Box::new(Effect::PutCounter {
                    counter_type: CounterType::PowerToughness {
                        power: 0,
                        toughness: -1,
                    },
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::SelfRef,
                }),
            },
            // Braid of Fire class: fixed mana produced as a cost.
            AbilityCost::EffectCost {
                effect: Box::new(Effect::Mana {
                    produced: ManaProduction::Fixed {
                        colors: vec![ManaColor::Red],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                }),
            },
            // Pentad Prism class: a fixed self-RemoveCounter.
            AbilityCost::RemoveCounter {
                count: 1,
                counter_type: CounterMatch::OfType(CounterType::Generic("charge".to_string())),
                target: None,
                selection: crate::types::ability::CounterCostSelection::SingleObject,
            },
        ];
        for cost in &delegated_kinds {
            assert!(
                is_self_contained_mana_subcost(cost),
                "{cost:?} must stay delegated to the single cost authority"
            );
        }
    }

    /// CR 605.1a + CR 605.3b: an `Add {G}` ability whose cost draws a card is not
    /// a mana ability, and a direct resolution through the mana fast path refuses
    /// the draw component instead of delegating it. The library and mana pool are
    /// untouched, so nothing was paid or produced.
    #[test]
    fn a_draw_effect_cost_is_refused_on_the_mana_ability_path() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(32),
            PlayerId(0),
            "Draw-Cost Source".to_string(),
            Zone::Battlefield,
        );
        create_object(
            &mut state,
            CardId(33),
            PlayerId(0),
            "Library Card".to_string(),
            Zone::Library,
        );

        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Green],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::EffectCost {
            effect: Box::new(Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            }),
        });
        assert!(
            !is_mana_ability(&def),
            "CR 605.1a: a draw cost moves a card from a library"
        );

        let library_before = state.players[0].library.len();
        assert_eq!(
            library_before, 1,
            "reach guard: the draw has a card to take"
        );
        let mut events = Vec::new();
        let result = resolve_mana_ability(&mut state, id, PlayerId(0), &def, &mut events, None);

        assert!(
            result.is_err(),
            "the draw component must be refused, not delegated"
        );
        assert_eq!(state.players[0].library.len(), library_before);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 0);
    }

    /// CR 107.14: Aether Hub class — `{T}, Pay {E}: Add {C}`. The `PayEnergy`
    /// sub-cost delegates to the single-authority cost payer alongside the tap.
    #[test]
    fn energy_cost_mana_ability_spends_energy() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 1;
        let id = create_object(
            &mut state,
            CardId(31),
            PlayerId(0),
            "Aether Hub".to_string(),
            Zone::Battlefield,
        );

        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::PayEnergy {
                    amount: QuantityExpr::Fixed { value: 1 },
                },
            ],
        });
        // `can_activate_mana_ability_now` re-fetches the ability from the object,
        // so it must be attached at the activation index.
        Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(def.clone());

        assert!(
            can_activate_mana_ability_now(&state, PlayerId(0), id, 0, &def),
            "energy-cost mana ability must be activatable with enough energy"
        );

        let mut events = Vec::new();
        resolve_mana_ability(&mut state, id, PlayerId(0), &def, &mut events, None).unwrap();

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            1
        );
        assert_eq!(state.players[0].energy, 0, "the {{E}} cost was spent");
    }

    /// CR 107.14: With insufficient energy the `PayEnergy` cost is unpayable
    /// (CR 118.3), so the ability is not offered.
    #[test]
    fn energy_cost_mana_ability_unavailable_without_energy() {
        let mut state = GameState::new_two_player(42);
        state.players[0].energy = 0;
        let id = create_object(
            &mut state,
            CardId(32),
            PlayerId(0),
            "Aether Hub".to_string(),
            Zone::Battlefield,
        );
        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::PayEnergy {
                    amount: QuantityExpr::Fixed { value: 1 },
                },
            ],
        });
        Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(def.clone());
        assert!(
            !can_activate_mana_ability_now(&state, PlayerId(0), id, 0, &def),
            "energy-cost mana ability must NOT be activatable without energy"
        );
    }

    /// CR 107.6 + CR 302.6: Pili-Pala — `{Q}: Add {C}`. The untap symbol requires
    /// a currently-tapped source; once paid the source untaps. A summoning-sick
    /// creature can't activate it (CR 302.6 names {Q} alongside {T}).
    #[test]
    fn untap_cost_mana_ability_requires_tapped_source() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(33),
            PlayerId(0),
            "Pili-Pala".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.core_types.push(CoreType::Creature);
            obj.summoning_sick = false;
            obj.tapped = true;
        }

        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Untap);
        // `can_activate_mana_ability_now` re-fetches the ability from the object.
        Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(def.clone());

        // Tapped + un-sick: activatable.
        assert!(can_activate_mana_ability_now(
            &state,
            PlayerId(0),
            id,
            0,
            &def
        ));

        // Untapped: the {Q} cost can't be paid, so it's not offered.
        state.objects.get_mut(&id).unwrap().tapped = false;
        assert!(!can_activate_mana_ability_now(
            &state,
            PlayerId(0),
            id,
            0,
            &def
        ));

        // Summoning sick (while tapped): CR 302.6 blocks {Q}.
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.tapped = true;
            obj.summoning_sick = true;
        }
        assert!(!can_activate_mana_ability_now(
            &state,
            PlayerId(0),
            id,
            0,
            &def
        ));

        // Pay it: untaps and produces {C}.
        state.objects.get_mut(&id).unwrap().summoning_sick = false;
        let mut events = Vec::new();
        resolve_mana_ability(&mut state, id, PlayerId(0), &def, &mut events, None).unwrap();
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            1
        );
        assert!(!state.objects.get(&id).unwrap().tapped, "{{Q}} untapped it");
    }

    /// CR 118.3 + CR 602.2b: Grinning Ignus — `Return ~ to its owner's hand:
    /// Add {C}`. The self-`ReturnToHand` cost delegates to the single-authority
    /// cost payer; the source ends up in hand.
    #[test]
    fn self_return_to_hand_cost_mana_ability() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(34),
            PlayerId(0),
            "Grinning Ignus".to_string(),
            Zone::Battlefield,
        );

        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::ReturnToHand {
            count: 1,
            filter: Some(TargetFilter::SelfRef),
            from_zone: None,
        });

        let mut events = Vec::new();
        resolve_mana_ability(&mut state, id, PlayerId(0), &def, &mut events, None).unwrap();

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            1
        );
        assert_eq!(
            state.objects.get(&id).unwrap().zone,
            Zone::Hand,
            "source returned to hand as the cost"
        );
    }

    /// CR 701.43: Oasis Ritualist class — `{T}, Exert ~: Add {C}`. The `Exert`
    /// sub-cost delegates to the single-authority cost payer alongside the tap.
    #[test]
    fn exert_cost_mana_ability_taps_and_produces() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(35),
            PlayerId(0),
            "Oasis Ritualist".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().summoning_sick = false;

        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, AbilityCost::Exert],
        });

        let mut events = Vec::new();
        resolve_mana_ability(&mut state, id, PlayerId(0), &def, &mut events, None).unwrap();

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            1
        );
        assert!(state.objects.get(&id).unwrap().tapped);
    }

    /// CR 605.1a: A loyalty ability that adds mana (Chandra `[+1]: Add {R}{R}`)
    /// is NOT a mana ability — it uses the stack and obeys loyalty timing. The
    /// classifier must exclude it; an otherwise-identical `{T}` cost stays a mana
    /// ability.
    #[test]
    fn loyalty_ability_is_not_a_mana_ability() {
        let mana_effect = || Effect::Mana {
            produced: ManaProduction::Fixed {
                colors: vec![ManaColor::Red, ManaColor::Red],
                contribution: ManaContribution::Base,
            },
            restrictions: vec![],
            grants: vec![],
            expiry: None,
            target: None,
        };

        let loyalty_ability = AbilityDefinition::new(AbilityKind::Activated, mana_effect())
            .cost(AbilityCost::Loyalty { amount: 1 });
        assert!(
            !is_mana_ability(&loyalty_ability),
            "a [+1]: Add {{R}}{{R}} loyalty ability is not a mana ability (CR 605.1a)"
        );

        let tap_ability =
            AbilityDefinition::new(AbilityKind::Activated, mana_effect()).cost(AbilityCost::Tap);
        assert!(
            is_mana_ability(&tap_ability),
            "the same effect with a {{T}} cost remains a mana ability"
        );
    }

    /// Build a Treasure-style token — `{T}, Sacrifice this: Add one mana of any
    /// color` over `colors` — attached as ability index 0. The
    /// `Composite { Tap, Sacrifice SelfRef }` cost is choice-free, so two
    /// definition-identical copies are batchable twins (CR 605.3a).
    fn make_any_color_treasure(
        state: &mut GameState,
        card: u64,
        player: PlayerId,
        colors: Vec<ManaColor>,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            player,
            "Treasure".to_string(),
            Zone::Battlefield,
        );
        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: colors,
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            ],
        });
        Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(def);
        id
    }

    /// Build a creature with a pure `{T}: Add one mana of any color` ability at
    /// index 0. Unlike `make_any_color_treasure`, the Creature core type makes it
    /// subject to the CR 302.6 summoning-sickness gate, so `summoning_sick`
    /// controls whether the `{T}` mana ability is currently ready.
    fn make_tap_any_color_creature(
        state: &mut GameState,
        card: u64,
        player: PlayerId,
        summoning_sick: bool,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            player,
            "Mana Dork".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.summoning_sick = summoning_sick;
        }
        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: ManaColor::ALL.to_vec(),
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap);
        Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(def);
        id
    }

    #[test]
    fn token_treasure_choose_color_uses_activation_snapshot_after_self_sacrifice() {
        let mut state = GameState::new_two_player(42);
        let treasure =
            make_any_color_treasure(&mut state, 9000, PlayerId(0), ManaColor::ALL.to_vec());
        {
            let obj = state.objects.get_mut(&treasure).unwrap();
            obj.is_token = true;
            let ability = Arc::make_mut(&mut obj.abilities).get_mut(0).unwrap();
            let Effect::Mana {
                produced: ManaProduction::AnyOneColor { count, .. },
                ..
            } = ability.effect.as_mut()
            else {
                panic!("test treasure must have AnyOneColor mana production");
            };
            *count = QuantityExpr::Fixed { value: 2 };
        }

        let result = crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: treasure,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("token Treasure should activate into a color prompt");
        assert!(
            matches!(result.waiting_for, WaitingFor::ChooseManaColor { .. }),
            "Goldspan-style Treasure should wait for a color choice"
        );
        let mut sba_events = Vec::new();
        crate::game::sba::check_state_based_actions(&mut state, &mut sba_events);
        assert!(
            !state.objects.contains_key(&treasure),
            "a sacrificed token Treasure has ceased to exist before the color choice"
        );

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            },
        )
        .expect("color choice must resolve from the activation-time ability snapshot");

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Red),
            2,
            "Goldspan-style Treasure adds two mana of the chosen color"
        );
    }

    /// CR 605.3a: One color choice with `count = N` activates the tapped source
    /// plus `N - 1` identical, choice-free twins — `N` mana of the chosen color,
    /// `N` sources sacrificed, and a per-source tap each twin (the events a
    /// sacrifice observer such as Mayhem Devil/Korvold sees).
    #[test]
    fn batch_activation_taps_multiple_identical_treasures() {
        let mut state = GameState::new_two_player(42);
        let a = make_any_color_treasure(&mut state, 9001, PlayerId(0), ManaColor::ALL.to_vec());
        let b = make_any_color_treasure(&mut state, 9002, PlayerId(0), ManaColor::ALL.to_vec());
        let c = make_any_color_treasure(&mut state, 9003, PlayerId(0), ManaColor::ALL.to_vec());

        let result = crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: a,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("Treasure should activate into a color prompt");

        let WaitingFor::ChooseManaColor {
            context: ManaChoiceContext::ManaAbility(pending),
            ..
        } = &result.waiting_for
        else {
            panic!("expected ChooseManaColor, got {:?}", result.waiting_for);
        };
        assert_eq!(
            pending.batch_siblings,
            vec![b, c],
            "the other two Treasures are batchable twins"
        );

        let result = crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: 3,
            },
        )
        .expect("bulk color choice should resolve");

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Red),
            3,
            "three Treasures each produced one red"
        );
        let on_battlefield = [a, b, c]
            .iter()
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|o| o.zone == Zone::Battlefield)
            })
            .count();
        assert_eq!(on_battlefield, 0, "all three Treasures were sacrificed");
        // CR 106.12 + CR 605.3a: each twin taps independently during the choice
        // step (the first source was tapped earlier, before the prompt).
        let twin_taps = result
            .events
            .iter()
            .filter(|e| matches!(e, GameEvent::PermanentTapped { .. }))
            .count();
        assert_eq!(twin_taps, 2, "two twins tapped during the bulk activation");
    }

    /// CR 605.3a: Activating one of `N` identical batchable Treasures must compute
    /// the sibling set in linear time. Pre-fix, `batch_eligible_siblings` filtered
    /// each candidate through `activatable_mana_options`, which cloned + simulated +
    /// recursed `can_activate_mana_ability_now`, giving O(N!) readiness calls. The
    /// single-authority non-simulating predicate caps the count at O(N).
    #[test]
    fn bulk_treasure_activation_is_linear_not_factorial() {
        const N: usize = 6;
        let mut state = GameState::new_two_player(42);
        let ids: Vec<ObjectId> = (0..N)
            .map(|i| {
                make_any_color_treasure(
                    &mut state,
                    9200 + i as u64,
                    PlayerId(0),
                    ManaColor::ALL.to_vec(),
                )
            })
            .collect();

        MANA_READINESS_CALLS.store(0, Ordering::Relaxed);
        let result = crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: ids[0],
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("Treasure should activate into a color prompt");

        // O(N!) pre-fix blows far past this; O(N) post-fix stays well under it.
        // The bound carries slack for parallel-schedule noise: MANA_READINESS_CALLS
        // is a bare process-global, so any CONCURRENTLY-running test that exercises
        // mana readiness increments it between this test's store(0) and load. The
        // detector's discrimination survives the slack — the O(N!) regression this
        // guards against produces >= 6! = 720 calls at N = 6, 15x over this bound,
        // while observed schedule pollution is single-digit.
        assert!(
            MANA_READINESS_CALLS.load(Ordering::Relaxed) <= 8 * N,
            "readiness calls must be linear in N (got {}, bound {})",
            MANA_READINESS_CALLS.load(Ordering::Relaxed),
            8 * N
        );

        let WaitingFor::ChooseManaColor {
            context: ManaChoiceContext::ManaAbility(pending),
            ..
        } = &result.waiting_for
        else {
            panic!("expected ChooseManaColor, got {:?}", result.waiting_for);
        };
        assert_eq!(
            pending.batch_siblings,
            ids[1..].to_vec(),
            "the other five Treasures are batchable twins"
        );

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: N as u32,
            },
        )
        .expect("bulk color choice should resolve");
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Red),
            N,
            "all six Treasures each produced one red"
        );
    }

    /// CR 106.12: A tapped `{T}: Add` source can't pay its tap cost, so the cheap
    /// gate (`mana_ability_ready_without_simulation`) rejects it BEFORE the skip
    /// shortcut and before any legality clone — A(a).
    #[test]
    fn cheap_gate_rejects_tapped_tap_mana_source_without_clone() {
        let mut state = GameState::new_two_player(42);
        let dork = make_tap_any_color_creature(&mut state, 9300, PlayerId(0), false);
        state.objects.get_mut(&dork).unwrap().tapped = true;
        let def = state.objects.get(&dork).unwrap().abilities[0].clone();

        crate::game::perf_counters::reset();
        let activatable = can_activate_mana_ability_now(&state, PlayerId(0), dork, 0, &def);
        let snap = crate::game::perf_counters::snapshot();

        assert!(
            !activatable,
            "a tapped {{T}} mana source can't pay its tap cost (CR 106.12)"
        );
        assert_eq!(
            snap.state_clone_for_legality, 0,
            "cheap gate rejects before any legality clone"
        );
    }

    /// CR 604.1: Make the O(1) `StaticModePresence` index precise, then zero the
    /// perf counters. **Every self-sacrifice cheap-gate assertion below must go
    /// through this.** A fresh `GameState` seeds
    /// `StaticModePresence::all_present()`, so `legality_simulation_is_redundant`'s
    /// `CantPayCost` presence guard declines the fast path until the layers
    /// pipeline has flushed — a test that skips the flush measures an inert fast
    /// path and its `== 0` clone assertion fails. Production always flushes first
    /// (`public_state::finalize_rules_state` -> `finalize_display_state`), so this
    /// mirrors production rather than papering over it.
    fn flush_and_reset(state: &mut GameState) {
        crate::game::layers::flush_layers(state);
        crate::game::perf_counters::reset();
    }

    /// CR 701.21a: the bare self-sacrifice cost component — "Sacrifice this".
    fn self_sacrifice_cost() -> AbilityCost {
        AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1))
    }

    /// CR 111.10a: Treasure's `{T}, Sacrifice this token` cost tree.
    fn tap_and_self_sacrifice_cost() -> AbilityCost {
        AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, self_sacrifice_cost()],
        }
    }

    fn any_one_color(count: QuantityExpr) -> ManaProduction {
        ManaProduction::AnyOneColor {
            count,
            color_options: ManaColor::ALL.to_vec(),
            contribution: ManaContribution::Base,
        }
    }

    /// Attach one activated mana ability (`cost` -> `produced`) to a fresh
    /// battlefield object at ability index 0. Single builder for the
    /// self-sacrifice cheap-gate fixtures, so each test below states only the
    /// axis it actually varies.
    fn spawn_mana_source(
        state: &mut GameState,
        card: u64,
        player: PlayerId,
        name: &str,
        cost: AbilityCost,
        produced: ManaProduction,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            player,
            name.to_string(),
            Zone::Battlefield,
        );
        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(cost);
        Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(def);
        id
    }

    /// CR 118.3: install a global "players can't sacrifice a creature to pay a
    /// cost" static (Yasharn class) on its own battlefield permanent. Fixture
    /// shape mirrors `sacrifice_mana_cost_rejects_prohibited_selected_permanent`.
    fn install_cant_sacrifice_creature_static(state: &mut GameState, card: u64, player: PlayerId) {
        let lock = create_object(
            state,
            CardId(card),
            player,
            "Cost Lock".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&lock)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantPayCost {
                who: ProhibitionScope::AllPlayers,
                cost: CostPaymentProhibition::Sacrifice {
                    filter: TargetFilter::Typed(TypedFilter::creature()),
                },
            }));
    }

    /// CR 111.10a + CR 701.21a: A Treasure's `Composite{{Tap, Sacrifice this}}`
    /// mana cost IS conclusively decided without simulating. The sacrifice target
    /// is the ability's own source, so — behind the two state-aware guards in
    /// `legality_simulation_is_redundant` — it is exactly as deterministic as the
    /// bare `{T}` cost the cheap gate already skips.
    ///
    /// A(b), **rewritten**: this test previously pinned the pre-fix `clone >= 1`
    /// behavior, which is the behavior being changed.
    ///
    /// REVERT-PROBE: drop the `has_unambiguous_self_sacrifice_component` disjunct
    /// from `legality_simulation_is_redundant` and `state_clone_for_legality`
    /// returns to 1 while `activatable` stays true.
    #[test]
    fn composite_tap_self_sacrifice_skips_legality_clone() {
        let mut state = GameState::new_two_player(42);
        let treasure =
            make_any_color_treasure(&mut state, 9301, PlayerId(0), ManaColor::ALL.to_vec());
        let def = state.objects.get(&treasure).unwrap().abilities[0].clone();

        flush_and_reset(&mut state);
        let activatable = can_activate_mana_ability_now(&state, PlayerId(0), treasure, 0, &def);
        let snap = crate::game::perf_counters::snapshot();

        assert!(
            activatable,
            "an untapped Treasure with a legal self-sacrifice is activatable \
             (positive reach-guard: a 0-clone count is meaningless if the source \
             was rejected upstream by the readiness gate)"
        );
        assert_eq!(
            snap.state_clone_for_legality, 0,
            "a whole-tree choice-free self-sacrifice cost is conclusively payable \
             (CR 111.10a + CR 701.21a) — no legality clone"
        );
    }

    /// CR 111.10c: Gold's tapless `Sacrifice this token: Add one mana of any
    /// color` also skips the clone. The design deliberately composes
    /// `has_unambiguous_self_sacrifice_component` (which requires a self-sacrifice
    /// component to be present) rather than the `{T}`/`{Q}` anchor, so the tapless
    /// half of the class is in — a *tapped* Gold token genuinely can still be
    /// sacrificed for mana.
    ///
    /// REVERT-PROBE: re-anchor the fast path on `has_tap_component` and this goes
    /// red while `composite_tap_self_sacrifice_skips_legality_clone` stays green.
    #[test]
    fn tapless_self_sacrifice_skips_legality_clone() {
        let mut state = GameState::new_two_player(42);
        let gold = spawn_mana_source(
            &mut state,
            9310,
            PlayerId(0),
            "Gold",
            self_sacrifice_cost(),
            any_one_color(QuantityExpr::Fixed { value: 1 }),
        );
        // CR 106.12: a tapped source with no {T} component is still payable —
        // the readiness gate's tapped check is gated on `has_tap_component`.
        state.objects.get_mut(&gold).unwrap().tapped = true;
        let def = state.objects.get(&gold).unwrap().abilities[0].clone();

        flush_and_reset(&mut state);
        let activatable = can_activate_mana_ability_now(&state, PlayerId(0), gold, 0, &def);
        let snap = crate::game::perf_counters::snapshot();

        assert!(
            activatable,
            "a tapped Gold token can still pay its tapless self-sacrifice cost \
             (CR 111.10c) — positive reach-guard for the clone count below"
        );
        assert_eq!(
            snap.state_clone_for_legality, 0,
            "a tapless self-sacrifice cost is conclusively payable — no legality clone"
        );
    }

    /// **The direct discharge of "the fast path must not change the ANSWER."**
    ///
    /// For every shape the fast path now skips, the skipped simulation is run
    /// explicitly and asserted to return the same `true` — so the design rests on
    /// a measurement rather than on the assumption that the simulation would have
    /// agreed. This is an equivalence test: it passes before and after the change
    /// by construction, and it is the anti-vacuity backstop for U1/U2.
    ///
    /// Shapes (d) and (e) are the **Lotus Blossom class** (`lotus blossom`,
    /// `glittering stockpile`, `shrine of boundless growth`): the produced amount
    /// is `CountersOn { scope: Source }`, so the production tail reads the source
    /// **after** `sacrifice_permanent` has already moved it to the graveyard —
    /// last known information per CR 608.2h. (e) is the boundary where that read
    /// yields zero. Either way the tail is infallible, so the legality answer
    /// stays `true`; only the *amount* of mana can differ.
    #[test]
    fn self_sacrifice_fast_path_answer_matches_simulation() {
        let assert_agrees =
            |state: &GameState, id: ObjectId, def: &AbilityDefinition, label: &str| {
                assert!(
                    can_activate_mana_ability_by_simulation(state, PlayerId(0), id, 0, def),
                    "{label}: the simulation the fast path skips must itself answer true"
                );
                assert!(
                    can_activate_mana_ability_now(state, PlayerId(0), id, 0, def),
                    "{label}: the fast path must report the simulation's answer"
                );
            };

        // (a) Treasure — `{T}, Sacrifice this` -> one mana of any color.
        let mut state = GameState::new_two_player(42);
        let treasure =
            make_any_color_treasure(&mut state, 9320, PlayerId(0), ManaColor::ALL.to_vec());
        let def = state.objects.get(&treasure).unwrap().abilities[0].clone();
        crate::game::layers::flush_layers(&mut state);
        assert_agrees(&state, treasure, &def, "Treasure {T} + self-sacrifice");

        // (b) Gold — tapless `Sacrifice this`.
        let mut state = GameState::new_two_player(42);
        let gold = spawn_mana_source(
            &mut state,
            9321,
            PlayerId(0),
            "Gold",
            self_sacrifice_cost(),
            any_one_color(QuantityExpr::Fixed { value: 1 }),
        );
        let def = state.objects.get(&gold).unwrap().abilities[0].clone();
        crate::game::layers::flush_layers(&mut state);
        assert_agrees(&state, gold, &def, "Gold tapless self-sacrifice");

        // (c) Colorless production — no color prompt, so the simulation runs the
        // whole post-sacrifice production tail instead of parking on a choice.
        let mut state = GameState::new_two_player(42);
        let scion = spawn_mana_source(
            &mut state,
            9322,
            PlayerId(0),
            "Eldrazi Scion",
            self_sacrifice_cost(),
            ManaProduction::Colorless {
                count: QuantityExpr::Fixed { value: 1 },
            },
        );
        let def = state.objects.get(&scion).unwrap().abilities[0].clone();
        crate::game::layers::flush_layers(&mut state);
        assert_agrees(&state, scion, &def, "colorless self-sacrifice production");

        // (d) CR 608.2h — source-referential produced amount, counters PRESENT.
        for (counters, label) in [
            (3u32, "Lotus Blossom class, 3 petal counters"),
            (0u32, "Lotus Blossom class, ZERO petal counters"),
        ] {
            let mut state = GameState::new_two_player(42);
            let blossom = spawn_mana_source(
                &mut state,
                9323,
                PlayerId(0),
                "Lotus Blossom",
                tap_and_self_sacrifice_cost(),
                any_one_color(QuantityExpr::Ref {
                    qty: QuantityRef::CountersOn {
                        scope: ObjectScope::Source,
                        counter_type: Some(CounterType::Generic("petal".to_string())),
                    },
                }),
            );
            if counters > 0 {
                state
                    .objects
                    .get_mut(&blossom)
                    .unwrap()
                    .counters_mut(Reader::Outside)
                    .insert(CounterType::Generic("petal".to_string()), counters);
            }
            let def = state.objects.get(&blossom).unwrap().abilities[0].clone();
            crate::game::layers::flush_layers(&mut state);
            assert_agrees(&state, blossom, &def, label);
        }
    }

    /// CR 701.21a: a **non-self** `Sacrifice` target stays OUT of the fast path —
    /// a legal victim may not exist, so its simulation is load-bearing. Phyrexian
    /// Altar shape, with a legal victim on the board so the readiness gate passes
    /// and the decision seam is genuinely reached.
    ///
    /// The `activatable == true` assertion is the paired positive control: it
    /// proves readiness passed, so `>= 1` measures the fast path declining rather
    /// than an upstream rejection.
    #[test]
    fn non_self_sacrifice_mana_cost_still_simulates() {
        let mut state = GameState::new_two_player(42);
        let altar = spawn_mana_source(
            &mut state,
            9330,
            PlayerId(0),
            "Phyrexian Altar",
            AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Tap,
                    AbilityCost::Sacrifice(SacrificeCost::count(
                        TargetFilter::Typed(TypedFilter::creature()),
                        1,
                    )),
                ],
            },
            any_one_color(QuantityExpr::Fixed { value: 1 }),
        );
        let victim = create_object(
            &mut state,
            CardId(9331),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&victim)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let def = state.objects.get(&altar).unwrap().abilities[0].clone();

        flush_and_reset(&mut state);
        let activatable = can_activate_mana_ability_now(&state, PlayerId(0), altar, 0, &def);
        let snap = crate::game::perf_counters::snapshot();

        assert!(
            activatable,
            "a legal victim is on the board, so readiness passes and the decision \
             seam is really reached (positive control for the clone count)"
        );
        assert!(
            snap.state_clone_for_legality >= 1,
            "a non-self Sacrifice target must still simulate — the victim's \
             existence is not settled by the cost's AST shape"
        );
    }

    /// **Guard 1 — CR 601.2g.** A permanent already committed to a pending
    /// spell's additional sacrifice cost is reserved: paying this ability's cost
    /// would error at `continue_mana_ability_cost_payment_in_node`, so the fast
    /// path must decline and let the simulation report `false`.
    ///
    /// Multi-authority fixture: two definition-identical Treasures on one board,
    /// exactly one reserved. A hoisted or board-global guard fails this test,
    /// because the guard is keyed on `source_id`.
    ///
    /// **Non-vacuity:** the unreserved sibling reporting `true` is what proves the
    /// reservation was really installed — `PendingCast::new` seeds
    /// `deferred_sacrificed_permanents` **empty**, so a fixture that only installs
    /// a `PendingCast` reserves nothing and both sources would report `true`.
    ///
    /// REVERT-PROBE: delete the `cost_sacrifices_reserved_source` term and the
    /// reserved source flips to `true` with 0 clones.
    #[test]
    fn self_sacrifice_reserved_for_pending_cast_still_simulates() {
        use crate::types::game_state::{DeferredSpellSacrifice, PendingCast};

        let mut state = GameState::new_two_player(42);
        let reserved =
            make_any_color_treasure(&mut state, 9340, PlayerId(0), ManaColor::ALL.to_vec());
        let sibling =
            make_any_color_treasure(&mut state, 9341, PlayerId(0), ManaColor::ALL.to_vec());
        let spell = create_object(
            &mut state,
            CardId(9342),
            PlayerId(0),
            "Some Spell".to_string(),
            Zone::Stack,
        );
        let mut pending = PendingCast::new(
            spell,
            CardId(9342),
            ResolvedAbility::new(
                Effect::unimplemented("Some Spell", "test fixture"),
                Vec::new(),
                spell,
                PlayerId(0),
            ),
            ManaCost::generic(1),
        );
        // CR 601.2g: `deferred_spell_sacrifice_reserved` matches on `object_id`
        // alone, and `PendingCast::new` seeds this vector empty — the reservation
        // must be pushed explicitly or the test passes vacuously.
        pending
            .deferred_sacrificed_permanents
            .push(DeferredSpellSacrifice::Selected {
                instance: None,
                payment_start: None,
                origin: Default::default(),
                object_id: reserved,
                filter: TargetFilter::Typed(TypedFilter::permanent()),
                completed_action: None,
            });
        state.pending_cast = Some(Box::new(pending));

        let def = state.objects.get(&reserved).unwrap().abilities[0].clone();

        flush_and_reset(&mut state);
        let reserved_activatable =
            can_activate_mana_ability_now(&state, PlayerId(0), reserved, 0, &def);
        let reserved_snap = crate::game::perf_counters::snapshot();

        crate::game::perf_counters::reset();
        let sibling_activatable =
            can_activate_mana_ability_now(&state, PlayerId(0), sibling, 0, &def);
        let sibling_snap = crate::game::perf_counters::snapshot();

        assert!(
            !reserved_activatable,
            "a Treasure reserved for a pending spell's additional sacrifice cost \
             can't also pay this mana ability's cost (CR 601.2g)"
        );
        assert!(
            reserved_snap.state_clone_for_legality >= 1,
            "the reserved source declines the fast path and simulates"
        );
        assert!(
            sibling_activatable,
            "the definition-identical UNRESERVED sibling on the same board is \
             still activatable — this is the non-vacuity guard proving the \
             reservation was really installed"
        );
        assert_eq!(
            sibling_snap.state_clone_for_legality, 0,
            "the guard is per-source_id, not board-global: the sibling still \
             takes the fast path"
        );
    }

    /// **Guard 2 — CR 118.3 + CR 601.2h, non-vacuously.** The readiness gate
    /// evaluates `player_cant_sacrifice_as_cost` on the PRE-payment state, but the
    /// payment re-evaluates it after this cost tree's `{T}` component has already
    /// tapped the source, and a prohibition's object filter can read that tapped
    /// bit (`FilterProp::Tapped`). So whenever any `CantPayCost` static is
    /// functioning, the fast path declines and simulates.
    ///
    /// The static here filters **creatures**, which does not match the artifact
    /// Treasure, so readiness still passes and the decision seam is genuinely
    /// reached — the guard is measured, not inferred from an upstream rejection.
    ///
    /// REVERT-PROBE: delete the `static_kind_present` term and the main arm's
    /// clone count drops to 0.
    #[test]
    fn cant_pay_cost_static_presence_declines_self_sacrifice_fast_path() {
        // Main arm: the static IS present.
        let mut state = GameState::new_two_player(42);
        let treasure =
            make_any_color_treasure(&mut state, 9350, PlayerId(0), ManaColor::ALL.to_vec());
        install_cant_sacrifice_creature_static(&mut state, 9351, PlayerId(0));
        let def = state.objects.get(&treasure).unwrap().abilities[0].clone();

        flush_and_reset(&mut state);
        // Non-vacuity FIRST: `static_kind_present` is an O(1) absence
        // short-circuit, so an unflushed or mis-built board would let the
        // assertions below pass for free.
        assert!(
            static_kind_present(&state, StaticModeKind::CantPayCost),
            "the CantPayCost static must be functioning, or Guard 2 is untested"
        );
        let activatable = can_activate_mana_ability_now(&state, PlayerId(0), treasure, 0, &def);
        let snap = crate::game::perf_counters::snapshot();

        assert!(
            activatable,
            "the prohibition filters creatures, so an artifact Treasure is still \
             activatable — readiness passed and the decision seam was reached"
        );
        assert!(
            snap.state_clone_for_legality >= 1,
            "Guard 2 declines the fast path while any CantPayCost static is present"
        );

        // Paired positive control: the identical board WITHOUT the static.
        let mut control = GameState::new_two_player(42);
        let treasure =
            make_any_color_treasure(&mut control, 9350, PlayerId(0), ManaColor::ALL.to_vec());
        let def = control.objects.get(&treasure).unwrap().abilities[0].clone();

        flush_and_reset(&mut control);
        assert!(
            !static_kind_present(&control, StaticModeKind::CantPayCost),
            "control board carries no CantPayCost static"
        );
        let activatable = can_activate_mana_ability_now(&control, PlayerId(0), treasure, 0, &def);
        let snap = crate::game::perf_counters::snapshot();

        assert!(activatable, "control Treasure is activatable");
        assert_eq!(
            snap.state_clone_for_legality, 0,
            "without the static the same board takes the fast path — this is what \
             makes the `>= 1` above a measurement rather than a broken board"
        );
    }

    /// **The correctness guard: a genuinely prohibited self-sacrifice source must
    /// report `false`.** The opposite fixture from Guard 2's test — here the
    /// `CantPayCost { Sacrifice { creature } }` filter **matches** the source, so
    /// the source really cannot pay.
    ///
    /// The answer must arrive from the **readiness gate** (`is_payable_for_mana_ability`
    /// -> the `SelfRef` sacrifice arm's `!player_cant_sacrifice_as_cost` check),
    /// BEFORE the cheap-gate decision is consulted. That is why
    /// `state_clone_for_legality == 0` is load-bearing here: it pins that the
    /// `false` came from readiness and not from a simulation. It goes red if
    /// anyone reorders the decision seam ahead of the readiness gate.
    ///
    /// Both sub-cases carry a paired no-static control asserting `true`, so the
    /// negative cannot pass because of summoning sickness, a tapped bit, or a
    /// missing core type. **Deliberate asymmetry:** the control also reports 0
    /// clones (it takes the fast path), so the discriminator between the arms is
    /// `activatable`, never the counter.
    #[test]
    fn self_sacrifice_under_cant_pay_cost_static_reports_unactivatable() {
        for (label, cost) in [
            ("tapless self-sacrifice creature", self_sacrifice_cost()),
            (
                "tap-anchored self-sacrifice creature",
                tap_and_self_sacrifice_cost(),
            ),
        ] {
            let build = |with_static: bool| {
                let mut state = GameState::new_two_player(42);
                let source = spawn_mana_source(
                    &mut state,
                    9360,
                    PlayerId(0),
                    "Wild Cantor",
                    cost.clone(),
                    any_one_color(QuantityExpr::Fixed { value: 1 }),
                );
                {
                    let obj = state.objects.get_mut(&source).unwrap();
                    // CR 118.3: the prohibition's filter is applied to the
                    // sacrificed object itself, so the source must be a creature
                    // for the static to match it.
                    obj.card_types.core_types.push(CoreType::Creature);
                    // CR 302.6: keep the {T} sub-case out of the summoning-sickness
                    // gate, so the only reason for a `false` is the prohibition.
                    obj.summoning_sick = false;
                }
                if with_static {
                    install_cant_sacrifice_creature_static(&mut state, 9361, PlayerId(0));
                }
                let def = state.objects.get(&source).unwrap().abilities[0].clone();
                (state, source, def)
            };

            let (mut state, source, def) = build(true);
            flush_and_reset(&mut state);
            assert!(
                static_kind_present(&state, StaticModeKind::CantPayCost),
                "{label}: the CantPayCost static must be functioning, or this \
                 negative assertion is vacuous"
            );
            let activatable = can_activate_mana_ability_now(&state, PlayerId(0), source, 0, &def);
            let snap = crate::game::perf_counters::snapshot();

            assert!(
                !activatable,
                "{label}: a creature under a `can't sacrifice a creature to pay a \
                 cost` static can't pay its own self-sacrifice mana cost (CR 118.3)"
            );
            assert_eq!(
                snap.state_clone_for_legality, 0,
                "{label}: the `false` must come from the readiness gate, BEFORE \
                 the cheap-gate decision — not from a legality simulation"
            );

            let (mut control, source, def) = build(false);
            flush_and_reset(&mut control);
            assert!(
                !static_kind_present(&control, StaticModeKind::CantPayCost),
                "{label}: control board carries no CantPayCost static"
            );
            let activatable = can_activate_mana_ability_now(&control, PlayerId(0), source, 0, &def);
            assert!(
                activatable,
                "{label}: without the static the SAME source is activatable — this \
                 is what proves the `false` above is caused by the prohibition and \
                 not by sickness, a tapped bit, or a missing core type"
            );
        }
    }

    /// **CR 616.1 — the replacement disposition, tested rather than asserted.**
    /// A "would be put into a graveyard" `Moved` replacement applies to the
    /// sacrifice's inner battlefield -> graveyard move, so `sacrifice_permanent`
    /// returns `NeedsReplacementChoice`. The self-sacrifice payment arm maps that
    /// to `Ok(ManaAbilityPaymentProgress::Paused)`, which the payment loop returns
    /// as `Ok` — so the simulation reports `true`, the same answer the fast path
    /// reports. A replacement makes the payment **pause**, never **fail**.
    ///
    /// **Reach-guard first, and it is mandatory:** without it the test would pass
    /// on a replacement definition that never matched, which is the exact failure
    /// mode this row exists to rule out.
    #[test]
    fn self_sacrifice_with_graveyard_replacement_matches_simulation() {
        use crate::types::ability::{ReplacementDefinition, ReplacementMode};
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let treasure =
            make_any_color_treasure(&mut state, 9370, PlayerId(0), ManaColor::ALL.to_vec());
        let leyline = create_object(
            &mut state,
            CardId(9371),
            PlayerId(0),
            "Leyline of the Void".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&leyline)
            .unwrap()
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::Moved)
            .destination_zone(Zone::Graveyard)
            .mode(ReplacementMode::Optional { decline: None })]
        .into();
        let def = state.objects.get(&treasure).unwrap().abilities[0].clone();
        crate::game::layers::flush_layers(&mut state);

        // Reach-guard: prove on a throwaway clone that the definition genuinely
        // intercepts this sacrifice's inner graveyard move.
        let mut probe = state.clone();
        let outcome =
            sacrifice::sacrifice_permanent(&mut probe, treasure, PlayerId(0), &mut Vec::new())
                .expect("sacrificing an on-battlefield permanent must not error");
        assert!(
            matches!(
                outcome,
                sacrifice::SacrificeOutcome::NeedsReplacementChoice(_)
            ),
            "the graveyard-move replacement must really apply (CR 616.1), or the \
             equivalence below would be asserted on a replacement that never fired"
        );

        assert!(
            can_activate_mana_ability_by_simulation(&state, PlayerId(0), treasure, 0, &def),
            "a CR 616.1 replacement makes the simulated payment PAUSE, not fail — \
             `activate_mana_ability` still returns Ok"
        );
        assert!(
            can_activate_mana_ability_now(&state, PlayerId(0), treasure, 0, &def),
            "the fast path reports the same answer, so no guard is needed for the \
             replacement axis"
        );
    }

    /// CR 605.3a + CR 106.12: A ready plain `{T}: Add` source is activatable and
    /// its `{T}`-only cost is conclusively payable by the cheap gate, so NO
    /// legality clone is taken — B (revert-failing: pre-fix takes one clone here).
    #[test]
    fn plain_tap_mana_source_skips_legality_clone() {
        let mut state = GameState::new_two_player(42);
        let dork = make_tap_any_color_creature(&mut state, 9302, PlayerId(0), false);
        let def = state.objects.get(&dork).unwrap().abilities[0].clone();

        crate::game::perf_counters::reset();
        let activatable = can_activate_mana_ability_now(&state, PlayerId(0), dork, 0, &def);
        let snap = crate::game::perf_counters::snapshot();

        assert!(activatable, "a ready {{T}}: Add source is activatable");
        assert_eq!(
            snap.state_clone_for_legality, 0,
            "a {{T}}-only mana cost is conclusively payable by the cheap gate — no clone"
        );
    }

    /// CR 601.2g: A filter land's `Composite{{Mana, Tap}}` cost still simulates —
    /// the cheap-gate skip must not apply to mana sub-costs. Affordable pool keeps
    /// it activatable (behavior preserved). C — behavior-preservation only, so we
    /// do NOT assert a zero clone count.
    #[test]
    fn filter_land_composite_still_activatable_via_simulation() {
        let mut state = GameState::new_two_player(42);
        let (ruins, ability) = setup_sunken_ruins(&mut state);
        seed_pool_with(&mut state, PlayerId(0), ManaType::Black, 1);

        crate::game::perf_counters::reset();
        let activatable = can_activate_mana_ability_now(&state, PlayerId(0), ruins, 0, &ability);
        let snap = crate::game::perf_counters::snapshot();

        assert!(
            activatable,
            "an affordable filter land remains activatable (behavior preserved)"
        );
        assert!(
            snap.state_clone_for_legality >= 1,
            "a Composite{{Mana, Tap}} cost must still simulate (CR 601.2g)"
        );
    }

    /// CR 605.3a: The board-wide mana-display sweep over N untapped `{T}: Add`
    /// sources takes ZERO legality clones — the headline regression. Pre-fix every
    /// source cloned + simulated (N clones, the Cryptolith-Rite clone-storm). D.
    #[test]
    fn mana_display_sweep_is_clone_free_for_tap_only_sources() {
        const N: usize = 8;
        let mut state = GameState::new_two_player(42);
        for i in 0..N {
            make_tap_any_color_creature(&mut state, 9400 + i as u64, PlayerId(0), false);
        }
        assert_eq!(
            state.battlefield.len(),
            N,
            "board has exactly N {{T}}: Add sources"
        );

        crate::game::public_state::mark_mana_display_dirty(&mut state);
        crate::game::perf_counters::reset();
        crate::game::derived::derive_display_state(&mut state);
        let snap = crate::game::perf_counters::snapshot();

        assert_eq!(
            snap.mana_display_sweeps, 1,
            "exactly one board-wide mana sweep"
        );
        assert_eq!(
            snap.mana_display_swept_objects, N as u64,
            "the sweep visited all N battlefield objects"
        );
        assert_eq!(
            snap.state_clone_for_legality, 0,
            "no per-source legality clone for {{T}}-only sources (revert-failing: pre-fix = N clones)"
        );
    }

    /// Direct classifier unit tests for `AbilityCost::all_components_cheap_gate_covered`
    /// and the `cost_conclusively_payable_by_cheap_gate` wrapper anchor guard.
    #[test]
    fn cheap_gate_cost_classification_units() {
        assert!(AbilityCost::Tap.all_components_cheap_gate_covered());
        assert!(AbilityCost::Untap.all_components_cheap_gate_covered());
        assert!(AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, AbilityCost::Untap]
        }
        .all_components_cheap_gate_covered());
        assert!(!AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::Mana {
                    cost: ManaCost::generic(1)
                }
            ]
        }
        .all_components_cheap_gate_covered());
        assert!(!AbilityCost::Mana {
            cost: ManaCost::generic(1)
        }
        .all_components_cheap_gate_covered());
        // Empty composite is vacuously all()-true at the classifier level...
        assert!(AbilityCost::Composite { costs: vec![] }.all_components_cheap_gate_covered());

        // ...but the wrapper's {T}/{Q} anchor guards the degenerate empty
        // Composite, and a None cost is conclusively payable (no cost to pay).
        assert!(mana_sources::cost_conclusively_payable_by_cheap_gate(&None));
        assert!(!mana_sources::cost_conclusively_payable_by_cheap_gate(
            &Some(AbilityCost::Composite { costs: vec![] })
        ));
        assert!(mana_sources::cost_conclusively_payable_by_cheap_gate(
            &Some(AbilityCost::Tap)
        ));
    }

    /// Hostile classifier coverage: costs whose every component is NOT a
    /// tap/untap symbol must NOT be skipped (the wrapper returns false, so the
    /// caller falls through to full simulation). Mill needs a populated library
    /// and EffectCost an arbitrary effect, so these are asserted at the
    /// classifier/wrapper level rather than as full runtime cards; the runtime
    /// "falls through to simulate" path itself is exercised by
    /// `non_self_sacrifice_mana_cost_still_simulates` (A(b)) and
    /// `filter_land_composite_still_activatable_via_simulation` (C).
    #[test]
    fn cheap_gate_hostile_costs_must_simulate() {
        let tap_mill = Some(AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, AbilityCost::Mill { count: 1 }],
        });
        assert!(!mana_sources::cost_conclusively_payable_by_cheap_gate(
            &tap_mill
        ));

        let effect_cost = Some(AbilityCost::EffectCost {
            effect: Box::new(Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            }),
        });
        assert!(!mana_sources::cost_conclusively_payable_by_cheap_gate(
            &effect_cost
        ));

        // Bare Mana-only cost (no {T}) — the wrapper's anchor requires a {T}/{Q}
        // component, so a mana-only cost is never skipped.
        let mana_only = Some(AbilityCost::Mana {
            cost: ManaCost::generic(1),
        });
        assert!(!mana_sources::cost_conclusively_payable_by_cheap_gate(
            &mana_only
        ));

        // None cost is conclusively payable (covered above too) — sanity anchor.
        assert!(mana_sources::cost_conclusively_payable_by_cheap_gate(&None));
    }

    /// CR 302.6 / CR 702.10: A summoning-sick creature's `{T}` mana ability is not a
    /// batch sibling, but granting Haste lifts the gate so the twin batches again.
    #[test]
    fn batch_excludes_summoning_sick_tap_mana_creature() {
        let mut state = GameState::new_two_player(42);
        let ready = make_tap_any_color_creature(&mut state, 9600, PlayerId(0), false);
        let sick = make_tap_any_color_creature(&mut state, 9601, PlayerId(0), true);
        let def = state.objects.get(&ready).unwrap().abilities[0].clone();

        // CR 302.6: summoning-sick {T} mana creature is NOT a batch sibling.
        let siblings = batch_eligible_siblings(&state, PlayerId(0), ready, &def);
        assert!(
            !siblings.contains(&sick),
            "summoning-sick {{T}} mana creature must not batch (CR 302.6)"
        );

        // CR 702.10: Haste lifts the gate → the twin becomes a valid sibling.
        state
            .objects
            .get_mut(&sick)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Haste);
        let siblings = batch_eligible_siblings(&state, PlayerId(0), ready, &def);
        assert!(
            siblings.contains(&sick),
            "a hasty {{T}} mana creature IS a batch sibling (CR 702.10)"
        );
    }

    /// CR 702.26b: Phased-out permanents are treated as though they do not
    /// exist, so a phased-out mana source cannot batch with a visible twin.
    #[test]
    fn batch_excludes_phased_out_mana_sibling() {
        let mut state = GameState::new_two_player(42);
        let ready = make_any_color_treasure(&mut state, 9700, PlayerId(0), ManaColor::ALL.to_vec());
        let phased =
            make_any_color_treasure(&mut state, 9701, PlayerId(0), ManaColor::ALL.to_vec());
        let def = state.objects.get(&ready).unwrap().abilities[0].clone();

        let mut events = Vec::new();
        crate::game::phasing::phase_out_object(
            &mut state,
            phased,
            crate::game::game_object::PhaseOutCause::Directly,
            &mut events,
        );

        let siblings = batch_eligible_siblings(&state, PlayerId(0), ready, &def);
        assert!(
            !siblings.contains(&phased),
            "phased-out mana sources must not batch (CR 702.26b)"
        );
        assert!(
            !can_activate_mana_ability_now(&state, PlayerId(0), phased, 0, &def),
            "phased-out mana sources must fail the readiness gate (CR 702.26b)"
        );
        let rejected = activate_mana_ability(
            &mut state,
            phased,
            PlayerId(0),
            0,
            &def,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        );
        assert!(
            matches!(rejected, Err(EngineError::ActionNotAllowed(_))),
            "phased-out mana sources must fail executor activation (CR 702.26b)"
        );
    }

    /// CR 605.3a: A count larger than the available sources is rejected before
    /// any mana is produced — no partial application.
    #[test]
    fn batch_activation_rejects_count_above_available() {
        let mut state = GameState::new_two_player(42);
        let a = make_any_color_treasure(&mut state, 9101, PlayerId(0), ManaColor::ALL.to_vec());
        let b = make_any_color_treasure(&mut state, 9102, PlayerId(0), ManaColor::ALL.to_vec());

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: a,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("activate first Treasure");

        let rejected = crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: 5,
            },
        );
        assert!(
            rejected.is_err(),
            "count 5 with only two sources is illegal"
        );
        assert!(
            state
                .objects
                .get(&b)
                .is_some_and(|o| o.zone == Zone::Battlefield),
            "the sibling is untouched by the rejected batch"
        );
        assert_eq!(
            state.players[0].mana_pool.total(),
            0,
            "no mana is produced when the batch is rejected"
        );
    }

    /// CR 605.3b: The default `count = 1` resolves a single source — twins are
    /// left untouched (back-compatible single-tap behavior).
    #[test]
    fn batch_activation_default_count_resolves_single_source() {
        let mut state = GameState::new_two_player(42);
        let a = make_any_color_treasure(&mut state, 9151, PlayerId(0), ManaColor::ALL.to_vec());
        let b = make_any_color_treasure(&mut state, 9152, PlayerId(0), ManaColor::ALL.to_vec());

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: a,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("activate first Treasure");
        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            },
        )
        .expect("single color choice resolves");

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
        assert!(
            state
                .objects
                .get(&b)
                .is_some_and(|o| o.zone == Zone::Battlefield),
            "the sibling remains untapped on the battlefield"
        );
    }

    /// CR 605.3a: Only definition-identical twins batch together — a different
    /// any-color source (distinct ability) is excluded.
    #[test]
    fn batch_groups_only_identical_ability_definitions() {
        let mut state = GameState::new_two_player(42);
        let a = make_any_color_treasure(&mut state, 9201, PlayerId(0), ManaColor::ALL.to_vec());
        let b = make_any_color_treasure(&mut state, 9202, PlayerId(0), ManaColor::ALL.to_vec());
        // Distinct AbilityDefinition (only W/U) → not a twin of the 5-color pair.
        let _other = make_any_color_treasure(
            &mut state,
            9203,
            PlayerId(0),
            vec![ManaColor::White, ManaColor::Blue],
        );

        let result = crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: a,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("activate the 5-color Treasure");

        let WaitingFor::ChooseManaColor {
            context: ManaChoiceContext::ManaAbility(pending),
            ..
        } = &result.waiting_for
        else {
            panic!("expected ChooseManaColor, got {:?}", result.waiting_for);
        };
        assert_eq!(
            pending.batch_siblings,
            vec![b],
            "only the identical 5-color Treasure is offered as a twin"
        );
    }

    /// CR 605.3a: `cost_resolves_without_choice` is the batch eligibility gate —
    /// a deny-by-default whitelist of `Tap`, self-sacrifice, and `Composite`s of
    /// those. Any choice-bearing or unrecognized cost is excluded.
    #[test]
    fn cost_resolves_without_choice_whitelist() {
        // Treasure: Tap + self-sacrifice → batchable.
        assert!(cost_resolves_without_choice(&Some(
            AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Tap,
                    AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
                ],
            }
        )));
        assert!(cost_resolves_without_choice(&Some(AbilityCost::Tap)));
        assert!(cost_resolves_without_choice(&None));

        // Phyrexian Altar: sacrifice a (non-self) creature → requires a choice.
        assert!(!cost_resolves_without_choice(&Some(
            AbilityCost::Sacrifice(SacrificeCost::count(
                TargetFilter::Typed(TypedFilter::creature()),
                1
            ))
        )));
        // Self-sacrifice of more than one is not the single-token shape.
        assert!(!cost_resolves_without_choice(&Some(
            AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 2))
        )));
        // Filter-land style mana sub-cost requires a payment choice.
        assert!(!cost_resolves_without_choice(&Some(
            AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Mana {
                        cost: ManaCost::Cost {
                            shards: vec![],
                            generic: 1,
                        },
                    },
                    AbilityCost::Tap,
                ],
            }
        )));
        // Pay-life is non-interactive but conservatively excluded (deny-by-default).
        assert!(!cost_resolves_without_choice(&Some(AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 1 },
        })));
    }

    #[test]
    fn resolve_composite_cost_taps_pays_life_and_produces_mana() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "Starting Town".to_string(),
            Zone::Battlefield,
        );

        let def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: vec![ManaColor::White, ManaColor::Blue],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                },
            ],
        });

        let mut events = Vec::new();
        resolve_mana_ability(
            &mut state,
            obj_id,
            PlayerId(0),
            &def,
            &mut events,
            Some(ProductionOverride::SingleColor(ManaType::Blue)),
        )
        .unwrap();

        assert!(state.objects.get(&obj_id).unwrap().tapped);
        assert_eq!(state.players[0].life, 19);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::LifeChanged {
                player_id,
                amount: -1,
                ..
            } if *player_id == PlayerId(0)
        )));
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::PermanentTapped { .. })));
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::ManaAdded { .. })));
    }

    #[test]
    fn lions_eye_diamond_discards_hand_and_then_produces_chosen_color() {
        let mut state = GameState::new_two_player(42);
        let led = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Lion's Eye Diamond".to_string(),
            Zone::Battlefield,
        );
        let c1 = create_object(
            &mut state,
            CardId(31),
            PlayerId(0),
            "Card One".to_string(),
            Zone::Hand,
        );
        let c2 = create_object(
            &mut state,
            CardId(32),
            PlayerId(0),
            "Card Two".to_string(),
            Zone::Hand,
        );

        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 3 },
                    color_options: vec![
                        ManaColor::White,
                        ManaColor::Blue,
                        ManaColor::Black,
                        ManaColor::Red,
                        ManaColor::Green,
                    ],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Discard {
                    count: QuantityExpr::Ref {
                        qty: crate::types::ability::QuantityRef::HandSize {
                            player: crate::types::ability::PlayerScope::Controller,
                        },
                    },
                    filter: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                    self_scope: crate::types::ability::DiscardSelfScope::FromHand,
                },
                AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            ],
        });
        Arc::make_mut(&mut state.objects.get_mut(&led).unwrap().abilities).push(ability.clone());

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            led,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        let pending = match waiting {
            WaitingFor::PayCost {
                player,
                kind: PayCostKind::Discard,
                count,
                choices: cards,
                resume:
                    CostResume::ManaAbility {
                        mana_ability: pending_mana_ability,
                    },
                ..
            } => {
                assert_eq!(player, PlayerId(0));
                assert_eq!(count, 2);
                assert_eq!(cards.len(), 2);
                *pending_mana_ability
            }
            other => panic!("expected PayCost Discard (mana ability), got {other:?}"),
        };

        let waiting = handle_discard_for_mana_ability(
            &mut state,
            2,
            &[c1, c2],
            &pending,
            &[c1, c2],
            &mut events,
        )
        .unwrap();

        let pending = match waiting {
            WaitingFor::ChooseManaColor {
                player,
                choice: ManaChoicePrompt::SingleColor { options },
                context,
            } => {
                assert_eq!(player, PlayerId(0));
                assert_eq!(options.len(), 5);
                *expect_mana_ability_context(context)
            }
            other => panic!("expected ChooseManaColor, got {other:?}"),
        };

        assert!(!state.players[0].hand.contains(&c1));
        assert!(!state.players[0].hand.contains(&c2));
        assert!(state.players[0].graveyard.contains(&c1));
        assert!(state.players[0].graveyard.contains(&c2));
        assert_ne!(
            state.objects.get(&led).map(|obj| obj.zone),
            Some(Zone::Battlefield)
        );

        handle_choose_mana_color(
            &mut state,
            &pending,
            &ManaChoicePrompt::SingleColor {
                options: vec![
                    ManaType::White,
                    ManaType::Blue,
                    ManaType::Black,
                    ManaType::Red,
                    ManaType::Green,
                ],
            },
            ManaChoice::SingleColor(ManaType::Red),
            &mut events,
        )
        .unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 3);
    }

    /// CR 605.1a + CR 106.1: Build a Lion's-Eye-Diamond-shaped mana ability —
    /// `Composite[Discard { HandSize }, Sacrifice(SelfRef)]` producing three mana
    /// of one chosen color. Mirrors the real card's parsed cost
    /// (`Discard { count: Ref HandSize(Controller), self_scope: FromHand }` +
    /// `Sacrifice(SelfRef, 1)`), so a name change alone re-targets it to any card
    /// in the same "discard your hand, sacrifice ~: add three mana" class.
    fn discard_hand_sacrifice_three_mana_ability() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 3 },
                    color_options: vec![
                        ManaColor::White,
                        ManaColor::Blue,
                        ManaColor::Black,
                        ManaColor::Red,
                        ManaColor::Green,
                    ],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Discard {
                    count: QuantityExpr::Ref {
                        qty: crate::types::ability::QuantityRef::HandSize {
                            player: crate::types::ability::PlayerScope::Controller,
                        },
                    },
                    filter: None,
                    selection: crate::types::ability::CardSelectionMode::Chosen,
                    self_scope: crate::types::ability::DiscardSelfScope::FromHand,
                },
                AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            ],
        })
    }

    /// Issue #6494 (PRIMARY revert-guard, mana path): Lion's Eye Diamond with an
    /// EMPTY hand must be activatable — its "Discard your hand" leg with an empty
    /// hand is a zero-card discard, paid by doing nothing (CR 601.2h + CR 701.9a).
    ///
    /// Oracle (Scryfall-verified): "Discard your hand, Sacrifice this artifact:
    /// Add three mana of any one color. Activate only as an instant."
    ///
    /// At base the activation surfaces `WaitingFor::PayCost { Discard, count: 0 }`
    /// (a dead prompt that re-emits forever), so the `ChooseManaColor` assertion
    /// fails with `left: PayCost right: ChooseManaColor` — revert-sensitive to the
    /// zero-count auto-pay guard `discard_cost_choice` now inherits from the shared
    /// `casting::resolve_non_self_discard_requirement` authority. The 3-mana
    /// assertion is a positive reach-guard (proves production, not a vacuous halt);
    /// the sacrifice assertion proves the guard consumes ONLY the discard leg and
    /// the self-sacrifice still fires.
    #[test]
    fn lions_eye_diamond_activates_empty_handed_and_produces_chosen_color() {
        let mut state = GameState::new_two_player(42);
        let led = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Lion's Eye Diamond".to_string(),
            Zone::Battlefield,
        );
        // No cards in hand — HandSize(Controller) resolves to 0.
        assert!(state.players[0].hand.is_empty());

        let ability = discard_hand_sacrifice_three_mana_ability();
        Arc::make_mut(&mut state.objects.get_mut(&led).unwrap().abilities).push(ability.clone());

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            led,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        // CR 601.2h + CR 701.9a: no dead PayCost { Discard, count: 0 } — the
        // activation advances straight to the color choice.
        let pending = match waiting {
            WaitingFor::ChooseManaColor {
                player,
                choice: ManaChoicePrompt::SingleColor { options },
                context,
            } => {
                assert_eq!(player, PlayerId(0));
                assert_eq!(options.len(), 5);
                *expect_mana_ability_context(context)
            }
            other => panic!("expected ChooseManaColor, got {other:?}"),
        };

        // CR 701.9a: nothing was discarded — the hand stays empty.
        assert!(state.players[0].hand.is_empty());
        // The self-sacrifice leg still fired — LED left the battlefield for the
        // graveyard, and it is the ONLY card there (the zero-card discard added
        // nothing), proving the guard consumed only the discard leg.
        assert_eq!(state.players[0].graveyard.len(), 1);
        assert!(state.players[0].graveyard.contains(&led));
        assert_ne!(
            state.objects.get(&led).map(|obj| obj.zone),
            Some(Zone::Battlefield)
        );

        handle_choose_mana_color(
            &mut state,
            &pending,
            &ManaChoicePrompt::SingleColor {
                options: vec![
                    ManaType::White,
                    ManaType::Blue,
                    ManaType::Black,
                    ManaType::Red,
                    ManaType::Green,
                ],
            },
            ManaChoice::SingleColor(ManaType::Red),
            &mut events,
        )
        .unwrap();

        // Positive reach-guard: production actually ran (not a vacuous halt).
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 3);
    }

    /// Issue #6494 (mana path, class not card): Diamond Lion shares Lion's Eye
    /// Diamond's "Discard your hand, Sacrifice ~: Add three mana of any one color"
    /// shape, so the empty-hand fix is class-wide, not keyed to one card. Only the
    /// object name differs from the LED case above.
    #[test]
    fn diamond_lion_activates_empty_handed_and_produces_chosen_color() {
        let mut state = GameState::new_two_player(7);
        let lion = create_object(
            &mut state,
            CardId(40),
            PlayerId(0),
            "Diamond Lion".to_string(),
            Zone::Battlefield,
        );
        assert!(state.players[0].hand.is_empty());

        let ability = discard_hand_sacrifice_three_mana_ability();
        Arc::make_mut(&mut state.objects.get_mut(&lion).unwrap().abilities).push(ability.clone());

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            lion,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        let pending = match waiting {
            WaitingFor::ChooseManaColor {
                choice: ManaChoicePrompt::SingleColor { .. },
                context,
                ..
            } => *expect_mana_ability_context(context),
            other => panic!("expected ChooseManaColor, got {other:?}"),
        };
        assert_ne!(
            state.objects.get(&lion).map(|obj| obj.zone),
            Some(Zone::Battlefield)
        );

        handle_choose_mana_color(
            &mut state,
            &pending,
            &ManaChoicePrompt::SingleColor {
                options: vec![
                    ManaType::White,
                    ManaType::Blue,
                    ManaType::Black,
                    ManaType::Red,
                    ManaType::Green,
                ],
            },
            ManaChoice::SingleColor(ManaType::Green),
            &mut events,
        )
        .unwrap();
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 3);
    }

    /// Helper: build a Pit-of-Offerings-style permanent with a `{T}: Add one mana
    /// of any of the exiled cards' colors` mana ability and exile a card linked
    /// to it via `state.exile_links` (the same relation populated by the
    /// `ChangeZone` resolver during the ETB trigger).
    fn pit_of_offerings_with_exiled_card(
        state: &mut GameState,
        owner: PlayerId,
        exiled_card_name: &str,
        exiled_colors: Vec<ManaColor>,
    ) -> (ObjectId, ObjectId) {
        let pit = create_object(
            state,
            CardId(1000),
            owner,
            "Pit of Offerings".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&pit).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
            obj.has_mana_ability = true;
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::ChoiceAmongExiledColors {
                            source: LinkedExileScope::ThisObject,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Tap),
            );
        }
        let exiled = create_object(
            state,
            CardId(2000),
            owner,
            exiled_card_name.to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&exiled).unwrap().color = exiled_colors;
        state.exile_links.push(ExileLink {
            exiled_id: exiled,
            source_id: pit,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });
        (pit, exiled)
    }

    #[test]
    fn pit_of_offerings_with_no_exiled_colored_cards_produces_no_mana() {
        // CR 605.1a + CR 106.5: With zero linked colored exiles the ability has
        // no defined mana type — produces no mana even though the tap cost is
        // paid (the ability is still legal to activate per CR 605.3a).
        let mut state = GameState::new_two_player(42);
        let pit = create_object(
            &mut state,
            CardId(1000),
            PlayerId(0),
            "Pit of Offerings".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&pit).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::ChoiceAmongExiledColors {
                            source: LinkedExileScope::ThisObject,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Tap),
            );
        }

        let def = state.objects.get(&pit).unwrap().abilities[0].clone();
        let mut events = Vec::new();
        resolve_mana_ability(&mut state, pit, PlayerId(0), &def, &mut events, None).unwrap();

        assert!(state.objects.get(&pit).unwrap().tapped);
        assert_eq!(state.players[0].mana_pool.total(), 0);
        // can_activate_mana_ability_now confirms it's still legal — paying the
        // tap is a valid resolution even when no mana is produced.
    }

    #[test]
    fn pit_of_offerings_colorless_exiled_card_produces_no_mana() {
        // CR 106.5: A Mountain card itself has no `colors` (red is implied via
        // its mana ability, not by intrinsic color). For Pit of Offerings the
        // relevant property is the exiled card's printed colors; a card with
        // no printed colors contributes nothing.
        let mut state = GameState::new_two_player(42);
        let (pit, _exiled) =
            pit_of_offerings_with_exiled_card(&mut state, PlayerId(0), "Mountain", vec![]);

        let def = state.objects.get(&pit).unwrap().abilities[0].clone();
        let mut events = Vec::new();
        resolve_mana_ability(&mut state, pit, PlayerId(0), &def, &mut events, None).unwrap();

        assert_eq!(state.players[0].mana_pool.total(), 0);
    }

    #[test]
    fn pit_of_offerings_with_one_colored_exile_produces_that_color() {
        // Single colored exile (Island = Blue): the only legal mana type is {U}.
        let mut state = GameState::new_two_player(42);
        let (pit, _) = pit_of_offerings_with_exiled_card(
            &mut state,
            PlayerId(0),
            "Savannah Lions",
            vec![ManaColor::White],
        );

        let def = state.objects.get(&pit).unwrap().abilities[0].clone();
        let mut events = Vec::new();
        resolve_mana_ability(&mut state, pit, PlayerId(0), &def, &mut events, None).unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::White), 1);
        assert_eq!(state.players[0].mana_pool.total(), 1);
    }

    #[test]
    fn pit_of_offerings_color_options_excludes_colorless_exiles() {
        // CR 605.1a + CR 106.5: With a colorless `Mountain` and a blue `Island`
        // exiled, only `{U}` is a legal mana option.
        let mut state = GameState::new_two_player(42);
        let pit = create_object(
            &mut state,
            CardId(1000),
            PlayerId(0),
            "Pit of Offerings".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&pit)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        Arc::make_mut(&mut state.objects.get_mut(&pit).unwrap().abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::ChoiceAmongExiledColors {
                        source: LinkedExileScope::ThisObject,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );

        let mountain = create_object(
            &mut state,
            CardId(2001),
            PlayerId(0),
            "Mountain".to_string(),
            Zone::Exile,
        );
        // Mountain's intrinsic `color` is empty (its red identity comes from its
        // mana ability, not its colors field).
        state.objects.get_mut(&mountain).unwrap().color = vec![];
        let island = create_object(
            &mut state,
            CardId(2002),
            PlayerId(0),
            "Island".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&island).unwrap().color = vec![];
        let counterspell = create_object(
            &mut state,
            CardId(2003),
            PlayerId(0),
            "Counterspell".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&counterspell).unwrap().color = vec![ManaColor::Blue];

        for exiled in [mountain, island, counterspell] {
            state.exile_links.push(ExileLink {
                exiled_id: exiled,
                source_id: pit,
                kind: ExileLinkKind::TrackedBySource,
                supplier: None,
            });
        }

        // Direct query of the option set: only blue should be legal.
        let options = crate::game::effects::mana::exiled_color_options(
            &state,
            LinkedExileScope::ThisObject,
            pit,
        );
        assert_eq!(options, vec![ManaType::Blue]);
    }

    #[test]
    fn pit_of_offerings_color_override_picks_chosen_color() {
        // Two colored exiles → two legal mana types. With a `color_override`,
        // the ability produces exactly that color (mirrors AnyOneColor).
        let mut state = GameState::new_two_player(42);
        let pit = create_object(
            &mut state,
            CardId(1000),
            PlayerId(0),
            "Pit of Offerings".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&pit)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        Arc::make_mut(&mut state.objects.get_mut(&pit).unwrap().abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::ChoiceAmongExiledColors {
                        source: LinkedExileScope::ThisObject,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );

        let white_card = create_object(
            &mut state,
            CardId(2001),
            PlayerId(0),
            "White Card".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&white_card).unwrap().color = vec![ManaColor::White];
        let blue_card = create_object(
            &mut state,
            CardId(2002),
            PlayerId(0),
            "Blue Card".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&blue_card).unwrap().color = vec![ManaColor::Blue];

        for exiled in [white_card, blue_card] {
            state.exile_links.push(ExileLink {
                exiled_id: exiled,
                source_id: pit,
                kind: ExileLinkKind::TrackedBySource,
                supplier: None,
            });
        }

        let def = state.objects.get(&pit).unwrap().abilities[0].clone();
        let mut events = Vec::new();
        resolve_mana_ability(
            &mut state,
            pit,
            PlayerId(0),
            &def,
            &mut events,
            Some(ProductionOverride::SingleColor(ManaType::Blue)),
        )
        .unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
        assert_eq!(state.players[0].mana_pool.total(), 1);
    }

    #[test]
    fn pit_of_offerings_etb_exile_populates_links_then_mana_ability_consumes_them() {
        // End-to-end: drive the ETB-style exile through the actual `change_zone`
        // resolver so `state.exile_links` is auto-populated by the engine
        // (mirrors how Pit of Offerings' "When this land enters, exile up to
        // three target cards from graveyards" trigger resolves), then activate
        // the colored mana ability and confirm it produces a color drawn from
        // the just-exiled cards.
        use crate::types::ability::{Effect as Ef, ResolvedAbility, TargetFilter, TargetRef};

        let mut state = GameState::new_two_player(42);
        let pit = create_object(
            &mut state,
            CardId(1000),
            PlayerId(0),
            "Pit of Offerings".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&pit)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        Arc::make_mut(&mut state.objects.get_mut(&pit).unwrap().abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Ef::Mana {
                    produced: ManaProduction::ChoiceAmongExiledColors {
                        source: LinkedExileScope::ThisObject,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap),
        );

        // Place a single colored creature card in the graveyard for Pit's ETB
        // trigger to exile via `ChangeZone`.
        let lions = create_object(
            &mut state,
            CardId(2001),
            PlayerId(0),
            "Savannah Lions".to_string(),
            Zone::Graveyard,
        );
        state.objects.get_mut(&lions).unwrap().color = vec![ManaColor::White];

        // Resolve Pit's ETB exile through the real `change_zone` resolver. This
        // is the same path the trigger system uses; a successful Exile move
        // should automatically push an `ExileLink::TrackedBySource` into
        // `state.exile_links` (see `change_zone::execute_zone_move`).
        let etb = ResolvedAbility::new(
            Ef::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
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
            vec![TargetRef::Object(lions)],
            pit,
            PlayerId(0),
        );
        let mut events = Vec::new();
        crate::game::effects::change_zone::resolve(&mut state, &etb, &mut events).unwrap();

        // Sanity: the ETB resolver populated the link.
        assert!(
            state
                .exile_links
                .iter()
                .any(|link| link.source_id == pit && link.exiled_id == lions),
            "ETB-style exile must populate state.exile_links via the standard \
             change_zone resolver (CR 610.3)"
        );

        // Now activate the colored mana ability. With one white-colored exiled
        // card, the only legal mana type is `{W}`.
        let mana_def = state.objects.get(&pit).unwrap().abilities[0].clone();
        let mut mana_events = Vec::new();
        resolve_mana_ability(
            &mut state,
            pit,
            PlayerId(0),
            &mana_def,
            &mut mana_events,
            None,
        )
        .unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::White), 1);
    }

    #[test]
    fn pit_of_offerings_blink_clears_exile_links() {
        // CR 400.7: A blink (LTB then re-ETB) creates a new object that inherits
        // no linkage — the re-entered Pit's mana ability must not read the old
        // incarnation's exiled cards.
        //
        // CR 607.2a: `TrackedBySource` links now SURVIVE the leg into exile (a
        // self-exiled source stays the linked-ability referent for its pile —
        // Mechtitan Core); the blink reset happens on RE-ENTRY, not on the exit.
        // While Pit sits in exile the preserved link is inert (its "{T}: add mana
        // among cards exiled with ~" ability can only be activated on the
        // battlefield), so this staged blink still ends with no stale linkage.
        let mut state = GameState::new_two_player(42);
        let (pit, _exiled) = pit_of_offerings_with_exiled_card(
            &mut state,
            PlayerId(0),
            "Llanowar Elves",
            vec![ManaColor::Green],
        );

        assert_eq!(state.exile_links.len(), 1, "precondition: link was created");

        // LTB into exile: the link is preserved (CR 607.2a durability), not yet cleared.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, pit, Zone::Exile, &mut events);
        assert!(
            state.exile_links.iter().any(|link| link.source_id == pit),
            "an exit into exile preserves the TrackedBySource link (CR 607.2a)"
        );

        // Re-ETB (the blink completes): the new object sheds the stale linkage.
        crate::game::zones::move_to_zone(&mut state, pit, Zone::Battlefield, &mut events);
        assert!(
            state.exile_links.iter().all(|link| link.source_id != pit),
            "TrackedBySource exile links must be cleared when the source re-enters \
             the battlefield as a new object (CR 400.7)"
        );
    }

    #[test]
    fn color_override_produces_specified_color() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Any Color Source".to_string(),
            Zone::Battlefield,
        );

        let def = make_mana_ability(ManaProduction::AnyOneColor {
            count: QuantityExpr::Fixed { value: 1 },
            color_options: vec![ManaColor::White, ManaColor::Blue, ManaColor::Black],
            contribution: ManaContribution::Base,
        });
        let mut events = Vec::new();
        // Override to produce Black specifically
        resolve_mana_ability(
            &mut state,
            obj_id,
            PlayerId(0),
            &def,
            &mut events,
            Some(ProductionOverride::SingleColor(ManaType::Black)),
        )
        .unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 1);
        assert_eq!(state.players[0].mana_pool.total(), 1);
    }

    // ─────────────────────────────────────────────────────────────
    // is_triggered_mana_ability — CR 605.1b classifier edge cases.
    // ─────────────────────────────────────────────────────────────

    fn mana_producing_resolved() -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Green],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        )
    }

    fn draw_resolved() -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        )
    }

    fn tapped_for_mana_event() -> GameEvent {
        GameEvent::TappedForMana {
            player_id: PlayerId(0),
            source_id: ObjectId(1),
            produced: vec![ManaType::Green],
            tap_state: crate::types::events::ManaTapState::FromTap,
        }
    }

    #[test]
    fn classifier_accepts_head_effect_mana_on_tapped_for_mana() {
        let ability = mana_producing_resolved();
        assert!(is_triggered_mana_ability(
            &ability,
            Some(&tapped_for_mana_event())
        ));
    }

    #[test]
    fn classifier_rejects_non_tapped_for_mana_event() {
        // CR 605.1b criterion (b) + CR 106.12a: only a `TappedForMana` event
        // (a `{T}`-cost mana ability resolving) qualifies. An unrelated event
        // (e.g. `AbilityActivated`) must not route through the inline resolver.
        let ability = mana_producing_resolved();
        let ev = GameEvent::AbilityActivated {
            player_id: PlayerId(0),
            source_id: ObjectId(1),
            kind: crate::types::events::ActivatedAbilityKind::Normal,
            departed_source_lki: None,
            trigger_state: crate::types::events::ActivationTriggerState::Pending,
            stack_entry: None,
            activation_cost: crate::types::events::BoundActivationCost::Unknown,
            loyalty_counters_removed: None,
        };
        assert!(!is_triggered_mana_ability(&ability, Some(&ev)));
    }

    #[test]
    fn classifier_accepts_all_mana_chain() {
        // CR 605.1b criterion (c): a chain with head + sub both producing
        // mana (e.g., "add G, then add G") could add mana.
        let mut head = mana_producing_resolved();
        head.sub_ability = Some(Box::new(mana_producing_resolved()));
        assert!(is_triggered_mana_ability(
            &head,
            Some(&tapped_for_mana_event())
        ));
    }

    #[test]
    fn classifier_accepts_mixed_mana_plus_non_mana_chain() {
        // CR 605.1 + CR 605.1b criterion (c): a chain with mana at the head
        // and a non-mana sub (e.g., draw a card) could add mana, so it is a
        // mana ability regardless of its other effects and resolves inline
        // (Overabundance's damage, Winter's Night's "doesn't untap").
        let mut head = mana_producing_resolved();
        head.sub_ability = Some(Box::new(draw_resolved()));
        assert!(is_triggered_mana_ability(
            &head,
            Some(&tapped_for_mana_event())
        ));
    }

    #[test]
    fn classifier_rejects_chain_without_any_mana_effect() {
        let mut head = draw_resolved();
        head.sub_ability = Some(Box::new(draw_resolved()));
        assert!(!is_triggered_mana_ability(
            &head,
            Some(&tapped_for_mana_event())
        ));
    }

    #[test]
    fn classifier_rejects_sub_ability_with_multi_target() {
        // CR 605.1b criterion (a) + CR 115.6: any link declaring targets
        // anywhere in the chain disqualifies inline resolution.
        let mut sub = mana_producing_resolved();
        sub.multi_target = Some(MultiTargetSpec::fixed(1, 1));
        let mut head = mana_producing_resolved();
        head.sub_ability = Some(Box::new(sub));
        assert!(!is_triggered_mana_ability(
            &head,
            Some(&tapped_for_mana_event())
        ));
    }

    #[test]
    fn classifier_rejects_sub_ability_with_resolved_targets() {
        // Symmetric to multi_target: a non-empty `targets` vec (as produced
        // by auto_select_targets_for_ability at trigger time) on any link
        // also disqualifies. Covers the `|| multi_target.is_some()` branch
        // separately from the `!targets.is_empty()` branch.
        let mut sub = mana_producing_resolved();
        sub.targets = vec![crate::types::ability::TargetRef::Object(ObjectId(99))];
        let mut head = mana_producing_resolved();
        head.sub_ability = Some(Box::new(sub));
        assert!(!is_triggered_mana_ability(
            &head,
            Some(&tapped_for_mana_event())
        ));
    }

    #[test]
    fn classifier_walks_else_ability_for_criterion_c() {
        // CR 608.2c: `else_ability` is the "Otherwise" branch of a
        // conditional ability. A mana head with a non-mana `else_ability`
        // (e.g. "if X, add G; otherwise draw a card") could add mana
        // (CR 605.1b), so it is a mana ability.
        let mut head = mana_producing_resolved();
        head.else_ability = Some(Box::new(draw_resolved()));
        assert!(is_triggered_mana_ability(
            &head,
            Some(&tapped_for_mana_event())
        ));
    }

    #[test]
    fn classifier_accepts_mana_only_in_else_branch() {
        // CR 605.1b criterion (c) + CR 608.2c: a draw head whose "Otherwise"
        // branch adds mana could add mana when it resolves.
        let mut head = draw_resolved();
        head.else_ability = Some(Box::new(mana_producing_resolved()));
        assert!(is_triggered_mana_ability(
            &head,
            Some(&tapped_for_mana_event())
        ));
    }

    #[test]
    fn classifier_walks_else_ability_for_criterion_a() {
        // Mirror for criterion (a): a targeted `else_ability` branch
        // disqualifies even when the main chain is target-free.
        let mut else_branch = mana_producing_resolved();
        else_branch.targets = vec![crate::types::ability::TargetRef::Object(ObjectId(7))];
        let mut head = mana_producing_resolved();
        head.else_ability = Some(Box::new(else_branch));
        assert!(!is_triggered_mana_ability(
            &head,
            Some(&tapped_for_mana_event())
        ));
    }

    #[test]
    fn inline_triggered_mana_ability_resolves_trigger_event_mana_type() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::Mana {
                produced: ManaProduction::TriggerEventManaType,
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
            vec![],
            ObjectId(77),
            PlayerId(0),
        );
        let event = GameEvent::TappedForMana {
            player_id: PlayerId(0),
            source_id: ObjectId(1),
            produced: vec![ManaType::Red],
            tap_state: crate::types::events::ManaTapState::FromTap,
        };
        let mut events = Vec::new();

        resolve_triggered_mana_ability_inline(
            &mut state,
            &ability,
            Some(&event),
            &mut events,
            None,
        );

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
        assert_eq!(state.players[0].mana_pool.total(), 1);
        assert!(state.current_trigger_event.is_none());
    }

    #[test]
    fn taps_for_mana_trigger_adds_trigger_event_mana_to_triggering_player() {
        let mut state = GameState::new_two_player(42);
        let land = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Mountain".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);

        let mana_flare = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Mana Flare".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&mana_flare)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(TriggerMode::TapsForMana)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::Mana {
                            produced: ManaProduction::TriggerEventManaType,
                            restrictions: vec![],
                            grants: vec![],
                            expiry: None,
                            target: None,
                        },
                    ))
                    .valid_card(TargetFilter::Typed(TypedFilter::land())),
            );

        crate::game::triggers::process_triggers(
            &mut state,
            &[GameEvent::TappedForMana {
                player_id: PlayerId(1),
                source_id: land,
                produced: vec![ManaType::Red],
                tap_state: crate::types::events::ManaTapState::FromTap,
            }],
        );

        assert_eq!(state.players[0].mana_pool.total(), 0);
        assert_eq!(state.players[1].mana_pool.count_color(ManaType::Red), 1);
    }

    /// CR 106.4 + CR 109.5 + CR 608.2d: an UNSCOPED echo production (subjectless
    /// body, no actor scoping — `target: None`) observing another player's
    /// multi-type tap directs both the choice and the deposit to the TAPPER,
    /// never the source controller. Mirrors the single-type sibling above into
    /// the choosing shape: P0's source observes P1 tapping a {G}{U} land, P1
    /// (not P0) is prompted, and answering Green lands exactly one Green in
    /// P1's pool with P0 untouched. Reverting the prompt origin to the
    /// controller default fails the prompt-player assert; reverting the
    /// completion recipient fails the pool asserts.
    #[test]
    fn unscoped_echo_multitype_tap_prompts_and_pays_tapper() {
        let mut state = GameState::new_two_player(42);
        let land = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Dual".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let echo_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Unscoped Echo".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&echo_source)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(TriggerMode::TapsForMana)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::Mana {
                            produced: ManaProduction::TriggerEventManaType,
                            restrictions: vec![],
                            grants: vec![],
                            expiry: None,
                            target: None,
                        },
                    ))
                    .valid_card(TargetFilter::Typed(TypedFilter::land())),
            );

        crate::game::triggers::process_triggers(
            &mut state,
            &[GameEvent::TappedForMana {
                player_id: PlayerId(1),
                source_id: land,
                produced: vec![ManaType::Green, ManaType::Blue],
                tap_state: crate::types::events::ManaTapState::FromTap,
            }],
        );

        // The choice must go to the tapper P1 with both produced options —
        // never to the source controller P0.
        let pending_effect = match &state.waiting_for {
            WaitingFor::ChooseManaColor {
                player,
                choice: ManaChoicePrompt::SingleColor { options },
                context: ManaChoiceContext::ResolvingEffect(pending_effect),
            } => {
                assert_eq!(
                    *player,
                    PlayerId(1),
                    "unscoped echo choice belongs to tapper P1, not controller P0"
                );
                assert_eq!(options.len(), 2);
                assert!(options.contains(&ManaType::Green) && options.contains(&ManaType::Blue));
                (**pending_effect).clone()
            }
            other => panic!("expected a SingleColor echo choice for P1, got {other:?}"),
        };
        crate::game::effects::mana::handle_choose_mana_effect(
            &mut state,
            &pending_effect,
            PlayerId(1),
            &ManaChoicePrompt::SingleColor {
                options: vec![ManaType::Green, ManaType::Blue],
            },
            ManaChoice::SingleColor(ManaType::Green),
            &mut vec![],
        )
        .unwrap();
        assert_eq!(
            state.players[1].mana_pool.count_color(ManaType::Green),
            1,
            "exactly the chosen bonus Green lands in the tapper's pool"
        );
        assert_eq!(
            state.players[1].mana_pool.count_color(ManaType::Blue),
            0,
            "the unchosen type is not deposited"
        );
        assert_eq!(state.players[0].mana_pool.total(), 0, "P0 gains nothing");
    }

    /// Same unscoped contract across suspension: when the firing event is gone
    /// by completion time, the latched prompt player — not the controller
    /// default — receives the deposit. Reverting the backstop misroutes the
    /// bonus to P0.
    #[test]
    fn unscoped_echo_completion_without_live_event_uses_prompt_player() {
        let mut state = GameState::new_two_player(42);
        let land = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Dual".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let echo_source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Unscoped Echo".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&echo_source)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(TriggerMode::TapsForMana)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::Mana {
                            produced: ManaProduction::TriggerEventManaType,
                            restrictions: vec![],
                            grants: vec![],
                            expiry: None,
                            target: None,
                        },
                    ))
                    .valid_card(TargetFilter::Typed(TypedFilter::land())),
            );

        crate::game::triggers::process_triggers(
            &mut state,
            &[GameEvent::TappedForMana {
                player_id: PlayerId(1),
                source_id: land,
                produced: vec![ManaType::Green, ManaType::Blue],
                tap_state: crate::types::events::ManaTapState::FromTap,
            }],
        );
        let pending_effect = match &state.waiting_for {
            WaitingFor::ChooseManaColor {
                player,
                context: ManaChoiceContext::ResolvingEffect(pending_effect),
                ..
            } => {
                assert_eq!(*player, PlayerId(1));
                (**pending_effect).clone()
            }
            other => panic!("expected a SingleColor echo choice for P1, got {other:?}"),
        };
        // The firing event is cleared while the choice is pending (ordinary
        // stack resolution clears trigger-event context); the latched prompt
        // player must still receive the deposit.
        state.current_trigger_event = None;
        crate::game::effects::mana::handle_choose_mana_effect(
            &mut state,
            &pending_effect,
            PlayerId(1),
            &ManaChoicePrompt::SingleColor {
                options: vec![ManaType::Green, ManaType::Blue],
            },
            ManaChoice::SingleColor(ManaType::Blue),
            &mut vec![],
        )
        .unwrap();
        assert_eq!(
            state.players[1].mana_pool.count_color(ManaType::Blue),
            1,
            "latched prompt player P1 receives the bonus without a live event"
        );
        assert_eq!(state.players[0].mana_pool.total(), 0, "P0 gains nothing");
    }

    #[test]
    fn taps_for_mana_cant_untap_trigger_binds_triggering_land() {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(1);
        let land = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
            obj.tapped = true;
        }

        let vorinclex = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Vorinclex, Voice of Hunger".to_string(),
            Zone::Battlefield,
        );
        let duration = Duration::UntilNextStepOf {
            step: Phase::Untap,
            player: PlayerScope::Controller,
        };
        state
            .objects
            .get_mut(&vorinclex)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(TriggerMode::TapsForMana)
                    .execute(
                        AbilityDefinition::new(
                            AbilityKind::Database,
                            Effect::GenericEffect {
                                static_abilities: vec![StaticDefinition::new(
                                    StaticMode::CantUntap,
                                )
                                .affected(TargetFilter::ParentTarget)
                                .modifications(vec![ContinuousModification::AddStaticMode {
                                    mode: StaticMode::CantUntap,
                                }])],
                                duration: Some(duration.clone()),
                                target: Some(TargetFilter::TriggeringSource),
                                end_cost: None,
                            },
                        )
                        .duration(duration),
                    )
                    .valid_card(TargetFilter::Typed(
                        TypedFilter::land().controller(ControllerRef::Opponent),
                    )),
            );

        crate::game::triggers::process_triggers(
            &mut state,
            &[GameEvent::TappedForMana {
                player_id: PlayerId(1),
                source_id: land,
                produced: vec![ManaType::Green],
                tap_state: crate::types::events::ManaTapState::FromTap,
            }],
        );
        assert_eq!(state.stack.len(), 1);

        let mut events = Vec::new();
        crate::game::stack::resolve_top(&mut state, &mut events);
        assert!(state.transient_continuous_effects.iter().any(|effect| {
            effect.affected == (TargetFilter::SpecificObject { id: land })
                && effect
                    .modifications
                    .contains(&ContinuousModification::AddStaticMode {
                        mode: StaticMode::CantUntap,
                    })
        }));

        crate::game::turns::execute_untap(&mut state, &mut events);
        assert!(state.objects[&land].tapped);
        assert!(state.transient_continuous_effects.is_empty());
    }

    #[test]
    fn activate_any_one_color_pauses_for_choice() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Spider Manifestation".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&source).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        obj.entered_battlefield_turn = Some(1);
        let ability = make_mana_ability(ManaProduction::AnyOneColor {
            count: QuantityExpr::Fixed { value: 1 },
            color_options: vec![ManaColor::Red, ManaColor::Green],
            contribution: ManaContribution::Base,
        });
        Arc::make_mut(&mut obj.abilities).push(ability.clone());
        state.turn_number = 3;

        let mut events = Vec::new();
        let result = activate_mana_ability(
            &mut state,
            source,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        match &result {
            WaitingFor::ChooseManaColor {
                player,
                choice: ManaChoicePrompt::SingleColor { options },
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(options, &[ManaType::Red, ManaType::Green]);
            }
            _ => panic!("expected ChooseManaColor::SingleColor, got {:?}", result),
        }
    }

    #[test]
    fn handle_choose_mana_color_produces_chosen_color() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Spider Manifestation".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&source).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        let ability = make_mana_ability(ManaProduction::AnyOneColor {
            count: QuantityExpr::Fixed { value: 1 },
            color_options: vec![ManaColor::Red, ManaColor::Green],
            contribution: ManaContribution::Base,
        });
        Arc::make_mut(&mut obj.abilities).push(ability);

        let pending = PendingManaAbility {
            player: PlayerId(0),
            source_id: source,
            ability_index: Some(0),
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: None,
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        };
        let prompt = ManaChoicePrompt::SingleColor {
            options: vec![ManaType::Red, ManaType::Green],
        };
        let mut events = Vec::new();

        let result = handle_choose_mana_color(
            &mut state,
            &pending,
            &prompt,
            ManaChoice::SingleColor(ManaType::Green),
            &mut events,
        )
        .unwrap();

        assert!(
            matches!(result, WaitingFor::Priority { .. }),
            "should resume to Priority"
        );
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Green),
            1,
            "should have 1 green mana"
        );
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Red),
            0,
            "should have 0 red mana"
        );
    }

    // --- Foraging Wickermaw: "Add one mana of any color. This creature becomes
    // that color until end of turn." (parser arm + mana-producer color record) ---

    /// Parse Foraging Wickermaw's verbatim activated line into its single mana
    /// ability. The `{1}` cost, `AnyOneColor` head, `becomes that color` sub-chain
    /// (now `AddChosenColor`), UEOT duration, and once-each-turn restriction all
    /// come from the real parser pipeline.
    fn foraging_wickermaw_mana_ability() -> AbilityDefinition {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "{1}: Add one mana of any color. This creature becomes that color until end of turn. Activate only once each turn.",
            "Foraging Wickermaw",
            &[],
            &["Creature".to_string()],
            &[],
        );
        assert_eq!(
            parsed.abilities.len(),
            1,
            "expected exactly one activated mana ability"
        );
        parsed.abilities.into_iter().next().unwrap()
    }

    fn foraging_wickermaw_setup() -> (GameState, ObjectId) {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Foraging Wickermaw".to_string(),
            Zone::Battlefield,
        );
        let ability = foraging_wickermaw_mana_ability();
        let obj = state.objects.get_mut(&source).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        Arc::make_mut(&mut obj.abilities).push(ability);
        (state, source)
    }

    fn wubrg_single_color_prompt() -> ManaChoicePrompt {
        ManaChoicePrompt::SingleColor {
            options: vec![
                ManaType::White,
                ManaType::Blue,
                ManaType::Black,
                ManaType::Red,
                ManaType::Green,
            ],
        }
    }

    fn pending_for(source: ObjectId) -> PendingManaAbility {
        PendingManaAbility {
            player: PlayerId(0),
            source_id: source,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            ability_index: Some(0),
            rules_execution_node: None,
            color_override: None,
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        }
    }

    /// Drive the real color-choice completion handler (the entry point the engine
    /// dispatches a `ChooseManaColor` answer to), then recompute layers.
    fn activate_and_choose(state: &mut GameState, source: ObjectId, color: ManaType) {
        let pending = pending_for(source);
        let mut events = Vec::new();
        handle_choose_mana_color(
            state,
            &pending,
            &wubrg_single_color_prompt(),
            ManaChoice::SingleColor(color),
            &mut events,
        )
        .unwrap();
        crate::game::layers::mark_layers_full(state);
        crate::game::layers::flush_layers(state);
    }

    /// The load-bearing discriminating test: the creature's color is a FUNCTION of
    /// the mana choice (Red -> Red, Blue -> Blue), impossible to pass with any
    /// baked/first-color constant. Reverting EITHER half fails:
    ///  - parser arm removed -> become stays `Effect::Unimplemented` -> no color change;
    ///  - mana-producer record removed -> `AddChosenColor` reads `chosen_color()==None`.
    #[test]
    fn foraging_wickermaw_becomes_the_produced_color() {
        for (chosen, expected) in [
            (ManaType::Red, ManaColor::Red),
            (ManaType::Blue, ManaColor::Blue),
        ] {
            let (mut state, source) = foraging_wickermaw_setup();
            activate_and_choose(&mut state, source, chosen);
            assert_eq!(
                state.objects[&source].color,
                vec![expected],
                "creature must become the color of the mana it produced ({chosen:?})"
            );
            assert_eq!(
                state.players[0].mana_pool.count_color(chosen),
                1,
                "the produced mana also lands in the pool"
            );
        }
    }

    /// CR 400.7: `chosen_attributes` persist on the permanent across turns (cleared
    /// only on zone change). A later activation must OVERWRITE the stored `Color`,
    /// not accumulate — `chosen_color()` is first-match. Reverting the retain-drop
    /// to a plain push leaves `[Color(Red), Color(Green)]` and reads stale Red.
    #[test]
    fn foraging_wickermaw_reactivation_replaces_color_not_accumulates() {
        let (mut state, source) = foraging_wickermaw_setup();

        // Turn N: choose Red.
        activate_and_choose(&mut state, source, ManaType::Red);
        assert_eq!(state.objects[&source].color, vec![ManaColor::Red]);

        // Cross the turn boundary: the turn-N UEOT color effect expires, but the
        // stored `ChosenAttribute::Color(Red)` persists on the permanent (CR 400.7).
        crate::game::layers::prune_end_of_turn_effects(&mut state);
        state.turn_number += 1;
        crate::game::layers::mark_layers_full(&mut state);
        crate::game::layers::flush_layers(&mut state);

        // Turn N+1: choose Green.
        activate_and_choose(&mut state, source, ManaType::Green);

        assert_eq!(
            state.objects[&source].color,
            vec![ManaColor::Green],
            "re-activation replaces the stored color (not stale Red, not [Red, Green])"
        );
        let color_attrs = state.objects[&source]
            .chosen_attributes
            .iter()
            .filter(|a| matches!(a, ChosenAttribute::Color(_)))
            .count();
        assert_eq!(
            color_attrs, 1,
            "exactly one stored Color attribute after re-activation"
        );
    }

    /// Gate airtightness: a bare `Add one mana of any color` ability with NO
    /// `becomes that color` clause must NOT record `ChosenAttribute::Color` — zero
    /// blast radius for basics / City of Brass / painlands / filter lands.
    /// Reverting the gate (unconditional write) makes this producer gain a spurious
    /// `Color` attribute. The pool assertion is a positive reach-guard proving the
    /// write site was reached and merely gated, not skipped upstream.
    #[test]
    fn plain_any_color_producer_records_no_chosen_color() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "City of Brass".to_string(),
            Zone::Battlefield,
        );
        let ability = make_mana_ability(ManaProduction::AnyOneColor {
            count: QuantityExpr::Fixed { value: 1 },
            color_options: ManaColor::ALL.to_vec(),
            contribution: ManaContribution::Base,
        });
        Arc::make_mut(&mut state.objects.get_mut(&source).unwrap().abilities).push(ability);

        let pending = pending_for(source);
        let mut events = Vec::new();
        handle_choose_mana_color(
            &mut state,
            &pending,
            &wubrg_single_color_prompt(),
            ManaChoice::SingleColor(ManaType::Red),
            &mut events,
        )
        .unwrap();

        assert!(
            state.objects[&source]
                .chosen_attributes
                .iter()
                .all(|a| !matches!(a, ChosenAttribute::Color(_))),
            "a plain any-color producer must not record a chosen color (gate must suppress the write)"
        );
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Red),
            1,
            "reach-guard: the ability really did produce mana"
        );
    }

    /// Parser-shape (reach-guard): the verbatim become clause lowers to a
    /// `GenericEffect` carrying `AddChosenColor` with UEOT duration, and NOTHING in
    /// the chain is `Effect::Unimplemented` (proving it parsed past the old
    /// fallthrough, not vacuously).
    #[test]
    fn foraging_wickermaw_become_clause_parses_to_add_chosen_color() {
        let ability = foraging_wickermaw_mana_ability();
        assert!(
            matches!(&*ability.effect, Effect::Mana { .. }),
            "head is the mana production"
        );
        let sub = ability
            .sub_ability
            .as_ref()
            .expect("become sub-ability present");
        match &*sub.effect {
            Effect::GenericEffect {
                static_abilities,
                duration,
                ..
            } => {
                assert!(
                    static_abilities.iter().any(|s| s
                        .modifications
                        .iter()
                        .any(|m| matches!(m, ContinuousModification::AddChosenColor { .. }))),
                    "become clause maps to AddChosenColor"
                );
                assert!(
                    *duration == Some(Duration::UntilEndOfTurn)
                        || sub.duration == Some(Duration::UntilEndOfTurn),
                    "color change lasts until end of turn"
                );
            }
            other => panic!("expected GenericEffect, got {other:?}"),
        }
        assert!(
            !matches!(&*sub.effect, Effect::Unimplemented { .. }),
            "become did not fall through to Unimplemented"
        );
        assert!(!matches!(&*ability.effect, Effect::Unimplemented { .. }));
    }

    #[test]
    fn handle_choose_mana_color_resolves_pain_land_damage_for_each_color() {
        for chosen in [ManaType::Green, ManaType::White] {
            let mut state = GameState::new_two_player(42);
            let source = create_object(
                &mut state,
                CardId(77),
                PlayerId(0),
                "Brushland".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
            Arc::make_mut(&mut obj.abilities).push(brushland_colored_ability());

            let pending = PendingManaAbility {
                player: PlayerId(0),
                source_id: source,
                ability_index: Some(0),
                rules_execution_node: None,
                ability_snapshot: None,
                granted_activation_payment: None,
                announced_source_incarnation: None,
                announced_usage_key: None,
                color_override: None,
                resume: ManaAbilityResume::Priority,
                cost_move_resume: None,
                selected_taps_for_mana: Vec::new(),
                chosen_tappers: None,
                chosen_discards: Vec::new(),
                chosen_mana_payment: None,
                payment_mode: CastPaymentMode::Auto,
                pinned_pool_units: Vec::new(),
                chosen_counter_counts: Vec::new(),
                chosen_x: None,
                collected_evidence: Vec::new(),
                chosen_exiled: Vec::new(),
                chosen_sacrificed_battlefield: Vec::new(),
                cost_paid_object: None,
                cost_removed_counters: None,
                batch_siblings: Vec::new(),
            };
            let prompt = ManaChoicePrompt::SingleColor {
                options: vec![ManaType::Green, ManaType::White],
            };
            let mut events = Vec::new();

            let result = handle_choose_mana_color(
                &mut state,
                &pending,
                &prompt,
                ManaChoice::SingleColor(chosen),
                &mut events,
            )
            .unwrap();

            assert!(matches!(result, WaitingFor::Priority { .. }));
            assert_eq!(state.players[0].mana_pool.count_color(chosen), 1);
            assert_eq!(state.players[0].life, 19);
        }
    }

    #[test]
    fn color_override_bypasses_choice() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Spider Manifestation".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&source).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        obj.entered_battlefield_turn = Some(1);
        let ability = make_mana_ability(ManaProduction::AnyOneColor {
            count: QuantityExpr::Fixed { value: 1 },
            color_options: vec![ManaColor::Red, ManaColor::Green],
            contribution: ManaContribution::Base,
        });
        Arc::make_mut(&mut obj.abilities).push(ability.clone());
        state.turn_number = 3;

        let mut events = Vec::new();
        let result = activate_mana_ability(
            &mut state,
            source,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            Some(ProductionOverride::SingleColor(ManaType::Green)),
        )
        .unwrap();

        assert!(
            matches!(result, WaitingFor::Priority { .. }),
            "auto-tap with color_override should resolve immediately"
        );
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
    }

    #[test]
    fn color_override_pain_land_still_deals_damage() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(78),
            PlayerId(0),
            "Brushland".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&source).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        let ability = brushland_colored_ability();
        Arc::make_mut(&mut obj.abilities).push(ability.clone());

        let mut events = Vec::new();
        let result = activate_mana_ability(
            &mut state,
            source,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            Some(ProductionOverride::SingleColor(ManaType::Green)),
        )
        .unwrap();

        assert!(matches!(result, WaitingFor::Priority { .. }));
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
        assert_eq!(state.players[0].life, 19);
    }

    // ─────────────────────────────────────────────────────────────
    // ChoiceAmongCombinations (filter lands — Shadowmoor/Eventide).
    // ─────────────────────────────────────────────────────────────

    fn sunken_ruins_colored_ability() -> AbilityDefinition {
        // CR 605.3b + CR 106.1a: `{U/B}, {T}: Add {U}{U}, {U}{B}, or {B}{B}`.
        // The real printed cost is composite: one hybrid `{U/B}` plus `{T}`.
        // Tests must use the real shape — truncating to `AbilityCost::Tap`
        // masks the Composite + Mana sub-cost bug path.
        use crate::types::mana::{ManaCost, ManaCostShard};
        AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::ChoiceAmongCombinations {
                    options: vec![
                        vec![ManaColor::Blue, ManaColor::Blue],
                        vec![ManaColor::Blue, ManaColor::Black],
                        vec![ManaColor::Black, ManaColor::Black],
                    ],
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::BlueBlack],
                        generic: 0,
                    },
                },
                AbilityCost::Tap,
            ],
        })
    }

    #[test]
    fn activate_filter_land_prompts_with_combination_options() {
        // CR 605.3b: Manual activation of a filter land (no override) must
        // surface a Combination prompt, not a SingleColor prompt.
        let mut state = GameState::new_two_player(42);
        let ruins = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Sunken Ruins".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&ruins).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        let ability = sunken_ruins_colored_ability();
        Arc::make_mut(&mut obj.abilities).push(ability.clone());
        // Seed the pool with one {U} so the `{U/B}` sub-cost has a single
        // unambiguous plan — this test focuses on the output Combination
        // prompt, not the input mana-payment prompt.
        seed_pool_with(&mut state, PlayerId(0), ManaType::Blue, 1);

        let mut events = Vec::new();
        let result = activate_mana_ability(
            &mut state,
            ruins,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        match &result {
            WaitingFor::ChooseManaColor {
                choice: ManaChoicePrompt::Combination { options },
                ..
            } => {
                assert_eq!(
                    options,
                    &vec![
                        vec![ManaType::Blue, ManaType::Blue],
                        vec![ManaType::Blue, ManaType::Black],
                        vec![ManaType::Black, ManaType::Black],
                    ]
                );
            }
            _ => panic!("expected ChooseManaColor::Combination, got {:?}", result),
        }
        // CR 605.3b: tap cost is paid before the prompt.
        assert!(state.objects.get(&ruins).unwrap().tapped);
        // CR 601.2h + CR 107.4e: {U/B} sub-cost was debited from the seeded pool — only
        // the two combination-produced units remain.
        assert_eq!(state.players[0].mana_pool.total(), 0);
    }

    #[test]
    fn handle_choose_combination_produces_exact_sequence() {
        // CR 605.3b: The chosen combination lands verbatim in the pool.
        let mut state = GameState::new_two_player(42);
        let ruins = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Sunken Ruins".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&ruins).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(sunken_ruins_colored_ability());

        let pending = PendingManaAbility {
            player: PlayerId(0),
            source_id: ruins,
            ability_index: Some(0),
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: None,
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        };
        let prompt = ManaChoicePrompt::Combination {
            options: vec![
                vec![ManaType::Blue, ManaType::Blue],
                vec![ManaType::Blue, ManaType::Black],
                vec![ManaType::Black, ManaType::Black],
            ],
        };
        let mut events = Vec::new();

        handle_choose_mana_color(
            &mut state,
            &pending,
            &prompt,
            ManaChoice::Combination(vec![ManaType::Blue, ManaType::Black]),
            &mut events,
        )
        .unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 1);
        assert_eq!(state.players[0].mana_pool.total(), 2);
    }

    #[test]
    fn combination_override_bypasses_choice_and_produces_exact_mana() {
        // Auto-tap path: override short-circuits the prompt and emits the
        // combination atomically.
        let mut state = GameState::new_two_player(42);
        let ruins = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Sunken Ruins".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&ruins).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        let ability = sunken_ruins_colored_ability();
        Arc::make_mut(&mut obj.abilities).push(ability.clone());
        // Seed one {B} so the {U/B} sub-cost is unambiguously payable; the
        // auto-tap path then short-circuits both mana-payment and
        // combination-choice prompts.
        seed_pool_with(&mut state, PlayerId(0), ManaType::Black, 1);

        let mut events = Vec::new();
        let result = activate_mana_ability(
            &mut state,
            ruins,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            Some(ProductionOverride::Combination(vec![
                ManaType::Blue,
                ManaType::Black,
            ])),
        )
        .unwrap();

        assert!(matches!(result, WaitingFor::Priority { .. }));
        // Pool starts with 1 {B}; {U/B} sub-cost debits that {B}; production
        // adds 1 {U} + 1 {B} per the override.
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 1);
    }

    #[test]
    fn handle_choose_rejects_mismatched_choice_shape() {
        // A SingleColor answer to a Combination prompt must error out.
        let mut state = GameState::new_two_player(42);
        let ruins = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Sunken Ruins".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&ruins).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(sunken_ruins_colored_ability());

        let pending = PendingManaAbility {
            player: PlayerId(0),
            source_id: ruins,
            ability_index: Some(0),
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: None,
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        };
        let prompt = ManaChoicePrompt::Combination {
            options: vec![
                vec![ManaType::Blue, ManaType::Blue],
                vec![ManaType::Blue, ManaType::Black],
                vec![ManaType::Black, ManaType::Black],
            ],
        };
        let mut events = Vec::new();
        let result = handle_choose_mana_color(
            &mut state,
            &pending,
            &prompt,
            ManaChoice::SingleColor(ManaType::Blue),
            &mut events,
        );
        assert!(result.is_err(), "mismatched shape must be rejected");
    }

    // ─────────────────────────────────────────────────────────────
    // Filter-land mana sub-cost regression tests.
    // CR 605.3a + CR 601.2h + CR 107.4e.
    // ─────────────────────────────────────────────────────────────

    fn setup_sunken_ruins(state: &mut GameState) -> (ObjectId, AbilityDefinition) {
        let ruins = create_object(
            state,
            CardId(500),
            PlayerId(0),
            "Sunken Ruins".to_string(),
            Zone::Battlefield,
        );
        let ability = sunken_ruins_colored_ability();
        let obj = state.objects.get_mut(&ruins).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(ability.clone());
        (ruins, ability)
    }

    #[test]
    fn filter_land_auto_pays_unambiguous_mana_sub_cost() {
        // CR 605.3a + CR 107.4e: Pool has only {U}; the single legal plan
        // auto-pays without surfacing `PayManaAbilityMana`. The flow then
        // lands on `ChooseManaColor` for the combination output.
        let mut state = GameState::new_two_player(42);
        let (ruins, ability) = setup_sunken_ruins(&mut state);
        seed_pool_with(&mut state, PlayerId(0), ManaType::Blue, 1);

        let mut events = Vec::new();
        let result = activate_mana_ability(
            &mut state,
            ruins,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        assert!(
            matches!(
                result,
                WaitingFor::ChooseManaColor {
                    choice: ManaChoicePrompt::Combination { .. },
                    ..
                }
            ),
            "expected ChooseManaColor after unambiguous mana-sub-cost auto-pay, got {:?}",
            result,
        );
        // Pool had 1 {U}; sub-cost debited it.
        assert_eq!(state.players[0].mana_pool.total(), 0);
        // Tap component also paid.
        assert!(state.objects.get(&ruins).unwrap().tapped);
    }

    #[test]
    fn filter_land_taps_another_source_when_matching_pool_mana_is_spell_only() {
        // CR 106.6 + CR 605.3a: Spell-only {U} already in the pool cannot pay
        // this mana ability's {U/B} activation cost. The engine must ignore it
        // during hybrid-plan discovery and retain the nested mana-ability path,
        // which taps the Island for an eligible {U}.
        let mut state = GameState::new_two_player(42);
        let (ruins, ability) = setup_sunken_ruins(&mut state);
        let island = create_object(
            &mut state,
            CardId(501),
            PlayerId(0),
            "Island".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&island).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Island".to_string());
        }
        seed_pool_with_restriction(
            &mut state,
            PlayerId(0),
            ManaType::Blue,
            ManaRestriction::OnlyForSpell,
        );

        assert!(can_activate_mana_ability_now(
            &state,
            PlayerId(0),
            ruins,
            0,
            &ability,
        ));

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            ruins,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        assert!(matches!(
            waiting,
            WaitingFor::ChooseManaColor {
                choice: ManaChoicePrompt::Combination { .. },
                ..
            }
        ));
        assert!(state.objects.get(&island).unwrap().tapped);
        assert!(state.objects.get(&ruins).unwrap().tapped);
        let pool = &state.players[0].mana_pool;
        assert_eq!(pool.total(), 1);
        assert_eq!(pool.unit_at(0).unwrap().color, ManaType::Blue);
        assert_eq!(
            pool.unit_at(0).unwrap().restrictions,
            vec![ManaRestriction::OnlyForSpell]
        );
    }

    #[test]
    fn filter_land_excludes_ineligible_hybrid_payment_option() {
        // CR 106.6: Of the apparent {U/B} assignments, spell-only {U} is not
        // legal for an activation while unrestricted {B} is. The engine must
        // auto-select the sole legal plan instead of publishing both options.
        let mut state = GameState::new_two_player(42);
        let (ruins, ability) = setup_sunken_ruins(&mut state);
        seed_pool_with_restriction(
            &mut state,
            PlayerId(0),
            ManaType::Blue,
            ManaRestriction::OnlyForSpell,
        );
        seed_pool_with(&mut state, PlayerId(0), ManaType::Black, 1);

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            ruins,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        assert!(matches!(
            waiting,
            WaitingFor::ChooseManaColor {
                choice: ManaChoicePrompt::Combination { .. },
                ..
            }
        ));
        let pool = &state.players[0].mana_pool;
        assert_eq!(pool.count_color(ManaType::Blue), 1);
        assert_eq!(pool.count_color(ManaType::Black), 0);
        assert_eq!(
            pool.unit_at(0).unwrap().restrictions,
            vec![ManaRestriction::OnlyForSpell]
        );
    }

    #[test]
    fn fixed_filter_land_activates_by_tapping_other_mana_source_for_sub_cost() {
        // CR 117.1d + CR 118.2 + CR 602.2b + CR 605.3a: A mana ability with a
        // mana activation cost may activate other mana abilities while paying
        // that cost. Skycloud Expanse class: "{1}, {T}: Add {W}{U}."
        let mut state = GameState::new_two_player(42);
        let forest = create_object(
            &mut state,
            CardId(501),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
        }
        let skycloud = create_object(
            &mut state,
            CardId(502),
            PlayerId(0),
            "Skycloud Expanse".to_string(),
            Zone::Battlefield,
        );
        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::White, ManaColor::Blue],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
                AbilityCost::Tap,
            ],
        });
        {
            let obj = state.objects.get_mut(&skycloud).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            Arc::make_mut(&mut obj.abilities).push(ability.clone());
        }

        assert!(can_activate_mana_ability_now(
            &state,
            PlayerId(0),
            skycloud,
            0,
            &ability,
        ));

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            skycloud,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        assert!(matches!(
            waiting,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        ));
        assert!(state.objects.get(&forest).unwrap().tapped);
        assert!(state.objects.get(&skycloud).unwrap().tapped);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 0);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::White), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
        assert_eq!(state.players[0].mana_pool.total(), 2);
    }

    #[test]
    fn filter_land_prompts_for_ambiguous_hybrid_mana_payment() {
        // CR 107.4e + CR 601.2h: Pool has one {U} and one {B}. Both color
        // assignments for the {U/B} hybrid are legal, so the engine pauses
        // at `PayManaAbilityMana` with both options.
        let mut state = GameState::new_two_player(42);
        let (ruins, ability) = setup_sunken_ruins(&mut state);
        seed_pool_with(&mut state, PlayerId(0), ManaType::Blue, 1);
        seed_pool_with(&mut state, PlayerId(0), ManaType::Black, 1);

        let mut events = Vec::new();
        let result = activate_mana_ability(
            &mut state,
            ruins,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        match &result {
            WaitingFor::PayManaAbilityMana { options, .. } => {
                let expected_u = vec![ManaType::Blue];
                let expected_b = vec![ManaType::Black];
                assert!(options.contains(&expected_u));
                assert!(options.contains(&expected_b));
                assert_eq!(options.len(), 2);
            }
            _ => panic!("expected PayManaAbilityMana, got {:?}", result),
        }
        // Tap MUST NOT have happened yet — cost payment is atomic: if the
        // prompt is still pending, no part of the cost has been paid.
        // (The Composite handler pays all sub-costs in order, after the
        // hybrid plan is resolved.)
        assert!(
            !state.objects.get(&ruins).unwrap().tapped,
            "source must not be tapped while mana payment is pending",
        );
    }

    #[test]
    fn filter_land_resume_with_blue_choice_produces_requested_combination() {
        // End-to-end: enter PayManaAbilityMana, pick {U}, then resume and
        // pick the {U}{U} combination. Pool debits {U} for cost, produces
        // {U}{U}.
        let mut state = GameState::new_two_player(42);
        let (ruins, ability) = setup_sunken_ruins(&mut state);
        seed_pool_with(&mut state, PlayerId(0), ManaType::Blue, 1);
        seed_pool_with(&mut state, PlayerId(0), ManaType::Black, 1);

        let mut events = Vec::new();
        let result = activate_mana_ability(
            &mut state,
            ruins,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        let (options, pending) = match result {
            WaitingFor::PayManaAbilityMana {
                options,
                pending_mana_ability,
                ..
            } => (options, pending_mana_ability),
            other => panic!("expected PayManaAbilityMana, got {:?}", other),
        };

        let pay_result = handle_pay_mana_ability_mana(
            &mut state,
            &options,
            &pending,
            &[ManaType::Blue],
            &mut events,
        )
        .unwrap();

        // Now at ChooseManaColor::Combination, and the {U} has been debited.
        assert!(
            matches!(
                pay_result,
                WaitingFor::ChooseManaColor {
                    choice: ManaChoicePrompt::Combination { .. },
                    ..
                }
            ),
            "expected ChooseManaColor after PayManaAbilityMana",
        );
        // {U} debited, {B} still in pool (only the hybrid shard consumed one mana).
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 0);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 1);
        assert!(state.objects.get(&ruins).unwrap().tapped);

        let combo_pending = match pay_result {
            WaitingFor::ChooseManaColor { context, .. } => expect_mana_ability_context(context),
            other => panic!("unexpected variant: {:?}", other),
        };
        let combo_prompt = ManaChoicePrompt::Combination {
            options: vec![
                vec![ManaType::Blue, ManaType::Blue],
                vec![ManaType::Blue, ManaType::Black],
                vec![ManaType::Black, ManaType::Black],
            ],
        };
        handle_choose_mana_color(
            &mut state,
            &combo_pending,
            &combo_prompt,
            ManaChoice::Combination(vec![ManaType::Blue, ManaType::Blue]),
            &mut events,
        )
        .unwrap();

        // Produced {U}{U}; plus the {B} still floating.
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 2);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 1);
    }

    #[test]
    fn filter_land_resume_with_black_choice_debits_black_from_pool() {
        let mut state = GameState::new_two_player(42);
        let (ruins, ability) = setup_sunken_ruins(&mut state);
        seed_pool_with(&mut state, PlayerId(0), ManaType::Blue, 1);
        seed_pool_with(&mut state, PlayerId(0), ManaType::Black, 1);

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            ruins,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        let (options, pending) = match waiting {
            WaitingFor::PayManaAbilityMana {
                options,
                pending_mana_ability,
                ..
            } => (options, pending_mana_ability),
            other => panic!("expected PayManaAbilityMana, got {:?}", other),
        };

        handle_pay_mana_ability_mana(
            &mut state,
            &options,
            &pending,
            &[ManaType::Black],
            &mut events,
        )
        .unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Blue), 1);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 0);
    }

    /// Pay Sunken Ruins' `{U/B}` sub-cost with floating black mana and report
    /// whether the pool spend forced a full layer re-evaluation.
    fn filter_land_pool_payment_dirties_layers(with_unspent_mana_static: bool) -> bool {
        let mut state = GameState::new_two_player(42);
        if with_unspent_mana_static {
            // Omnath class: "+1/+1 for each unspent green mana you have".
            let omnath_static = StaticDefinition::continuous().modifications(vec![
                ContinuousModification::AddDynamicPower {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::UnspentMana {
                            color: Some(ManaColor::Green),
                        },
                    },
                },
            ]);
            let omnath = create_object(
                &mut state,
                CardId(9_901),
                PlayerId(0),
                "Unspent Mana Static".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&omnath).unwrap();
            obj.static_definitions.push(omnath_static.clone());
            obj.base_static_definitions = Arc::new(vec![omnath_static]);
        }
        let (ruins, ability) = setup_sunken_ruins(&mut state);
        seed_pool_with(&mut state, PlayerId(0), ManaType::Blue, 1);
        seed_pool_with(&mut state, PlayerId(0), ManaType::Black, 1);

        let mut events = Vec::new();
        let WaitingFor::PayManaAbilityMana {
            options,
            pending_mana_ability,
            ..
        } = activate_mana_ability(
            &mut state,
            ruins,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap()
        else {
            panic!("ambiguous {{U/B}} payment must prompt");
        };
        crate::game::layers::flush_layers(&mut state);
        crate::game::perf_counters::reset();
        handle_pay_mana_ability_mana(
            &mut state,
            &options,
            &pending_mana_ability,
            &[ManaType::Black],
            &mut events,
        )
        .unwrap();
        crate::game::perf_counters::snapshot().layers_full_eval > 0
    }

    #[test]
    fn filter_land_pool_payment_dirties_layers_only_for_unspent_mana_effects() {
        // CR 106.4 + CR 613.1: Spending floating mana changes characteristics
        // only through effects that read unspent mana, so a full layer
        // re-evaluation is owed exactly when one is on the battlefield.
        assert!(filter_land_pool_payment_dirties_layers(true));
        assert!(!filter_land_pool_payment_dirties_layers(false));
    }

    #[test]
    fn filter_land_colored_ability_not_activatable_with_empty_pool() {
        // CR 605.3a + CR 601.2h: Payability gate — colored filter-land
        // ability must not surface as activatable when the pool has no
        // {U} or {B}.
        let mut state = GameState::new_two_player(42);
        let (ruins, ability) = setup_sunken_ruins(&mut state);
        // Pool intentionally empty of {U}/{B}; put one {G} so pool isn't totally empty.
        seed_pool_with(&mut state, PlayerId(0), ManaType::Green, 1);

        assert!(
            !can_activate_mana_ability_now(&state, PlayerId(0), ruins, 0, &ability),
            "filter-land colored ability must be un-activatable without the mana to pay {{U/B}}",
        );
    }

    #[test]
    fn filter_land_colored_ability_activatable_with_sufficient_pool() {
        let mut state = GameState::new_two_player(42);
        let (ruins, ability) = setup_sunken_ruins(&mut state);
        seed_pool_with(&mut state, PlayerId(0), ManaType::Black, 1);
        assert!(can_activate_mana_ability_now(
            &state,
            PlayerId(0),
            ruins,
            0,
            &ability,
        ));
    }

    #[test]
    fn chosen_color_devotion_mana_ability_uses_activation_choice_for_count() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let nykthos = create_object(
            &mut state,
            CardId(8100),
            player,
            "Nykthos, Shrine to Nyx".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&nykthos)
            .unwrap()
            .card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);

        let green_permanent = create_object(
            &mut state,
            CardId(8101),
            player,
            "Green Permanent".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&green_permanent).unwrap().mana_cost =
            crate::types::mana::ManaCost::Cost {
                shards: vec![ManaCostShard::Green, ManaCostShard::Green],
                generic: 0,
            };

        let ability = make_mana_ability(ManaProduction::ChosenColor {
            count: QuantityExpr::Ref {
                qty: QuantityRef::Devotion {
                    colors: DevotionColors::ChosenColor,
                },
            },
            contribution: ManaContribution::Base,
            fixed_alternative: None,
        });
        Arc::make_mut(&mut state.objects.get_mut(&nykthos).unwrap().abilities)
            .push(ability.clone());

        let prompt = mana_choice_prompt(&ability.effect, &state, nykthos, None, None)
            .expect("chosen-color mana should prompt for a color");
        assert!(matches!(prompt, ManaChoicePrompt::SingleColor { .. }));

        let mut events = Vec::new();
        resolve_mana_ability(
            &mut state,
            nykthos,
            player,
            &ability,
            &mut events,
            Some(ProductionOverride::SingleColor(ManaType::Green)),
        )
        .unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 2);
    }

    #[test]
    fn fixed_or_chosen_color_prompt_requires_positive_production() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(8110),
            PlayerId(0),
            "Fixed or Chosen Source".to_string(),
            Zone::Battlefield,
        );

        for (count, expected_prompt) in [(0, false), (1, true)] {
            let ability = ResolvedAbility::new(
                Effect::Mana {
                    produced: ManaProduction::ChosenColor {
                        count: QuantityExpr::Fixed { value: count },
                        contribution: ManaContribution::Base,
                        fixed_alternative: Some(ManaColor::Green),
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
                vec![],
                source,
                PlayerId(0),
            );

            assert_eq!(
                mana_choice_prompt(
                    &ability.effect,
                    &state,
                    source,
                    Some(&ability),
                    Some(&ability),
                )
                .is_some(),
                expected_prompt,
                "CR 106.5: fixed-or-chosen mana count {count} must {} a color prompt",
                if expected_prompt {
                    "reach"
                } else {
                    "not reach"
                },
            );
        }
    }

    /// Issue #460 + CR 106.12a: Vorinclex's `TapsForMana` trigger must fire
    /// **once per mana-ability resolution**, not once per mana unit. Activating
    /// Nykthos for 9 green (devotion = 9) plus a single Vorinclex fire = 10
    /// green total. Pre-fix the per-`ManaAdded` trigger scan fired Vorinclex 9
    /// times → 18. Drives the real action pipeline (ActivateAbility → pay {2}
    /// from pool → ChooseManaColor → Green).
    #[test]
    fn nykthos_with_vorinclex_produces_exactly_ten_green() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        state.turn_number = 2;
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };

        // Nykthos: {2}{T}, choose a color, add mana equal to devotion to it.
        let nykthos = create_object(
            &mut state,
            CardId(8200),
            player,
            "Nykthos, Shrine to Nyx".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&nykthos)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        let nykthos_ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::ChosenColor {
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::Devotion {
                            colors: DevotionColors::ChosenColor,
                        },
                    },
                    contribution: ManaContribution::Base,
                    fixed_alternative: None,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![],
                        generic: 2,
                    },
                },
                AbilityCost::Tap,
            ],
        });
        Arc::make_mut(&mut state.objects.get_mut(&nykthos).unwrap().abilities)
            .push(nykthos_ability);

        // Vorinclex: whenever a land you control is tapped for mana, add one
        // mana of any type that land produced. Two green pips ({G}{G}).
        let vorinclex = create_object(
            &mut state,
            CardId(8201),
            player,
            "Vorinclex, Voice of Hunger".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&vorinclex).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Green, ManaCostShard::Green],
                generic: 5,
            };
            obj.trigger_definitions.push(
                crate::types::ability::TriggerDefinition::new(TriggerMode::TapsForMana)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::Mana {
                            produced: ManaProduction::TriggerEventManaType,
                            restrictions: vec![],
                            grants: vec![],
                            expiry: None,
                            target: None,
                        },
                    ))
                    .valid_card(TargetFilter::Typed(
                        TypedFilter::land().controller(ControllerRef::You),
                    ))
                    .valid_target(TargetFilter::Controller),
            );
        }

        // Seven more single-green-pip permanents → devotion to green = 9.
        for i in 0..7 {
            let pip = create_object(
                &mut state,
                CardId(8300 + i),
                player,
                format!("Green Pip {i}"),
                Zone::Battlefield,
            );
            state.objects.get_mut(&pip).unwrap().mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            };
        }

        // Seed the pool with {2} so Nykthos's generic cost is paid without
        // tapping any other land (keeps the test focused on Nykthos's tap).
        seed_pool_with(&mut state, player, ManaType::Colorless, 2);

        let result = crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: nykthos,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("Nykthos's {2}{T} ability should activate");
        assert!(
            matches!(result.waiting_for, WaitingFor::ChooseManaColor { .. }),
            "expected ChooseManaColor, got {:?}",
            result.waiting_for
        );

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Green),
                count: 1,
            },
        )
        .expect("color choice should resolve");

        // 9 green from Nykthos (devotion) + 1 from a single Vorinclex fire = 10.
        // Pre-fix: Vorinclex fired once per `ManaAdded` (9×) → 18.
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Green),
            10,
            "Nykthos 9 + Vorinclex 1 = 10 green (NOT 18 from per-unit firing)"
        );
        assert_eq!(state.players[0].mana_pool.total(), 10);
    }

    /// Regression: a 1-mana `{T}` producer with Vorinclex out yields exactly
    /// 2 — proving the `TapsForMana` trigger fires exactly once per resolution.
    #[test]
    fn one_mana_producer_with_vorinclex_yields_exactly_two() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        state.turn_number = 2;
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };

        let forest = create_object(
            &mut state,
            CardId(8400),
            player,
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&forest)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        Arc::make_mut(&mut state.objects.get_mut(&forest).unwrap().abilities).push(
            make_mana_ability(ManaProduction::Fixed {
                colors: vec![ManaColor::Green],
                contribution: ManaContribution::Base,
            }),
        );

        let vorinclex = create_object(
            &mut state,
            CardId(8401),
            player,
            "Vorinclex, Voice of Hunger".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&vorinclex)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(TriggerMode::TapsForMana)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::Mana {
                            produced: ManaProduction::TriggerEventManaType,
                            restrictions: vec![],
                            grants: vec![],
                            expiry: None,
                            target: None,
                        },
                    ))
                    .valid_card(TargetFilter::Typed(
                        TypedFilter::land().controller(ControllerRef::You),
                    ))
                    .valid_target(TargetFilter::Controller),
            );

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: forest,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("Forest's {T} ability should activate");

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Green),
            2,
            "1 base + 1 Vorinclex = 2 (single fire on a 1-mana producer)"
        );
    }

    /// Issue #465 — true pipeline regression for the `valid_card` controller
    /// scope on "Whenever you tap a land for mana" triggers. Drives `apply` /
    /// `apply_as_current` (`ActivateAbility` → mana resolution → trigger
    /// matching), not hand-built state.
    ///
    /// CR 603.2 + CR 106.12a: the trigger event must match a land *you* tapped,
    /// so the source filter (`valid_card`) carries `ControllerRef::You`.
    ///
    /// This test deliberately leaves `valid_target = None` so `valid_card` is
    /// the *sole* gate — isolating the issue #465 fix. (The real card also
    /// parses `valid_target = Controller`; that field independently gates
    /// `valid_player_matches`, so including it would shadow `valid_card` and
    /// the mutation-check below would not discriminate. `valid_target` does NOT
    /// route the `TriggerEventManaType` mana — `effects/mana.rs` routes that to
    /// the `TappedForMana` event's `player_id` directly — so omitting it does
    /// not change the positive-case mana total.)
    ///
    /// Mutation-check: replacing `valid_card`'s `TypedFilter::land()
    /// .controller(ControllerRef::You)` with the pre-fix unscoped
    /// `TypedFilter::land()` makes the negative assertion FAIL — the opponent's
    /// tap fires Vorinclex's triggered mana ability, adding a second green to
    /// the opponent's pool (1 base + 1 Vorinclex = 2 instead of 1). Verified.
    #[test]
    fn vorinclex_you_tap_trigger_ignores_opponent_land_tap() {
        let mut state = GameState::new_two_player(42);
        let me = PlayerId(0);
        let opp = PlayerId(1);
        state.turn_number = 2;
        state.phase = crate::types::phase::Phase::PreCombatMain;
        state.active_player = me;
        state.priority_player = me;
        state.waiting_for = WaitingFor::Priority { player: me };

        // Vorinclex under PlayerId(0)'s control, with the controller-scoped
        // `valid_card` produced by the issue #465 parser fix. `valid_target` is
        // intentionally omitted (see the test's doc comment) so `valid_card` is
        // the sole gate.
        let vorinclex = create_object(
            &mut state,
            CardId(8600),
            me,
            "Vorinclex, Voice of Hunger".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&vorinclex)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(TriggerMode::TapsForMana)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::Mana {
                            produced: ManaProduction::TriggerEventManaType,
                            restrictions: vec![],
                            grants: vec![],
                            expiry: None,
                            target: None,
                        },
                    ))
                    .valid_card(TargetFilter::Typed(
                        TypedFilter::land().controller(ControllerRef::You),
                    )),
            );

        // A Forest controlled by the opponent.
        let opp_forest = create_object(
            &mut state,
            CardId(8601),
            opp,
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&opp_forest)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        Arc::make_mut(&mut state.objects.get_mut(&opp_forest).unwrap().abilities).push(
            make_mana_ability(ManaProduction::Fixed {
                colors: vec![ManaColor::Green],
                contribution: ManaContribution::Base,
            }),
        );

        // A Forest controlled by Vorinclex's controller.
        let my_forest = create_object(
            &mut state,
            CardId(8602),
            me,
            "Forest".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&my_forest)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        Arc::make_mut(&mut state.objects.get_mut(&my_forest).unwrap().abilities).push(
            make_mana_ability(ManaProduction::Fixed {
                colors: vec![ManaColor::Green],
                contribution: ManaContribution::Base,
            }),
        );

        // Negative case: opponent taps their Forest for mana. Vorinclex's
        // "you tap" trigger must NOT fire. Vorinclex's trigger is a triggered
        // mana ability (Effect::Mana) — when it fires, `TriggerEventManaType`
        // mana is added to the `TappedForMana` event's `player_id`, i.e. the
        // *tapping* player (CR 106.3 + CR 109.5). So the discriminating signal
        // is the OPPONENT's green pool: pre-fix (unscoped `valid_card`) the
        // opponent would receive 1 base + 1 from Vorinclex = 2; post-fix the
        // trigger does not fire, so the opponent receives 1 base only.
        // CR 605.3a: a mana ability may be activated whenever a player has
        // priority; hand priority to the opponent so they may activate.
        state.priority_player = opp;
        state.waiting_for = WaitingFor::Priority { player: opp };
        crate::game::engine::apply(
            &mut state,
            opp,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: opp_forest,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("opponent's Forest {T} ability should activate");
        assert_eq!(
            state.players[1].mana_pool.count_color(ManaType::Green),
            1,
            "opponent tapping a land yields only its 1 base green — Vorinclex's \
             'you tap' trigger must not fire on an opponent's land tap"
        );
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Green),
            0,
            "Vorinclex's controller gains no mana from an opponent's land tap"
        );

        // Positive case: Vorinclex's controller taps their own Forest.
        // 1 base green + 1 from Vorinclex's trigger = 2.
        state.priority_player = me;
        state.waiting_for = WaitingFor::Priority { player: me };
        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: my_forest,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("controller's Forest {T} ability should activate");
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Green),
            2,
            "1 base + 1 Vorinclex = 2 when the controller taps their own land"
        );
    }

    /// Regression: effect-produced (non-tap) mana does not fire Vorinclex.
    /// CR 106.12a — only a `{T}`-cost mana ability is "tapped for mana"; an
    /// `Effect::Mana` resolution from a spell/non-mana ability emits no
    /// `TappedForMana` event.
    #[test]
    fn effect_produced_mana_does_not_fire_vorinclex() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);

        let vorinclex = create_object(
            &mut state,
            CardId(8500),
            player,
            "Vorinclex, Voice of Hunger".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&vorinclex)
            .unwrap()
            .trigger_definitions
            .push(
                crate::types::ability::TriggerDefinition::new(TriggerMode::TapsForMana)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::Mana {
                            produced: ManaProduction::TriggerEventManaType,
                            restrictions: vec![],
                            grants: vec![],
                            expiry: None,
                            target: None,
                        },
                    ))
                    .valid_card(TargetFilter::Any)
                    .valid_target(TargetFilter::Controller),
            );

        // Effect-produced mana: `produce_mana` with `tapped_for_mana = false`.
        let source = create_object(
            &mut state,
            CardId(8501),
            player,
            "Mana Spell".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();
        mana_payment::produce_mana(
            &mut state,
            source,
            ManaType::Green,
            player,
            false,
            &mut events,
        );
        crate::game::triggers::process_triggers(&mut state, &events);

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Green),
            1,
            "effect-produced mana adds 1, Vorinclex does not fire (no TappedForMana)"
        );
    }

    #[test]
    fn pay_mana_ability_mana_rejects_unlisted_payment() {
        // Handler rejects a payment vector not present in `options`.
        let mut state = GameState::new_two_player(42);
        let (ruins, _ability) = setup_sunken_ruins(&mut state);
        let pending = PendingManaAbility {
            player: PlayerId(0),
            source_id: ruins,
            ability_index: Some(0),
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: None,
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        };
        let options = vec![vec![ManaType::Blue], vec![ManaType::Black]];
        let mut events = Vec::new();
        let result = handle_pay_mana_ability_mana(
            &mut state,
            &options,
            &pending,
            &[ManaType::Red],
            &mut events,
        );
        assert!(result.is_err());
    }

    // Regression: Gemstone Mine's `{T}, Remove a mining counter` ability could
    // not activate because the replacement parser emitted "MINING" (uppercase)
    // while the cost parser emitted "mining" (lowercase), and
    // `CounterType::Generic` used the raw string as the HashMap key, so the
    // payability check found 0 counters and blocked activation.
    //
    // This fixture exercises the full depletion-land pattern — composite
    // Tap+RemoveCounter cost — so that any regression in counter-type
    // normalisation surfaces immediately. The negative test below
    // (`gemstone_mine_unpayable_without_counters`) locks in the *other*
    // direction: the payability gate must remain coupled to the canonical
    // key, so that counters going to zero correctly blocks activation
    // rather than the gate silently passing on a stale uppercase key.
    fn make_gemstone_mine(state: &mut GameState, player: PlayerId) -> ObjectId {
        let land = create_object(
            state,
            CardId(8000),
            player,
            "Gemstone Mine".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&land).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        // Seed with three mining counters via `parse_counter_type` to mirror
        // the actual effect pipeline (the ETB replacement emits "MINING" in
        // uppercase; `parse_counter_type` must normalise it to the same key
        // that the cost-payability check uses, which parses "mining" lowercase).
        // Using the uppercase spelling here exercises the normalisation fix
        // end-to-end: if the fix were reverted, the HashMap key would be
        // `Generic("MINING")` while the lookup key would be `Generic("mining")`
        // and the payability check would return false.
        let mining_key = crate::types::counter::parse_counter_type("MINING");
        obj.counters_mut(Reader::Outside).insert(mining_key, 3);

        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: vec![
                        ManaColor::White,
                        ManaColor::Blue,
                        ManaColor::Black,
                        ManaColor::Red,
                        ManaColor::Green,
                    ],
                    contribution: ManaContribution::Base,
                },
                restrictions: Vec::new(),
                grants: Vec::new(),
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::RemoveCounter {
                    count: 1,
                    counter_type: CounterMatch::OfType(CounterType::Generic("mining".to_string())),
                    target: None,
                    selection: crate::types::ability::CounterCostSelection::SingleObject,
                },
            ],
        });
        Arc::make_mut(&mut obj.abilities).push(ability);
        land
    }

    #[test]
    fn gemstone_mine_activates_and_consumes_counter() {
        use crate::types::counter::CounterType;

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = make_gemstone_mine(&mut state, player);

        // Sanity: payability gate must pass while counters are present.
        let def = state
            .objects
            .get(&land)
            .unwrap()
            .abilities
            .first()
            .cloned()
            .unwrap();
        assert!(
            can_activate_mana_ability_now(&state, player, land, 0, &def),
            "Gemstone Mine must be activatable while it has mining counters"
        );

        // Activate: produce green mana with the single-color override.
        let mut events = Vec::new();
        resolve_mana_ability(
            &mut state,
            land,
            player,
            &def,
            &mut events,
            Some(ProductionOverride::SingleColor(ManaType::Green)),
        )
        .expect("Gemstone Mine activation must not fail with counters present");

        // One green mana must land in the pool.
        assert_eq!(
            state.players[player.0 as usize]
                .mana_pool
                .count_color(ManaType::Green),
            1,
            "Gemstone Mine must add one green mana on activation"
        );
        // The land must be tapped.
        assert!(
            state.objects.get(&land).unwrap().tapped,
            "Gemstone Mine must be tapped after activation"
        );
        // One mining counter must have been removed (3 → 2).
        let remaining = state
            .objects
            .get(&land)
            .unwrap()
            .counters(Reader::Outside)
            .get(&CounterType::Generic("mining".to_string()))
            .copied()
            .unwrap_or(0);
        assert_eq!(
            remaining, 2,
            "Gemstone Mine must lose one mining counter per activation"
        );
    }

    #[test]
    fn any_number_counter_mana_ability_prompts_and_removes_chosen_count() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = create_object(
            &mut state,
            CardId(8002),
            player,
            "Storage Land".to_string(),
            Zone::Battlefield,
        );
        let storage = CounterType::Generic("storage".to_string());
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.counters_mut(Reader::Outside).insert(storage.clone(), 3);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![ManaColor::Green],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: Vec::new(),
                        grants: Vec::new(),
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::Tap,
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_ANY_NUMBER,
                            counter_type: CounterMatch::OfType(storage.clone()),
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                    ],
                }),
            );
        }

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("storage mana ability should prompt for a counter count");

        match &state.waiting_for {
            WaitingFor::PayAmountChoice {
                resource, min, max, ..
            } => {
                assert_eq!(*resource, PayableResource::Counters);
                assert_eq!(*min, 0);
                assert_eq!(*max, 3);
            }
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SubmitPayAmount { amount: 1 },
        )
        .expect("chosen counter count should resume mana production");

        assert_eq!(
            state.objects[&land]
                .counters(Reader::Outside)
                .get(&storage)
                .copied()
                .unwrap_or(0),
            2,
            "any-number counter mana costs must remove only the chosen count"
        );
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
    }

    // Regression for storage lands (Saltcrusted Steppe class): "Remove X storage
    // counters from ~: Add X mana in any combination of colors" must bind the
    // announced counter-removal count to BOTH the cost (chosen_counter_counts)
    // AND the produced `Ref(Variable("X"))` quantity (chosen_x). Previously
    // only chosen_counter_counts was set, so the counters were removed but the
    // Variable("X") mana count resolved to 0 and no mana was produced.
    #[test]
    fn storage_land_variable_x_mana_ability_produces_chosen_amount() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = create_object(
            &mut state,
            CardId(8003),
            player,
            "Storage Land".to_string(),
            Zone::Battlefield,
        );
        let storage = CounterType::Generic("storage".to_string());
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.counters_mut(Reader::Outside).insert(storage.clone(), 3);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::AnyCombination {
                            count: QuantityExpr::Ref {
                                qty: QuantityRef::Variable {
                                    name: "X".to_string(),
                                },
                            },
                            color_options: vec![ManaColor::Green, ManaColor::White],
                        },
                        restrictions: Vec::new(),
                        grants: Vec::new(),
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Composite {
                    // Saltcrusted Steppe's Oracle text is "Remove X storage
                    // counters", which the parser lowers to the literal-X
                    // sentinel (`REMOVE_COUNTER_COST_X`), NOT the "any number of"
                    // sentinel — the two are distinct parses (oracle_cost.rs)
                    // that must both reach the same announced-count prompt/
                    // payment path.
                    costs: vec![AbilityCost::RemoveCounter {
                        count: REMOVE_COUNTER_COST_X,
                        counter_type: CounterMatch::OfType(storage.clone()),
                        target: None,
                        selection: crate::types::ability::CounterCostSelection::SingleObject,
                    }],
                }),
            );
        }

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("storage mana ability should prompt for a counter count");

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SubmitPayAmount { amount: 2 },
        )
        .expect("chosen counter count should resume mana production");

        assert_eq!(
            state.objects[&land]
                .counters(Reader::Outside)
                .get(&storage)
                .copied()
                .unwrap_or(0),
            1,
            "removing 2 storage counters must leave 1 remaining"
        );

        // An AnyCombination choice with multiple color options surfaces a
        // mana-color prompt rather than auto-resolving (`mana_choice_prompt`).
        // Submit the choice and confirm the produced amount matches the
        // announced X (2), not the unresolved Variable("X") default of 0.
        match &state.waiting_for {
            WaitingFor::ChooseManaColor { .. } => {}
            other => panic!("expected ChooseManaColor prompt, got {other:?}"),
        }

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ChooseManaColor {
                choice: crate::types::game_state::ManaChoice::Combination(vec![
                    ManaType::Green,
                    ManaType::White,
                ]),
                count: 1,
            },
        )
        .expect("mana color choice should resolve production");

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Green)
                + state.players[0].mana_pool.count_color(ManaType::White),
            2,
            "Add X mana must produce X (2) mana units bound to the removed counter count"
        );
    }

    // Regression: a chosen-count self-RemoveCounter mana-ability cost nested
    // TWO levels deep inside `Composite` (the shape a static cost tax
    // produces — see `casting_costs.rs`'s `AdditionalCost::Required` wrapping)
    // must still reach the `PayAmountChoice` prompt. Before this fix, the
    // prompt gate matched only one level of `Composite`, so a leaf this deep
    // skipped straight to payment and failed with "Missing counter count for
    // mana ability" instead of prompting.
    #[test]
    fn chosen_count_remove_counter_nested_two_composite_levels_deep_still_prompts() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = create_object(
            &mut state,
            CardId(8004),
            player,
            "Nested Storage Land".to_string(),
            Zone::Battlefield,
        );
        let storage = CounterType::Generic("storage".to_string());
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.counters_mut(Reader::Outside).insert(storage.clone(), 3);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![ManaColor::Green],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: Vec::new(),
                        grants: Vec::new(),
                        expiry: None,
                        target: None,
                    },
                )
                // Two nested `Composite` levels around the chosen-count leaf,
                // mirroring how a cost-increase tax wraps an existing cost
                // (`casting_costs.rs`'s `AbilityCost::Composite { costs }` arm
                // for `AdditionalCost::Required`) rather than a hand-built
                // one-level `Composite`.
                .cost(AbilityCost::Composite {
                    costs: vec![AbilityCost::Composite {
                        costs: vec![AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_X,
                            counter_type: CounterMatch::OfType(storage.clone()),
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        }],
                    }],
                }),
            );
        }

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect(
            "a chosen-count RemoveCounter cost nested two Composite levels deep must still prompt",
        );

        match &state.waiting_for {
            WaitingFor::PayAmountChoice {
                resource, min, max, ..
            } => {
                assert_eq!(*resource, PayableResource::Counters);
                assert_eq!(*min, 0);
                assert_eq!(*max, 3);
            }
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SubmitPayAmount { amount: 2 },
        )
        .expect("chosen counter count should resume mana production from a nested composite cost");

        assert_eq!(
            state.objects[&land]
                .counters(Reader::Outside)
                .get(&storage)
                .copied()
                .unwrap_or(0),
            1,
            "a nested chosen-count RemoveCounter leaf must still remove the chosen amount"
        );
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
    }

    // Regression: a composite cost with a shared literal X and an unrelated
    // "any number of" count (Pentad Prism/Black Mana Battery class) must
    // keep the independent choice separate while applying the same X to both
    // literal-X leaves. One scalar counter count would collapse the choices;
    // separately stored counts without a shared X would accept two values
    // for the same variable.
    #[test]
    fn composite_counter_costs_keep_independent_counts_and_one_announced_x() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = create_object(
            &mut state,
            CardId(8005),
            player,
            "Dual Counter Land".to_string(),
            Zone::Battlefield,
        );
        let storage = CounterType::Generic("storage".to_string());
        let charge = CounterType::Generic("charge".to_string());
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.counters_mut(Reader::Outside).insert(storage.clone(), 5);
            obj.counters_mut(Reader::Outside).insert(charge.clone(), 5);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        // Single color option: no `ChooseManaColor` prompt, so
                        // the test isolates the counter-count collapse bug
                        // rather than exercising color selection too.
                        produced: ManaProduction::AnyCombination {
                            count: QuantityExpr::Ref {
                                qty: QuantityRef::Variable {
                                    name: "X".to_string(),
                                },
                            },
                            color_options: vec![ManaColor::Green],
                        },
                        restrictions: Vec::new(),
                        grants: Vec::new(),
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Composite {
                    costs: vec![
                        // Flattened first: the literal-X leaf. Its announced
                        // amount must bind `chosen_x` (and thus the produced
                        // mana count).
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_X,
                            counter_type: CounterMatch::OfType(storage.clone()),
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                        // Flattened second: an unrelated "any number of" leaf
                        // over a DIFFERENT counter type. It has no `X` in its
                        // Oracle text, so its announced amount must NOT bind
                        // `chosen_x`.
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_ANY_NUMBER,
                            counter_type: CounterMatch::OfType(charge.clone()),
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_X,
                            counter_type: CounterMatch::OfType(storage.clone()),
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                    ],
                }),
            );
        }

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("the first chosen-count leaf should prompt for its own count");

        match &state.waiting_for {
            WaitingFor::PayAmountChoice { min, max, .. } => {
                assert_eq!(
                    (*min, *max),
                    (0, 2),
                    "five storage counters can pay X twice only when X is at most two"
                );
            }
            other => panic!("expected first PayAmountChoice, got {other:?}"),
        }

        // Announce X = 2 for both literal-X leaves.
        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SubmitPayAmount { amount: 2 },
        )
        .expect("the first leaf's answer should surface the second leaf's prompt");

        // A second, independent prompt for the "any number of" leaf must
        // follow — this is the crux of the collapse bug: a single scalar
        // could not have represented two pending choices at once.
        match &state.waiting_for {
            WaitingFor::PayAmountChoice {
                resource, min, max, ..
            } => {
                assert_eq!(*resource, PayableResource::Counters);
                assert_eq!(*min, 0);
                assert_eq!(*max, 5, "the second leaf's max must read the charge counters, not the already-answered storage counters");
            }
            other => panic!("expected a second, independent PayAmountChoice, got {other:?}"),
        }

        // Answer the independent "any number of" leaf with a different amount.
        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SubmitPayAmount { amount: 3 },
        )
        .expect("the independent choice should reach the second literal-X prompt");

        match &state.waiting_for {
            WaitingFor::PayAmountChoice { min, max, .. } => {
                assert_eq!(
                    (*min, *max),
                    (2, 2),
                    "the second literal-X leaf must use the announced X"
                );
            }
            other => panic!("expected shared-X PayAmountChoice, got {other:?}"),
        }
        assert!(
            crate::game::engine::apply_as_current(
                &mut state,
                crate::types::actions::GameAction::SubmitPayAmount { amount: 1 },
            )
            .is_err(),
            "a second literal-X leaf cannot announce a different value"
        );
        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SubmitPayAmount { amount: 2 },
        )
        .expect("the shared X should pay both leaves and produce mana");

        assert_eq!(
            state.objects[&land]
                .counters(Reader::Outside)
                .get(&storage)
                .copied()
                .unwrap_or(0),
            1,
            "both literal-X leaves must remove the same announced amount (2)"
        );
        assert_eq!(
            state.objects[&land]
                .counters(Reader::Outside)
                .get(&charge)
                .copied()
                .unwrap_or(0),
            2,
            "the any-number leaf must remove exactly its own announced amount (3)"
        );
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Green),
            2,
            "Add X mana must use the shared literal-X amount (2), not the unrelated any-number amount (3)"
        );
    }

    // Regression: a composite cost with TWO chosen-count self-RemoveCounter
    // leaves that OVERLAP (same counter type) must not let each leaf
    // announce up to the object's full available count — the second leaf's
    // prompt must reserve whatever the first leaf already claimed. CR 118.3
    // + CR 601.2h: a player can't pay a cost without the resources to pay it
    // fully. With 5 counters available, announcing 5 for the first leaf must
    // leave 0 available for the second, not another 5.
    #[test]
    fn overlapping_chosen_count_remove_counter_leaves_reserve_each_others_amount() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = create_object(
            &mut state,
            CardId(8006),
            player,
            "Overlapping Counter Land".to_string(),
            Zone::Battlefield,
        );
        let storage = CounterType::Generic("storage".to_string());
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.counters_mut(Reader::Outside).insert(storage.clone(), 5);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![ManaColor::Green],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: Vec::new(),
                        grants: Vec::new(),
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Composite {
                    // Both leaves target the SAME counter type, so they
                    // overlap and can only jointly remove up to 5 total —
                    // unlike the distinct-type composite test above.
                    costs: vec![
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_X,
                            counter_type: CounterMatch::OfType(storage.clone()),
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_ANY_NUMBER,
                            counter_type: CounterMatch::OfType(storage.clone()),
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                    ],
                }),
            );
        }

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("the first leaf should prompt for its own count");

        match &state.waiting_for {
            WaitingFor::PayAmountChoice { max, .. } => {
                assert_eq!(*max, 5, "the first leaf sees all 5 available counters");
            }
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }

        // Announce the FULL available amount for the first (literal-X) leaf.
        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SubmitPayAmount { amount: 5 },
        )
        .expect("announcing all 5 counters for the first leaf must be legal");

        // The second leaf's prompt must reserve the first leaf's 5, leaving
        // 0 — NOT another 5 read fresh off the still-unpaid object state.
        match &state.waiting_for {
            WaitingFor::PayAmountChoice { min, max, .. } => {
                assert_eq!(*min, 0);
                assert_eq!(
                    *max, 0,
                    "the second leaf must not be offered counters the first leaf already reserved"
                );
            }
            other => panic!("expected a reservation-capped second PayAmountChoice, got {other:?}"),
        }

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SubmitPayAmount { amount: 0 },
        )
        .expect("the only legal amount for the exhausted second leaf is 0");

        assert_eq!(
            state.objects[&land]
                .counters(Reader::Outside)
                .get(&storage)
                .copied()
                .unwrap_or(0),
            0,
            "exactly 5 counters total must be removed across both overlapping leaves, not 10"
        );
    }

    // Regression: TWO `Any`-type chosen-count leaves share one aggregate pool
    // across every counter type on the object, so — unlike an `Any` leaf
    // mixed with a TYPED leaf — their announced amounts can be reserved
    // exactly by total, with no per-type allocation needed: whichever
    // counters actually get removed for the first leaf, the object still has
    // (total available - first leaf's amount) counters left for the second,
    // regardless of which types they are. This is the case
    // `chosen_count_remove_counter_leaves_mix_any_with_typed` does NOT
    // reject, and it must stay fully payable.
    #[test]
    fn two_any_type_chosen_count_remove_counter_leaves_share_one_aggregate_pool() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = create_object(
            &mut state,
            CardId(8009),
            player,
            "Dual Any Counter Land".to_string(),
            Zone::Battlefield,
        );
        let storage = CounterType::Generic("storage".to_string());
        let charge = CounterType::Generic("charge".to_string());
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.counters_mut(Reader::Outside).insert(storage.clone(), 3);
            obj.counters_mut(Reader::Outside).insert(charge.clone(), 2);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![ManaColor::Green],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: Vec::new(),
                        grants: Vec::new(),
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_X,
                            counter_type: CounterMatch::Any,
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_ANY_NUMBER,
                            counter_type: CounterMatch::Any,
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                    ],
                }),
            );
        }

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("the first Any leaf should prompt for its own count");

        match &state.waiting_for {
            WaitingFor::PayAmountChoice { max, .. } => {
                assert_eq!(
                    *max, 5,
                    "the first Any leaf sees all 5 counters across both types"
                );
            }
            other => panic!("expected PayAmountChoice, got {other:?}"),
        }

        // Announce 3 for the first Any leaf.
        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SubmitPayAmount { amount: 3 },
        )
        .expect("announcing 3 for the first Any leaf must be legal");

        // The second Any leaf's max must reserve exactly the first leaf's 3,
        // leaving 2 — the aggregate reservation this engine DOES support.
        match &state.waiting_for {
            WaitingFor::PayAmountChoice { min, max, .. } => {
                assert_eq!(*min, 0);
                assert_eq!(
                    *max, 2,
                    "the second Any leaf must see exactly the aggregate remainder (5 - 3 = 2)"
                );
            }
            other => panic!("expected a reservation-capped second PayAmountChoice, got {other:?}"),
        }

        crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::SubmitPayAmount { amount: 2 },
        )
        .expect("the full aggregate remainder must be payable for the second Any leaf");

        assert_eq!(
            state.objects[&land]
                .counters(Reader::Outside)
                .get(&storage)
                .copied()
                .unwrap_or(0)
                + state.objects[&land]
                    .counters(Reader::Outside)
                    .get(&charge)
                    .copied()
                    .unwrap_or(0),
            0,
            "all 5 counters across both types must be removed by the two Any leaves"
        );
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Green), 1);
    }

    // Regression (defense in depth): even if a `PendingManaAbility` somehow
    // reaches payment with `chosen_counter_counts` announcing MORE than the
    // object's actual counters across overlapping leaves — bypassing the
    // prompt-time reservation in `next_unchosen_remove_counter_leaf_bounds`
    // entirely, as a stale or malformed resume might — payment must refuse
    // the impossible aggregate rather than silently paying less than
    // announced via `remove_counters_for_mana_cost`'s `available.min` clamp.
    #[test]
    fn overpaying_composite_counter_cost_via_preannounced_choices_is_rejected() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = create_object(
            &mut state,
            CardId(8007),
            player,
            "Overlapping Counter Land".to_string(),
            Zone::Battlefield,
        );
        let storage = CounterType::Generic("storage".to_string());
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.counters_mut(Reader::Outside).insert(storage.clone(), 5);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![ManaColor::Green],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: Vec::new(),
                        grants: Vec::new(),
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_X,
                            counter_type: CounterMatch::OfType(storage.clone()),
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_ANY_NUMBER,
                            counter_type: CounterMatch::OfType(storage.clone()),
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                    ],
                }),
            );
        }

        // Bypass the normal prompt round-trip entirely: both leaves already
        // announce 5 against only 5 available counters (10 total demanded).
        let pending = PendingManaAbility {
            player,
            source_id: land,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            ability_index: Some(0),
            rules_execution_node: None,
            color_override: None,
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: vec![5, 5],
            chosen_x: Some(5),
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        };

        let mut events = Vec::new();
        let result = advance_mana_ability_activation(&mut state, pending, &mut events);
        assert!(
            result.is_err(),
            "an over-announced overlapping counter-removal aggregate must be refused, not silently underpaid: got {result:?}"
        );
        // The leaves are paid in flattened order, so the first (literal-X)
        // leaf's removal has already landed on the real state by the time the
        // second leaf's guard rejects the aggregate — this direct call
        // bypasses the simulation-based legality pre-check
        // (`can_activate_mana_ability_by_simulation`) that the normal
        // `ActivateAbility` action path runs first specifically because
        // mid-payment mutations are not otherwise rolled back on error. What
        // this test proves is narrower and still load-bearing: the SECOND
        // leaf is refused rather than silently paid for fewer counters than
        // announced, so state never ends up claiming both leaves succeeded.
        assert_eq!(
            state.objects[&land]
                .counters(Reader::Outside)
                .get(&storage)
                .copied()
                .unwrap_or(0),
            0,
            "the first leaf's real removal still applies; the point under test is that the \
             second leaf errors instead of silently removing 0 while reporting success"
        );
    }

    // Regression: a composite cost mixing an `Any`-type chosen-count
    // `RemoveCounter` leaf with an unrelated `OfType` chosen-count leaf has
    // no sound reservation model (see
    // `chosen_count_remove_counter_leaves_mix_any_with_typed`'s doc
    // comment for the full bin-packing rationale) and is deliberately
    // unsupported. With 3 storage counters and 2 charge counters, an
    // Any-typed choice of 3 followed by a charge choice of 2 IS a legal
    // allocation (remove 3 storage, then 2 charge) — reserving the `Any`
    // leaf's amount against the typed leaf would wrongly refuse it, while
    // paying it via the untyped auto-iterator could just as easily consume
    // the charge counters the second leaf needed. Rather than mishandle
    // either direction, this shape must fail activation outright.
    #[test]
    fn composite_cost_mixing_any_and_typed_chosen_count_leaves_is_unsupported() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = create_object(
            &mut state,
            CardId(8008),
            player,
            "Mixed Any And Typed Counter Land".to_string(),
            Zone::Battlefield,
        );
        let storage = CounterType::Generic("storage".to_string());
        let charge = CounterType::Generic("charge".to_string());
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.counters_mut(Reader::Outside).insert(storage.clone(), 3);
            obj.counters_mut(Reader::Outside).insert(charge.clone(), 2);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![ManaColor::Green],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: Vec::new(),
                        grants: Vec::new(),
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_ANY_NUMBER,
                            counter_type: CounterMatch::Any,
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                        AbilityCost::RemoveCounter {
                            count: REMOVE_COUNTER_COST_ANY_NUMBER,
                            counter_type: CounterMatch::OfType(charge.clone()),
                            target: None,
                            selection: crate::types::ability::CounterCostSelection::SingleObject,
                        },
                    ],
                }),
            );
        }

        let def = state
            .objects
            .get(&land)
            .unwrap()
            .abilities
            .first()
            .cloned()
            .unwrap();
        assert!(
            !can_activate_mana_ability_now(&state, player, land, 0, &def),
            "an Any-plus-typed chosen-count composite must not be offered as activatable, \
             even though 3 storage + 2 charge counters make the naive per-leaf totals look payable"
        );

        let action_result = crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        );
        assert!(
            action_result.is_err(),
            "activating this ability directly must also be refused, got {action_result:?}"
        );
        assert_eq!(
            state.objects[&land]
                .counters(Reader::Outside)
                .get(&storage)
                .copied()
                .unwrap_or(0),
            3,
            "a refused activation must not remove any counters"
        );
        assert_eq!(
            state.objects[&land]
                .counters(Reader::Outside)
                .get(&charge)
                .copied()
                .unwrap_or(0),
            2,
            "a refused activation must not remove any counters"
        );
    }

    #[test]
    fn gemstone_mine_unpayable_without_counters() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = make_gemstone_mine(&mut state, player);

        // Drain all counters so the cost cannot be paid.
        let mining_key = crate::types::counter::parse_counter_type("MINING");
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(mining_key, 0);

        let def = state
            .objects
            .get(&land)
            .unwrap()
            .abilities
            .first()
            .cloned()
            .unwrap();
        assert!(
            !can_activate_mana_ability_now(&state, player, land, 0, &def),
            "Gemstone Mine must not be activatable when it has no mining counters"
        );
    }

    // Issue #6507 integration follow-up: `make_gemstone_mine` above omits the
    // trailing "If there are no mining counters on this land, sacrifice it."
    // sub-ability entirely, so it never exercised the reported bug or its fix
    // through the real activation pipeline — only the parser-level AST shape
    // is covered by `oracle::tests::gemstone_mine_conditional_sacrifice_binds_to_self_ref`.
    // This fixture mirrors the actual end-to-end parsed shape (mana effect +
    // conditional `Sacrifice { target: SelfRef }` sub-ability gated on zero
    // mining counters) so activation itself proves the fix: mana is produced
    // regardless, and the land is sacrificed only on the activation that
    // removes its LAST counter.
    fn make_gemstone_mine_with_sacrifice_sub_ability(
        state: &mut GameState,
        player: PlayerId,
        initial_mining_counters: u32,
    ) -> ObjectId {
        let land = create_object(
            state,
            CardId(8003),
            player,
            "Gemstone Mine".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&land).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        let mining_key = crate::types::counter::parse_counter_type("MINING");
        obj.counters_mut(Reader::Outside)
            .insert(mining_key, initial_mining_counters);

        let sacrifice_if_depleted = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Sacrifice {
                target: TargetFilter::SelfRef,
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
        )
        .condition(AbilityCondition::QuantityCheck {
            lhs: QuantityExpr::Ref {
                qty: QuantityRef::CountersOn {
                    scope: ObjectScope::Source,
                    counter_type: Some(CounterType::Generic("mining".to_string())),
                },
            },
            comparator: Comparator::EQ,
            rhs: QuantityExpr::Fixed { value: 0 },
        });

        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: vec![
                        ManaColor::White,
                        ManaColor::Blue,
                        ManaColor::Black,
                        ManaColor::Red,
                        ManaColor::Green,
                    ],
                    contribution: ManaContribution::Base,
                },
                restrictions: Vec::new(),
                grants: Vec::new(),
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::RemoveCounter {
                    count: 1,
                    counter_type: CounterMatch::OfType(CounterType::Generic("mining".to_string())),
                    target: None,
                    selection: crate::types::ability::CounterCostSelection::SingleObject,
                },
            ],
        })
        .sub_ability(sacrifice_if_depleted);
        Arc::make_mut(&mut obj.abilities).push(ability);
        land
    }

    #[test]
    fn gemstone_mine_survives_activation_with_counters_remaining() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = make_gemstone_mine_with_sacrifice_sub_ability(&mut state, player, 2);

        let def = state
            .objects
            .get(&land)
            .unwrap()
            .abilities
            .first()
            .cloned()
            .unwrap();
        let mut events = Vec::new();
        resolve_mana_ability(
            &mut state,
            land,
            player,
            &def,
            &mut events,
            Some(ProductionOverride::SingleColor(ManaType::Green)),
        )
        .expect("Gemstone Mine activation must not fail with counters present");

        assert_eq!(
            state.players[player.0 as usize]
                .mana_pool
                .count_color(ManaType::Green),
            1,
            "mana must be produced regardless of the trailing conditional sacrifice"
        );
        assert!(
            state.battlefield.contains(&land),
            "Gemstone Mine must remain on the battlefield while a mining counter remains after activation"
        );
    }

    #[test]
    fn gemstone_mine_sacrifices_itself_on_last_counter_removed() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = make_gemstone_mine_with_sacrifice_sub_ability(&mut state, player, 1);

        let def = state
            .objects
            .get(&land)
            .unwrap()
            .abilities
            .first()
            .cloned()
            .unwrap();
        let mut events = Vec::new();
        resolve_mana_ability(
            &mut state,
            land,
            player,
            &def,
            &mut events,
            Some(ProductionOverride::SingleColor(ManaType::Green)),
        )
        .expect("Gemstone Mine activation must not fail on its last counter");

        assert_eq!(
            state.players[player.0 as usize]
                .mana_pool
                .count_color(ManaType::Green),
            1,
            "mana must still be produced on the activation that empties the last counter"
        );
        assert!(
            !state.battlefield.contains(&land),
            "Gemstone Mine must be sacrificed once its last mining counter is removed (issue #6507)"
        );
        assert!(
            state.players[player.0 as usize].graveyard.contains(&land),
            "the sacrificed Gemstone Mine must land in its controller's graveyard"
        );
    }

    #[test]
    fn cabal_coffers_pays_generic_taps_and_counts_swamps() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let coffers = create_object(
            &mut state,
            CardId(9001),
            player,
            "Cabal Coffers".to_string(),
            Zone::Battlefield,
        );
        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(
                                TypedFilter::new(TypeFilter::Subtype("Swamp".to_string()))
                                    .controller(ControllerRef::You),
                            ),
                        },
                    },
                    color_options: vec![ManaColor::Black],
                    contribution: ManaContribution::Base,
                },
                restrictions: Vec::new(),
                grants: Vec::new(),
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(2),
                },
                AbilityCost::Tap,
            ],
        });
        Arc::make_mut(&mut state.objects.get_mut(&coffers).unwrap().abilities)
            .push(ability.clone());

        for idx in 0..3 {
            let swamp = create_object(
                &mut state,
                CardId(9010 + idx),
                player,
                "Swamp".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&swamp).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Swamp".to_string());
        }
        seed_pool_with(&mut state, player, ManaType::Black, 2);

        assert!(
            can_activate_mana_ability_now(&state, player, coffers, 0, &ability),
            "Cabal Coffers must be activatable with two mana available"
        );

        let mut events = Vec::new();
        resolve_mana_ability(&mut state, coffers, player, &ability, &mut events, None)
            .expect("Cabal Coffers activation must pay {2}, tap, and add mana");

        assert!(state.objects.get(&coffers).unwrap().tapped);
        assert_eq!(
            state.players[player.0 as usize]
                .mana_pool
                .count_color(ManaType::Black),
            3
        );
    }

    /// CR 602.2a + CR 605.1a: An activated ability's controller is the
    /// player who activated it (not the owner of the source permanent).
    /// A `Controller`-scoped damage sub-effect therefore resolves against
    /// the activator — opponent-controlled painlands damage the opponent,
    /// not the original owner.
    #[test]
    fn pain_land_damage_routes_to_activator_not_original_owner() {
        let mut state = GameState::new_two_player(42);
        let brushland = create_object(
            &mut state,
            CardId(1001),
            PlayerId(1), // opponent controls it
            "Brushland".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&brushland).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(brushland_colored_ability());

        let pending = PendingManaAbility {
            player: PlayerId(1),
            source_id: brushland,
            ability_index: Some(0),
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: None,
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        };
        let prompt = ManaChoicePrompt::SingleColor {
            options: vec![ManaType::Green, ManaType::White],
        };
        let mut events = Vec::new();

        let result = handle_choose_mana_color(
            &mut state,
            &pending,
            &prompt,
            ManaChoice::SingleColor(ManaType::Green),
            &mut events,
        )
        .unwrap();

        assert!(matches!(result, WaitingFor::Priority { .. }));
        assert_eq!(
            state.players[1].life, 19,
            "activator (PlayerId(1)) should take 1 damage"
        );
        assert_eq!(
            state.players[0].life, 20,
            "non-activator (PlayerId(0)) should be unharmed"
        );
    }

    /// A 2-damage painland variant (Ancient Tomb shape) must route through
    /// the same sub-ability continuation path as the 1-damage case — the
    /// handler is parameterized over `amount`, not hardcoded.
    #[test]
    fn two_damage_painland_variant_deals_full_amount() {
        let mut state = GameState::new_two_player(42);
        let tomb = create_object(
            &mut state,
            CardId(1002),
            PlayerId(0),
            "Ancient Tomb".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&tomb).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);
        Arc::make_mut(&mut obj.abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::Colorless {
                        count: QuantityExpr::Fixed { value: 2 },
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Tap)
            .sub_ability(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 2 },
                    target: TargetFilter::Controller,
                    damage_source: None,
                    excess: None,
                },
            )),
        );

        let ability = state.objects[&tomb].abilities[0].clone();
        let mut events = Vec::new();
        let result = activate_mana_ability(
            &mut state,
            tomb,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .unwrap();

        assert!(matches!(result, WaitingFor::Priority { .. }));
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            2
        );
        assert_eq!(
            state.players[0].life, 18,
            "Ancient Tomb should deal 2 damage to its controller"
        );
    }

    // ---------------------------------------------------------------
    // CR 605.3b + CR 605.1a: Painland-style self-damage sub-abilities
    // resolve inline with the mana ability.
    // ---------------------------------------------------------------

    fn make_painland(state: &mut GameState, player: PlayerId, color: ManaColor) -> ObjectId {
        let land = create_object(
            state,
            CardId(7000),
            player,
            "Painland".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&land).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Land);

        let sub = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
                damage_source: None,
                excess: None,
            },
        );

        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![color],
                    contribution: ManaContribution::Base,
                },
                restrictions: Vec::new(),
                grants: Vec::new(),
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap);
        ability.sub_ability = Some(Box::new(sub));
        Arc::make_mut(&mut obj.abilities).push(ability);
        land
    }

    #[test]
    fn painland_deals_one_damage_when_tapped_for_color() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = make_painland(&mut state, player, ManaColor::White);
        let def = state
            .objects
            .get(&land)
            .unwrap()
            .abilities
            .first()
            .cloned()
            .unwrap();

        let starting_life = state.players[player.0 as usize].life;
        let mut events = Vec::new();
        resolve_mana_ability(&mut state, land, player, &def, &mut events, None).unwrap();

        assert_eq!(
            state.players[player.0 as usize].life,
            starting_life - 1,
            "Painland must deal 1 damage to its controller"
        );
        assert_eq!(
            state.players[player.0 as usize]
                .mana_pool
                .count_color(ManaType::White),
            1,
            "Painland must still produce the colored mana"
        );
        assert!(
            state.objects.get(&land).unwrap().tapped,
            "Painland must tap"
        );
    }

    #[test]
    fn painland_kills_controller_at_one_life_via_sba_trigger() {
        // Activating the colored mana at 1 life drops the controller to 0.
        // The life-drop event must be emitted — SBAs triggered on the next
        // engine pass will eliminate the player.
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let land = make_painland(&mut state, player, ManaColor::White);
        state.players[player.0 as usize].life = 1;

        let def = state
            .objects
            .get(&land)
            .unwrap()
            .abilities
            .first()
            .cloned()
            .unwrap();

        let mut events = Vec::new();
        resolve_mana_ability(&mut state, land, player, &def, &mut events, None).unwrap();

        assert_eq!(
            state.players[player.0 as usize].life, 0,
            "Controller must hit 0 life after the painland damage"
        );
        assert_eq!(
            state.players[player.0 as usize]
                .mana_pool
                .count_color(ManaType::White),
            1,
            "Mana production must still occur"
        );
    }

    // ---------------------------------------------------------------------
    // CR 117.1 + CR 202.3: Cost-paid object mana value (Food Chain class)
    // ---------------------------------------------------------------------

    /// Build a Food Chain mana ability:
    /// "Exile a creature you control: Add X mana of any one color, where
    ///  X is 1 plus the exiled creature's mana value. Spend this mana only
    ///  to cast creature spells."
    fn make_food_chain_ability() -> AbilityDefinition {
        use crate::types::ability::{
            ManaSpendRestriction, ObjectScope, QuantityRef, TargetFilter as TF, TypedFilter,
        };
        AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Offset {
                        inner: Box::new(QuantityExpr::Ref {
                            qty: QuantityRef::ObjectManaValue {
                                scope: ObjectScope::CostPaidObject,
                            },
                        }),
                        offset: 1,
                    },
                    color_options: vec![
                        ManaColor::White,
                        ManaColor::Blue,
                        ManaColor::Black,
                        ManaColor::Red,
                        ManaColor::Green,
                    ],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![ManaSpendRestriction::SpellType("Creature".to_string())],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Exile {
            count: 1,
            zone: None,
            filter: Some(TF::Typed(
                TypedFilter::creature().controller(crate::types::ability::ControllerRef::You),
            )),
        })
    }

    fn make_phyrexian_altar_ability() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: vec![
                        ManaColor::White,
                        ManaColor::Blue,
                        ManaColor::Black,
                        ManaColor::Red,
                        ManaColor::Green,
                    ],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(TypedFilter::creature()),
            1,
        )))
    }

    fn make_titans_nest_ability() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Exile {
            count: 1,
            zone: Some(Zone::Graveyard),
            filter: Some(TargetFilter::Typed(
                TypedFilter::card()
                    .controller(ControllerRef::You)
                    .properties(vec![FilterProp::InZone {
                        zone: Zone::Graveyard,
                    }]),
            )),
        })
    }

    /// Helper: spawn `name` on the battlefield with a printed mana cost
    /// and the Creature core type.
    fn spawn_creature_with_cost(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        cost: ManaCost,
    ) -> ObjectId {
        use crate::types::card_type::{CardType, CoreType};
        let id = create_object(state, CardId(0), owner, name.to_string(), Zone::Battlefield);
        if let Some(obj) = state.objects.get_mut(&id) {
            obj.mana_cost = cost;
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
            };
        }
        id
    }

    #[test]
    fn phyrexian_altar_prompts_for_controlled_creature_then_adds_mana() {
        let mut state = GameState::new_two_player(42);
        let altar = create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Phyrexian Altar".to_string(),
            Zone::Battlefield,
        );
        let ability = make_phyrexian_altar_ability();
        Arc::make_mut(&mut state.objects.get_mut(&altar).unwrap().abilities).push(ability.clone());

        let creature = spawn_creature_with_cost(
            &mut state,
            PlayerId(0),
            "Grizzly Bears",
            ManaCost::generic(2),
        );
        let opponent_creature = spawn_creature_with_cost(
            &mut state,
            PlayerId(1),
            "Runeclaw Bear",
            ManaCost::generic(2),
        );

        assert!(
            can_activate_mana_ability_now(&state, PlayerId(0), altar, 0, &ability),
            "Phyrexian Altar must be activatable when its controller has a creature to sacrifice"
        );

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            altar,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            Some(ProductionOverride::SingleColor(ManaType::Black)),
        )
        .expect("activation should surface the sacrifice choice");

        let pending = match waiting {
            WaitingFor::PayCost {
                player,
                kind: PayCostKind::Sacrifice,
                count,
                choices: permanents,
                resume:
                    CostResume::ManaAbility {
                        mana_ability: pending_mana_ability,
                    },
                ..
            } => {
                assert_eq!(player, PlayerId(0));
                assert_eq!(count, 1);
                assert_eq!(permanents, vec![creature]);
                assert!(!permanents.contains(&opponent_creature));
                pending_mana_ability
            }
            other => panic!("expected PayCost Sacrifice (mana ability), got {other:?}"),
        };

        let result = handle_sacrifice_for_mana_ability(
            &mut state,
            1,
            &[creature],
            &pending,
            &[creature],
            &mut events,
        )
        .expect("sacrifice choice should resolve the mana ability");

        assert!(matches!(
            result,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        ));
        assert_eq!(state.objects.get(&creature).unwrap().zone, Zone::Graveyard);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 1);
    }

    #[test]
    fn titans_nest_exiles_own_graveyard_card_for_colorless_mana() {
        let mut state = GameState::new_two_player(42);
        let nest = create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Titans' Nest".to_string(),
            Zone::Battlefield,
        );
        let ability = make_titans_nest_ability();
        Arc::make_mut(&mut state.objects.get_mut(&nest).unwrap().abilities).push(ability.clone());

        let own_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "First graveyard card".to_string(),
            Zone::Graveyard,
        );
        let own_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Second graveyard card".to_string(),
            Zone::Graveyard,
        );
        let own_stolen = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Stolen graveyard card".to_string(),
            Zone::Graveyard,
        );
        state.objects.get_mut(&own_stolen).unwrap().controller = PlayerId(1);
        let opponent_card = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Opponent graveyard card".to_string(),
            Zone::Graveyard,
        );

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            nest,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .expect("Titans' Nest should ask which graveyard card pays the cost");

        let pending = match waiting {
            WaitingFor::PayCost {
                player,
                kind: PayCostKind::ExileFromManaZone { zone },
                count,
                choices: cards,
                resume:
                    CostResume::ManaAbility {
                        mana_ability: pending_mana_ability,
                    },
                ..
            } => {
                assert_eq!(player, PlayerId(0));
                assert_eq!(count, 1);
                assert_eq!(zone, Zone::Graveyard);
                assert!(cards.contains(&own_a));
                assert!(cards.contains(&own_b));
                assert!(cards.contains(&own_stolen));
                assert!(!cards.contains(&opponent_card));
                pending_mana_ability
            }
            other => panic!("expected PayCost ExileFromManaZone (mana ability), got {other:?}"),
        };

        let result = handle_exile_for_mana_ability(
            &mut state,
            1,
            &[own_a, own_b],
            &pending,
            &[own_a],
            &mut events,
        )
        .expect("exile choice should resolve the mana ability");

        assert!(matches!(
            result,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        ));
        assert_eq!(state.objects.get(&own_a).unwrap().zone, Zone::Exile);
        assert_eq!(state.objects.get(&own_b).unwrap().zone, Zone::Graveyard);
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Colorless),
            1
        );
    }

    #[test]
    fn exile_for_mana_ability_rejects_duplicate_selected_cards() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Two-card Exile Source".to_string(),
            Zone::Battlefield,
        );
        let first = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "First graveyard card".to_string(),
            Zone::Graveyard,
        );
        let second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Second graveyard card".to_string(),
            Zone::Graveyard,
        );
        let pending = PendingManaAbility {
            player: PlayerId(0),
            source_id: source,
            ability_index: None,
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: None,
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        };

        let result = handle_exile_for_mana_ability(
            &mut state,
            2,
            &[first, second],
            &pending,
            &[first, first],
            &mut Vec::new(),
        );

        assert!(result.is_err());
        assert_eq!(state.objects.get(&first).unwrap().zone, Zone::Graveyard);
        assert_eq!(state.objects.get(&second).unwrap().zone, Zone::Graveyard);
    }

    #[test]
    fn sacrifice_mana_cost_with_a_prohibited_selected_permanent_reverses_the_activation() {
        let mut state = GameState::new_two_player(42);
        let altar = create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Phyrexian Altar".to_string(),
            Zone::Battlefield,
        );
        let ability = make_phyrexian_altar_ability();
        Arc::make_mut(&mut state.objects.get_mut(&altar).unwrap().abilities).push(ability);

        let creature = spawn_creature_with_cost(
            &mut state,
            PlayerId(0),
            "Grizzly Bears",
            ManaCost::generic(2),
        );
        let lock = create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Cost Lock".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&lock)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantPayCost {
                who: ProhibitionScope::AllPlayers,
                cost: CostPaymentProhibition::Sacrifice {
                    filter: TargetFilter::Typed(TypedFilter::creature()),
                },
            }));

        let pending = PendingManaAbility {
            player: PlayerId(0),
            source_id: altar,
            ability_index: Some(0),
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: Some(ProductionOverride::SingleColor(ManaType::Black)),
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        };

        let result = handle_sacrifice_for_mana_ability(
            &mut state,
            1,
            &[creature],
            &pending,
            &[creature],
            &mut Vec::new(),
        );

        assert!(
            matches!(result, Ok(WaitingFor::Priority { .. })),
            "{result:?}"
        );
        assert_eq!(
            state.objects.get(&creature).unwrap().zone,
            Zone::Battlefield
        );
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Black), 0);
    }

    #[test]
    fn sacrifice_creature_mana_cost_can_use_creature_source_itself() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Thermopod".to_string(),
            Zone::Battlefield,
        );
        let ability = make_phyrexian_altar_ability();
        let obj = state.objects.get_mut(&source).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        Arc::make_mut(&mut obj.abilities).push(ability.clone());

        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            &mut state,
            source,
            PlayerId(0),
            0,
            &ability,
            &mut events,
            ManaAbilityResume::Priority,
            Some(ProductionOverride::SingleColor(ManaType::Red)),
        )
        .expect("creature source should be eligible to pay its own sacrifice-a-creature cost");

        let pending = match waiting {
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                count,
                choices: permanents,
                resume:
                    CostResume::ManaAbility {
                        mana_ability: pending_mana_ability,
                    },
                ..
            } => {
                assert_eq!(count, 1);
                assert_eq!(permanents, vec![source]);
                pending_mana_ability
            }
            other => panic!("expected PayCost Sacrifice (mana ability), got {other:?}"),
        };

        let result = handle_sacrifice_for_mana_ability(
            &mut state,
            1,
            &[source],
            &pending,
            &[source],
            &mut events,
        )
        .expect("source creature should be sacrificed and produce mana");

        assert!(matches!(
            result,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        ));
        assert_eq!(state.objects.get(&source).unwrap().zone, Zone::Graveyard);
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
    }

    /// (a) Sacrificing a 3-mana-value creature gives 4 mana from Food Chain.
    #[test]
    fn food_chain_exiles_three_mana_value_creature_produces_four_mana() {
        let mut state = GameState::new_two_player(42);
        let chain = create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Food Chain".to_string(),
            Zone::Battlefield,
        );
        // Stash the food-chain ability so the dispatch can find it by index.
        Arc::make_mut(&mut state.objects.get_mut(&chain).unwrap().abilities)
            .push(make_food_chain_ability());

        // 3-MV creature: cost {2}{G}.
        let three_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        };
        let creature =
            spawn_creature_with_cost(&mut state, PlayerId(0), "Grizzly Bears", three_cost);

        // Player picks the creature to exile via the resume handler.
        let pending = PendingManaAbility {
            player: PlayerId(0),
            source_id: chain,
            ability_index: Some(0),
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: Some(ProductionOverride::SingleColor(ManaType::Green)),
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        };
        let mut events = Vec::new();
        let _ = handle_exile_for_mana_ability(
            &mut state,
            1,
            &[creature],
            &pending,
            &[creature],
            &mut events,
        )
        .expect("food chain exile handler must accept the chosen creature");

        // 1 plus mana value of {2}{G} = 4 mana.
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Green),
            4,
            "Food Chain must produce 4 green mana for a 3-MV exiled creature"
        );
        // Creature is now in exile.
        assert_eq!(
            state.objects.get(&creature).unwrap().zone,
            Zone::Exile,
            "Exiled creature must be in the exile zone after cost is paid"
        );
    }

    /// (b) Exiling a 0-mana-value creature gives 1 mana (offset = 1).
    #[test]
    fn food_chain_exiles_zero_mana_value_creature_produces_one_mana() {
        let mut state = GameState::new_two_player(42);
        let chain = create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Food Chain".to_string(),
            Zone::Battlefield,
        );
        Arc::make_mut(&mut state.objects.get_mut(&chain).unwrap().abilities)
            .push(make_food_chain_ability());

        // 0-MV creature (Memnite-style): no shards, no generic.
        let zero_cost = ManaCost::Cost {
            shards: vec![],
            generic: 0,
        };
        let creature = spawn_creature_with_cost(&mut state, PlayerId(0), "Memnite", zero_cost);

        let pending = PendingManaAbility {
            player: PlayerId(0),
            source_id: chain,
            ability_index: Some(0),
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: Some(ProductionOverride::SingleColor(ManaType::Red)),
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        };
        let mut events = Vec::new();
        let _ = handle_exile_for_mana_ability(
            &mut state,
            1,
            &[creature],
            &pending,
            &[creature],
            &mut events,
        )
        .expect("food chain exile handler must accept the 0-MV creature");

        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Red),
            1,
            "Food Chain must produce 1 red mana for a 0-MV exiled creature"
        );
    }

    /// (c) Burnt-Offering / Metamorphosis class — an `AbilityResolution`
    /// stamped with a captured mana value resolves
    /// `ObjectManaValue { CostPaidObject }` to that value at production time.
    #[test]
    fn cost_paid_object_resolves_via_resolved_ability_field() {
        use crate::game::quantity::resolve_quantity_with_targets;
        use crate::types::ability::{CostPaidObjectSnapshot, ObjectScope, QuantityRef};

        let state = GameState::new_two_player(42);
        let mut ability = ResolvedAbility::new(
            Effect::Mana {
                produced: ManaProduction::AnyCombination {
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectManaValue {
                            scope: ObjectScope::CostPaidObject,
                        },
                    },
                    color_options: vec![ManaColor::Black, ManaColor::Red],
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
            Vec::new(),
            ObjectId(1),
            PlayerId(0),
        );
        let mut paid = crate::game::game_object::GameObject::new(
            ObjectId(99),
            CardId(99),
            PlayerId(0),
            "Paid Creature".to_string(),
            Zone::Battlefield,
        );
        paid.mana_cost = crate::types::mana::ManaCost::generic(5);
        ability.set_cost_paid_object_recursive(CostPaidObjectSnapshot {
            resolution_read_zone: None,
            cost_origin: Default::default(),
            object_id: paid.id,
            lki: paid.snapshot_for_mana_spent(),
            incarnation: 0,
        });

        let resolved = resolve_quantity_with_targets(
            &state,
            &QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject,
                },
            },
            &ability,
        );
        assert_eq!(
            resolved, 5,
            "CostPaidObject must resolve to the captured mana value"
        );
    }

    /// Resolver returns 0 when no cost-paid object snapshot is in scope —
    /// regression guard that avoids spurious mana production for unrelated
    /// abilities.
    #[test]
    fn cost_paid_object_returns_zero_without_snapshot() {
        use crate::game::quantity::resolve_quantity_with_targets;
        use crate::types::ability::{ObjectScope, QuantityRef};

        let state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Green],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
            Vec::new(),
            ObjectId(1),
            PlayerId(0),
        );
        // No `set_cost_paid_object_recursive` — field stays None.

        let resolved = resolve_quantity_with_targets(
            &state,
            &QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject,
                },
            },
            &ability,
        );
        assert_eq!(
            resolved, 0,
            "CostPaidObject must return 0 when no snapshot was captured"
        );
    }

    /// Food Chain mana carries `ManaSpendRestriction::SpellType("Creature")`
    /// so the produced mana cannot pay non-creature spell costs.
    #[test]
    fn food_chain_mana_is_creature_spell_only() {
        let mut state = GameState::new_two_player(42);
        let chain = create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Food Chain".to_string(),
            Zone::Battlefield,
        );
        Arc::make_mut(&mut state.objects.get_mut(&chain).unwrap().abilities)
            .push(make_food_chain_ability());

        let three_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        };
        let creature =
            spawn_creature_with_cost(&mut state, PlayerId(0), "Grizzly Bears", three_cost);

        let pending = PendingManaAbility {
            player: PlayerId(0),
            source_id: chain,
            ability_index: Some(0),
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: Some(ProductionOverride::SingleColor(ManaType::Green)),
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        };
        let mut events = Vec::new();
        let _ = handle_exile_for_mana_ability(
            &mut state,
            1,
            &[creature],
            &pending,
            &[creature],
            &mut events,
        )
        .expect("food chain exile handler must accept the chosen creature");

        // Every produced unit must carry the SpellType("Creature") restriction.
        let pool = &state.players[0].mana_pool;
        assert_eq!(pool.total(), 4);
        for unit in pool.units() {
            assert_eq!(
                unit.restrictions,
                vec![crate::types::mana::ManaRestriction::OnlyForSpellType(
                    "Creature".to_string()
                )],
                "Food Chain mana must carry the Creature spell-type restriction"
            );
        }
    }

    /// CR 602.5: the mana-ability executor must reject submissions that violate
    /// an active `CantActivateDuring` static, not only the legal-action filter.
    /// Discriminating end-to-end test against the City of Solitude class: a
    /// hostile/buggy client submitting `activate_mana_ability` directly must
    /// receive `EngineError::ActionNotAllowed`.
    #[test]
    fn city_of_solitude_rejects_mana_ability_at_executor() {
        use crate::types::statics::{ActivationExemption, CastingProhibitionCondition};

        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        let p1 = PlayerId(1);
        state.active_player = p0;
        state.phase = Phase::PreCombatMain;

        // P0 controls a City of Solitude analogue (AllPlayers / NotDuringAffectedPlayersTurn
        // / exemption: None — per the 2009-10-01 ruling).
        let prohibitor = create_object(
            &mut state,
            CardId(1),
            p0,
            "City of Solitude".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&prohibitor)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantActivateDuring {
                who: ProhibitionScope::AllPlayers,
                when: CastingProhibitionCondition::NotDuringAffectedPlayersTurn,
                exemption: ActivationExemption::None,
            }));

        // P1 controls a Forest-like permanent with a tap-for-green mana ability.
        let forest = create_object(
            &mut state,
            CardId(2),
            p1,
            "Forest".to_string(),
            Zone::Battlefield,
        );
        let mana_ability = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Green],
            contribution: ManaContribution::Base,
        });
        Arc::make_mut(&mut state.objects.get_mut(&forest).unwrap().abilities)
            .push(mana_ability.clone());

        // On P0's turn, P1 attempts to activate the mana ability directly through
        // the executor. The CR 602.5 gate at the top of `activate_mana_ability`
        // must reject before any cost is paid or mana is produced.
        let mut events = Vec::new();
        let err = activate_mana_ability(
            &mut state,
            forest,
            p1,
            0,
            &mana_ability,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .expect_err("City of Solitude must reject P1's mana ability at the executor on P0's turn");
        assert!(
            matches!(err, EngineError::ActionNotAllowed(_)),
            "expected ActionNotAllowed, got {err:?}"
        );
        // No mana was produced and the ability source was not tapped.
        assert_eq!(state.players[1].mana_pool.total(), 0);
        assert!(!state.objects.get(&forest).unwrap().tapped);
        assert!(events.is_empty());
    }

    /// Perf-gate correctness (`ManaActivationGates`, Fix A): when a
    /// CantActivateDuring (City of Solitude class) static is present the hoisted
    /// gate flag is set, so the per-source readiness scan must still run and
    /// report the mana ability UNAVAILABLE. Exercises the `gate=true` arm of
    /// `mana_ability_ready_without_simulation_gated` that the board-global mana
    /// display sweep depends on — without this the fast tests only cover the
    /// `gate=false` (no-prohibition) arm.
    #[test]
    fn can_activate_mana_ability_now_respects_cant_activate_during_via_gate() {
        use crate::types::statics::{ActivationExemption, CastingProhibitionCondition};

        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        let p1 = PlayerId(1);
        state.active_player = p0; // NOT p1's turn
        state.phase = Phase::PreCombatMain;

        // P0 controls a City of Solitude analogue (AllPlayers /
        // NotDuringAffectedPlayersTurn / exemption: None).
        let prohibitor = create_object(
            &mut state,
            CardId(1),
            p0,
            "City of Solitude".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&prohibitor)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantActivateDuring {
                who: ProhibitionScope::AllPlayers,
                when: CastingProhibitionCondition::NotDuringAffectedPlayersTurn,
                exemption: ActivationExemption::None,
            }));

        let forest = create_object(
            &mut state,
            CardId(2),
            p1,
            "Forest".to_string(),
            Zone::Battlefield,
        );
        let mana_ability = make_mana_ability(ManaProduction::Fixed {
            colors: vec![ManaColor::Green],
            contribution: ManaContribution::Base,
        });
        Arc::make_mut(&mut state.objects.get_mut(&forest).unwrap().abilities)
            .push(mana_ability.clone());

        // gate=true arm: prohibition exists → scan runs → unavailable on P0's turn.
        assert!(
            !can_activate_mana_ability_now(&state, p1, forest, 0, &mana_ability),
            "City of Solitude must make P1's mana ability unavailable on P0's turn (gate=true)"
        );

        // Control: on the affected player's own turn the prohibition lifts.
        state.active_player = p1;
        assert!(
            can_activate_mana_ability_now(&state, p1, forest, 0, &mana_ability),
            "on the affected player's own turn the mana ability is available again"
        );
    }

    // ---------------------------------------------------------------
    // Standalone RemoveCounter mana ability (Pentad Prism class)
    // ---------------------------------------------------------------

    /// Pentad Prism: `Remove a charge counter from ~: Add one mana of any color.`
    /// The cost is a bare `RemoveCounter` (NOT inside `Composite`).
    fn make_pentad_prism(state: &mut GameState, player: PlayerId) -> ObjectId {
        let prism = create_object(
            state,
            CardId(8100),
            player,
            "Pentad Prism".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&prism).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Artifact);
        let charge_key = crate::types::counter::parse_counter_type("charge");
        obj.counters_mut(Reader::Outside).insert(charge_key, 2);

        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Fixed { value: 1 },
                    color_options: vec![
                        ManaColor::White,
                        ManaColor::Blue,
                        ManaColor::Black,
                        ManaColor::Red,
                        ManaColor::Green,
                    ],
                    contribution: ManaContribution::Base,
                },
                restrictions: Vec::new(),
                grants: Vec::new(),
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::RemoveCounter {
            count: 1,
            counter_type: CounterMatch::OfType(CounterType::Generic("charge".to_string())),
            target: None,
            selection: crate::types::ability::CounterCostSelection::SingleObject,
        });
        Arc::make_mut(&mut obj.abilities).push(ability);
        prism
    }

    #[test]
    fn standalone_remove_counter_mana_ability_activates() {
        use crate::types::counter::CounterType;

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let prism = make_pentad_prism(&mut state, player);

        let def = state
            .objects
            .get(&prism)
            .unwrap()
            .abilities
            .first()
            .cloned()
            .unwrap();

        // Readiness must pass — the prism has charge counters.
        assert!(
            can_activate_mana_ability_now(&state, player, prism, 0, &def),
            "Pentad Prism must be activatable with charge counters"
        );

        // Activate: produce blue mana.
        let mut events = Vec::new();
        resolve_mana_ability(
            &mut state,
            prism,
            player,
            &def,
            &mut events,
            Some(ProductionOverride::SingleColor(ManaType::Blue)),
        )
        .expect("Standalone RemoveCounter mana ability must not fail");

        // One blue mana in pool.
        assert_eq!(
            state.players[player.0 as usize]
                .mana_pool
                .count_color(ManaType::Blue),
            1,
        );
        // One charge counter removed (2 → 1).
        let remaining = state
            .objects
            .get(&prism)
            .unwrap()
            .counters(Reader::Outside)
            .get(&CounterType::Generic("charge".to_string()))
            .copied()
            .unwrap_or(0);
        assert_eq!(remaining, 1);
        // Source is NOT tapped (no tap cost).
        assert!(
            !state.objects.get(&prism).unwrap().tapped,
            "Pentad Prism must not be tapped — cost is only RemoveCounter"
        );
    }

    #[test]
    fn standalone_remove_counter_mana_ability_unpayable_without_counters() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        let prism = make_pentad_prism(&mut state, player);

        // Remove all charge counters.
        state
            .objects
            .get_mut(&prism)
            .unwrap()
            .counters_mut(Reader::Outside)
            .clear();

        let def = state
            .objects
            .get(&prism)
            .unwrap()
            .abilities
            .first()
            .cloned()
            .unwrap();

        // Readiness must fail — no counters to remove.
        assert!(
            !can_activate_mana_ability_now(&state, player, prism, 0, &def),
            "Pentad Prism must not be activatable without charge counters"
        );
    }

    /// Issue #6494 (shared seam): `casting::find_non_self_discard` is the SOLE
    /// detector for FromHand discard cost legs and no longer filters by selection
    /// mode — it returns the `CardSelectionMode` for BOTH `Chosen` and `Random`
    /// legs (and recurses into `Composite`, e.g. Lion's Eye Diamond's shape). The
    /// mana path's only divergence from the casting/activation path is the explicit
    /// `Chosen` gate in `discard_cost_choice`, which routes accepted legs through
    /// the shared `resolve_non_self_discard_requirement` authority so the zero-count
    /// auto-pay + payability rules live in one place.
    ///
    /// Revert-sensitive: fails if `find_non_self_discard` re-adds a selection filter
    /// (the `Random` assertions go `None`), or if `discard_cost_choice` drops its
    /// `Chosen` gate (the `Random` leg would then surface an interactive selection).
    #[test]
    fn find_non_self_discard_is_sole_detector_mana_path_gates_on_chosen() {
        use crate::types::ability::{CardSelectionMode, DiscardSelfScope};

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        // One card in hand so a `Chosen` discard resolves to an interactive selection.
        let card = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Card".to_string(),
            Zone::Hand,
        );

        let discard_leg = |selection| AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection,
            self_scope: DiscardSelfScope::FromHand,
        };
        let chosen_leg = discard_leg(CardSelectionMode::Chosen);
        let random_leg = discard_leg(CardSelectionMode::Random);
        // LED-shaped composite: the Chosen discard leg lives beside a self-sacrifice.
        let chosen_in_composite = AbilityCost::Composite {
            costs: vec![
                chosen_leg.clone(),
                AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            ],
        };

        // Sole detector: reports the selection mode for BOTH variants (no selection
        // filter), including inside a Composite.
        let detect = crate::game::casting::find_non_self_discard;
        assert!(matches!(
            detect(&chosen_leg),
            Some((_, _, CardSelectionMode::Chosen))
        ));
        assert!(matches!(
            detect(&chosen_in_composite),
            Some((_, _, CardSelectionMode::Chosen))
        ));
        assert!(matches!(
            detect(&random_leg),
            Some((_, _, CardSelectionMode::Random))
        ));

        // Mana selection gate: only a Chosen leg surfaces an interactive discard,
        // and it does so through the shared resolver (Some((1, [card]))).
        let ability = |cost| {
            make_mana_ability(ManaProduction::Fixed {
                colors: vec![],
                contribution: ManaContribution::Base,
            })
            .cost(cost)
        };
        match discard_cost_choice(&state, PlayerId(0), source, &ability(chosen_in_composite)) {
            Some((count, cards)) => {
                assert_eq!(count, 1);
                assert_eq!(cards, vec![card]);
            }
            None => panic!("Chosen FromHand discard with a card in hand must surface a selection"),
        }
        // A non-Chosen (Random) FromHand discard is not a mid-activation card
        // selection: the gate returns None even though the sole detector matched it.
        assert!(discard_cost_choice(&state, PlayerId(0), source, &ability(random_leg)).is_none());
    }

    fn ledger_event(source_id: u64) -> GameEvent {
        GameEvent::EffectResolved {
            kind: crate::types::ability::EffectKind::NoOp,
            source_id: ObjectId(source_id),
            subject: None,
        }
    }

    #[test]
    fn nested_mana_cursor_starts_with_empty_frame_local_ledger() {
        let mut parent_cursor = mana_ability_cost_cursor(
            &None,
            &HashSet::new(),
            None,
            ManaAbilityCostResolutionMode::AutoResolved,
            None,
        );
        parent_cursor.deferred_cost_events.push(ledger_event(1));
        let parent = ManaAbilityCostParent {
            pending: Box::new(pending_for(ObjectId(10))),
            cursor: Box::new(parent_cursor),
            lifecycle: ManaAbilityCostParentLifecycle::Synchronous,
            current_action_event_start: 0,
        };

        let child = mana_ability_cost_cursor(
            &None,
            &HashSet::new(),
            None,
            ManaAbilityCostResolutionMode::AutoResolved,
            Some(&parent),
        );

        assert!(child.deferred_cost_events.is_empty());
        assert_eq!(
            child
                .parent
                .as_deref()
                .expect("child must retain its parent snapshot")
                .cursor
                .deferred_cost_events,
            [ledger_event(1)]
        );
    }

    #[test]
    fn suspended_child_ledger_extends_parent_without_loss_or_overwrite() {
        let mut parent = mana_ability_cost_cursor(
            &None,
            &HashSet::new(),
            None,
            ManaAbilityCostResolutionMode::AutoResolved,
            None,
        );
        parent.deferred_cost_events = vec![ledger_event(1), ledger_event(2)];
        let mut child = mana_ability_cost_cursor(
            &None,
            &HashSet::new(),
            None,
            ManaAbilityCostResolutionMode::AutoResolved,
            None,
        );
        child.deferred_cost_events = vec![ledger_event(3)];

        append_suspended_child_cost_events(&mut parent, &mut child, &[ledger_event(4)]);

        assert_eq!(
            parent.deferred_cost_events,
            [
                ledger_event(1),
                ledger_event(2),
                ledger_event(3),
                ledger_event(4)
            ]
        );
        assert!(child.deferred_cost_events.is_empty());
    }

    #[test]
    fn repeated_pause_transfer_preserves_local_suffix_boundary() {
        let mut active_cursor = mana_ability_cost_cursor(
            &None,
            &HashSet::new(),
            None,
            ManaAbilityCostResolutionMode::AutoResolved,
            None,
        );
        active_cursor.deferred_cost_events = vec![ledger_event(5), ledger_event(8)];
        active_cursor.current_action_deferred_start = 1;
        let mut state = GameState::new_two_player(42);
        state.pending_cost_move_resume = Some(PendingCostMoveResume::ManaAbilityPayment {
            pending: Box::new(pending_for(ObjectId(10))),
            cursor: active_cursor,
        });

        defer_cost_events_into_active_mana_root(
            &mut state,
            vec![ledger_event(1), ledger_event(2)],
            &[ledger_event(7), ledger_event(8)],
        );

        let Some(PendingCostMoveResume::ManaAbilityPayment { cursor, .. }) =
            state.pending_cost_move_resume.as_ref()
        else {
            panic!("expected active mana root");
        };
        assert_eq!(
            cursor.deferred_cost_events,
            [
                ledger_event(5),
                ledger_event(1),
                ledger_event(2),
                ledger_event(7),
                ledger_event(8)
            ]
        );
        assert_eq!(cursor.current_action_deferred_start, 4);
    }

    fn synchronous_parent_at(start: usize, ledger: Vec<GameEvent>) -> ManaAbilityCostParent {
        let mut cursor = mana_ability_cost_cursor(
            &None,
            &HashSet::new(),
            None,
            ManaAbilityCostResolutionMode::AutoResolved,
            None,
        );
        cursor.deferred_cost_events = ledger;
        ManaAbilityCostParent {
            pending: Box::new(pending_for(ObjectId(10))),
            cursor: Box::new(cursor),
            lifecycle: ManaAbilityCostParentLifecycle::Synchronous,
            current_action_event_start: start,
        }
    }

    /// CR 603.2 + CR 603.3b: The prepared child-facing snapshot owns the live
    /// parent frame's current unscanned suffix, while the live parent cursor is
    /// never mutated. A synchronous child that drops the snapshot therefore
    /// leaves exactly one representation of those events — the reducer vector.
    #[test]
    fn prepared_parent_snapshot_carries_current_suffix_without_mutating_live_parent() {
        let parent = synchronous_parent_at(0, Vec::new());
        let events = vec![ledger_event(1), ledger_event(2)];

        let prepared = parent_snapshot_with_current_cost_events(&parent, &events);

        assert_eq!(
            prepared.cursor.deferred_cost_events,
            [ledger_event(1), ledger_event(2)],
            "prepared snapshot must carry the parent's current unscanned suffix"
        );
        assert!(
            parent.cursor.deferred_cost_events.is_empty(),
            "the live parent cursor must not be mutated by preparation"
        );

        let child = mana_ability_cost_cursor(
            &None,
            &HashSet::new(),
            None,
            ManaAbilityCostResolutionMode::AutoResolved,
            Some(&prepared),
        );
        assert!(
            child.deferred_cost_events.is_empty(),
            "a nested child's top-level ledger starts empty"
        );
        assert_eq!(
            child
                .parent
                .as_deref()
                .expect("child retains its prepared parent")
                .cursor
                .deferred_cost_events,
            [ledger_event(1), ledger_event(2)]
        );
    }

    /// CR 603.2 + CR 603.3b: Preparation runs at every child entry from the
    /// unchanged ephemeral parent, so a later child sees the parent's own prefix
    /// plus every earlier synchronously completed sibling exactly once. Extending
    /// a previously prepared snapshot instead would double-append the prefix.
    #[test]
    fn later_child_snapshot_includes_earlier_synchronous_sibling_events_once() {
        let parent = synchronous_parent_at(0, Vec::new());
        let mut events = vec![ledger_event(1)];

        let first = parent_snapshot_with_current_cost_events(&parent, &events);
        assert_eq!(first.cursor.deferred_cost_events, [ledger_event(1)]);

        // The first child completed synchronously and emitted its own event.
        events.push(ledger_event(2));
        let second = parent_snapshot_with_current_cost_events(&parent, &events);

        assert_eq!(
            second.cursor.deferred_cost_events,
            [ledger_event(1), ledger_event(2)],
            "a later child prepares from the unchanged ephemeral parent, not from an earlier snapshot"
        );
    }

    /// CR 603.2 + CR 603.3b: The parent frame's own `cost_event_start` is the
    /// marker, so a parent that already scanned an earlier prefix contributes
    /// only its unscanned suffix to the child snapshot.
    #[test]
    fn prepared_parent_snapshot_starts_at_the_parent_frame_marker() {
        let parent = synchronous_parent_at(1, Vec::new());
        let events = vec![ledger_event(1), ledger_event(2), ledger_event(3)];

        let prepared = parent_snapshot_with_current_cost_events(&parent, &events);

        assert_eq!(
            prepared.cursor.deferred_cost_events,
            [ledger_event(2), ledger_event(3)]
        );
    }

    /// CR 603.2 + CR 603.3b: A pause makes the prepared prefix durable, so the
    /// ephemeral marker is never consulted again and is deliberately not
    /// serialized. Round-tripping a suspended parent keeps the prefix while the
    /// marker resets to its default.
    #[test]
    fn suspended_parent_prefix_survives_serde_while_marker_is_skipped() {
        let mut parent = synchronous_parent_at(0, Vec::new());
        parent = parent_snapshot_with_current_cost_events(&parent, &[ledger_event(1)]);
        parent.lifecycle = ManaAbilityCostParentLifecycle::Suspended;
        parent.current_action_event_start = 7;

        let json = serde_json::to_string(&parent).expect("serialize suspended parent");
        assert!(
            !json.contains("current_action_event_start"),
            "the ephemeral marker must not be serialized: {json}"
        );
        let restored: ManaAbilityCostParent =
            serde_json::from_str(&json).expect("deserialize suspended parent");

        assert_eq!(
            restored.cursor.deferred_cost_events,
            [ledger_event(1)],
            "the durable prefix must survive suspension"
        );
        assert_eq!(restored.current_action_event_start, 0);
        assert!(matches!(
            restored.lifecycle,
            ManaAbilityCostParentLifecycle::Suspended
        ));
    }

    /// CR 107.3a + CR 605.1a — the mana-ability cost-APPLICATION loop bound.
    ///
    /// `pay_mana_ability_cost_with_choices`'s `TapCreatures` arm used to loop
    /// `0..requirement.fixed_count()`, i.e. `0..u32::MAX` for a "Tap X untapped
    /// … you control" cost. It drained the player's (small) real selection, then
    /// asked the exhausted iterator for one more tapper and failed with
    /// "Missing tapped creature selection for mana ability" — so an X-sentinel
    /// mana ability could never be paid, regardless of the registration and
    /// completion fixes.
    ///
    /// This is a direct-call test because the function is private to this
    /// module; `casting_tests.rs` is `game::casting::tests`, a SIBLING of
    /// `mana_abilities`, and Rust privacy puts this target out of its reach.
    ///
    /// REVERT-PROBE: restore `requirement.fixed_count()` as the loop bound ⇒
    /// `x_sentinel_loop_bound_uses_the_announced_x` fails with the
    /// "Missing tapped creature selection" error, while the `Fixed` sibling
    /// below still passes (proving the fix is scoped to the sentinel shape).
    mod x_sentinel_mana_ability_cost_application {
        use super::*;
        use crate::types::ability::TapCreaturesRequirement;

        /// Two untapped creatures the caller can offer as tappers, plus a
        /// battlefield source, on a fresh two-player state.
        fn fixture() -> (GameState, ObjectId, Vec<ObjectId>) {
            let mut state = GameState::new_two_player(42);
            let player = PlayerId(0);
            state.active_player = player;
            state.priority_player = player;
            state.waiting_for = WaitingFor::Priority { player };
            let source = create_object(
                &mut state,
                CardId(9_701),
                player,
                "Hazel fixture".to_string(),
                Zone::Battlefield,
            );
            let tappers: Vec<ObjectId> = (0..2)
                .map(|i| {
                    let id = create_object(
                        &mut state,
                        CardId(9_710 + i),
                        player,
                        format!("Token {i}"),
                        Zone::Battlefield,
                    );
                    let obj = state.objects.get_mut(&id).unwrap();
                    obj.card_types.core_types.push(CoreType::Creature);
                    obj.set_power(Some(1));
                    obj.set_toughness(Some(1));
                    obj.tapped = false;
                    obj.summoning_sick = false;
                    id
                })
                .collect();
            (state, source, tappers)
        }

        fn pay(
            state: &mut GameState,
            source: ObjectId,
            requirement: TapCreaturesRequirement,
            tappers: &[ObjectId],
            chosen_x: Option<u32>,
        ) -> Result<ManaAbilityCostComponentProgress, EngineError> {
            let cost = Some(AbilityCost::TapCreatures {
                requirement,
                filter: TargetFilter::Typed(crate::types::ability::TypedFilter::creature()),
                direction: TapStateChange::Tap,
            });
            let cost = announced_mana_ability_cost(&cost, chosen_x);
            let mut tap_iter = tappers.iter().copied();
            let mut discards = std::iter::empty();
            let mut sacrificed = std::iter::empty();
            pay_mana_ability_cost_with_choices(
                state,
                source,
                PlayerId(0),
                Some(0),
                &cost,
                cost.as_ref(),
                &mut Vec::new(),
                &mut tap_iter,
                &mut discards,
                &mut sacrificed,
                None,
                &[],
                None,
                &mut None,
                chosen_x,
                &HashSet::new(),
                None,
                None,
            )
        }

        /// The discriminator: an X-sentinel cost must consume exactly the
        /// announced X (bound at selection completion by
        /// `handle_tap_creatures_for_mana_ability`), not the raw `u32::MAX`.
        #[test]
        fn x_sentinel_loop_bound_uses_the_announced_x() {
            let (mut state, source, tappers) = fixture();
            // Positive reach guard: this really is the sentinel shape, so the
            // test cannot silently degrade into the `Fixed` branch.
            let requirement = TapCreaturesRequirement::AnnouncedX;
            assert_eq!(
                requirement.selection_mode(),
                None,
                "reach guard: the fixture must be the X-sentinel shape"
            );

            pay(&mut state, source, requirement, &tappers, Some(2))
                .expect("CR 107.3a: the announced X (2) bounds the tap loop");
            assert!(
                tappers.iter().all(|id| state.objects[id].tapped),
                "both announced tappers must actually be tapped"
            );
        }

        /// A smaller announced X taps strictly fewer creatures, proving the bound
        /// tracks the announcement rather than the offered-iterator length.
        #[test]
        fn x_sentinel_loop_bound_taps_only_the_announced_count() {
            let (mut state, source, tappers) = fixture();
            pay(
                &mut state,
                source,
                TapCreaturesRequirement::AnnouncedX,
                &tappers,
                Some(1),
            )
            .expect("CR 107.3a: X=1 is a legal announcement");
            assert!(
                state.objects[&tappers[0]].tapped,
                "the first tapper is used"
            );
            assert!(
                !state.objects[&tappers[1]].tapped,
                "X=1 must not consume a second tapper"
            );
        }

        /// X=0 is a legal announcement and taps nothing at all (CR 107.3a).
        #[test]
        fn x_sentinel_loop_bound_accepts_zero() {
            let (mut state, source, tappers) = fixture();
            pay(
                &mut state,
                source,
                TapCreaturesRequirement::AnnouncedX,
                &[],
                Some(0),
            )
            .expect("CR 107.3a: X=0 is a legal announcement");
            assert!(
                tappers.iter().all(|id| !state.objects[id].tapped),
                "X=0 taps nothing"
            );
        }

        /// Hostile: an X-sentinel cost with NO announced X is a hard error rather
        /// than a silent fallback to some other count.
        #[test]
        fn x_sentinel_without_an_announced_x_is_an_error() {
            let (mut state, source, tappers) = fixture();
            let err = pay(
                &mut state,
                source,
                TapCreaturesRequirement::AnnouncedX,
                &tappers,
                None,
            )
            .expect_err("an unannounced X must not silently pick a count");
            let EngineError::InvalidAction(message) = &err else {
                panic!("expected an InvalidAction, got {err:?}");
            };
            assert!(
                message.contains("must have a bound count"),
                "the missing-X path must be what fired, got {message:?}"
            );
        }

        /// Sibling: the FIXED shape is untouched — it still consumes exactly
        /// `count` tappers, which is the pre-existing behavior for every non-X
        /// mana-ability tap cost (Grand Architect, Springleaf Drum).
        #[test]
        fn fixed_loop_bound_is_unchanged() {
            let (mut state, source, tappers) = fixture();
            pay(
                &mut state,
                source,
                TapCreaturesRequirement::count(1),
                &tappers,
                None,
            )
            .expect("a fixed `count: 1` tap cost consumes exactly one tapper");
            assert!(state.objects[&tappers[0]].tapped);
            assert!(
                !state.objects[&tappers[1]].tapped,
                "a `count: 1` cost must not consume a second tapper"
            );
        }

        /// CR 605.1a: an aggregate (Crew/Saddle/Teamwork) tap cost is never a
        /// mana-ability cost, and the exhaustive `match` on the selection mode
        /// keeps that refusal explicit rather than falling through.
        #[test]
        fn aggregate_shape_is_refused() {
            let (mut state, source, tappers) = fixture();
            let err = pay(
                &mut state,
                source,
                TapCreaturesRequirement::total_power_at_least(1),
                &tappers,
                Some(1),
            )
            .expect_err("CR 605.1a: an aggregate tap cost cannot fund a mana ability");
            assert!(
                matches!(err, EngineError::InvalidAction(_)),
                "expected an InvalidAction, got {err:?}"
            );
            assert!(
                tappers.iter().all(|id| !state.objects[id].tapped),
                "a refused aggregate cost must not tap anything"
            );
        }

        /// The cursor-ADVANCE sibling of [`aggregate_shape_is_refused`] above,
        /// which covers the cost-APPLICATION loop. Both arms must refuse the
        /// aggregate shape, and this one must refuse it with the message it
        /// carried before Unit 2 replaced `fixed_count().ok_or_else(..)` with an
        /// exhaustive `selection_mode()` match — byte-identical, so a
        /// maintainer reading the error in a log sees no change.
        ///
        /// Direct-call, and legitimately so: `advance_mana_ability_selection_cursor`
        /// is private to `game::mana_abilities` and this module is a DESCENDANT
        /// of it, so Rust privacy already grants the reach and no production
        /// visibility is widened for the assertion. The arm itself is dead code
        /// under `apply()` — `tap_creature_cost_choice`'s
        /// `requirement.fixed_count()?` refuses to register an aggregate tap
        /// cost — so there is no production entry point to drive instead, which
        /// is why this stays an exhaustiveness-guard assertion rather than a
        /// scenario test.
        ///
        /// REVERT-PROBE: alter the aggregate arm's message text, or drop the arm
        /// for a `_ => {}` wildcard (which advances by nothing and returns
        /// `Ok`) ⇒ the message assertion, or the `expect_err`, fails.
        #[test]
        fn aggregate_shape_is_refused_by_the_cursor_advance() {
            let aggregate = AbilityCost::TapCreatures {
                requirement: TapCreaturesRequirement::total_power_at_least(5),
                filter: TargetFilter::Typed(crate::types::ability::TypedFilter::creature()),
                direction: TapStateChange::Tap,
            };
            // Positive reach guard: the fixture really is the aggregate mode, so
            // this cannot silently assert against the `Fixed` or `VariableX` arm.
            let AbilityCost::TapCreatures { requirement, .. } = &aggregate else {
                unreachable!("the fixture above is a TapCreatures cost");
            };
            assert!(
                matches!(
                    requirement.selection_mode(),
                    Some(TapCreaturesSelectionMode::Aggregate(_))
                ),
                "reach guard: the fixture must be the aggregate selection mode"
            );
            let mut cursor = mana_ability_cost_cursor(
                &Some(aggregate.clone()),
                &HashSet::new(),
                None,
                ManaAbilityCostResolutionMode::Interactive,
                None,
            );
            let err = advance_mana_ability_selection_cursor(&mut cursor, &aggregate, None)
                .expect_err("an aggregate tap cost is never a valid mana-ability cost");
            let EngineError::InvalidAction(message) = &err else {
                panic!("an aggregate mana-ability tap cost must be an InvalidAction, got {err:?}");
            };
            assert_eq!(
                message, "Mana ability tap cost must have a bound count",
                "the Aggregate arm's message must be byte-identical to the pre-fix one",
            );
            assert_eq!(
                cursor.next_tapper, 0,
                "a refused aggregate advance must not move the cursor"
            );
        }
    }

    /// P3-U2 (CR 616.1 + CR 608.2c): a display-time read can run while a player
    /// orders replacements. Here P1 orders Hardened Scales and Doubling Season
    /// for Battlegrowth's +1/+1 counter on P1's Grizzly Bears, a choice CR 616.1
    /// gives to P1. Projecting Cheering Crowd's "that player may put a +1/+1
    /// counter on this creature." leaves that prompt unanswered: the Bears have
    /// no counter in any state the projection returns. Paired positive:
    /// answering the prompt puts 3 or 4 counters on them, by the order P1
    /// chooses.
    #[test]
    fn instruction_outcomes_leaves_a_parked_replacement_prompt_unanswered() {
        use crate::game::ability_utils::{
            build_resolved_from_def, build_resolved_from_def_with_targets,
        };
        use crate::game::scenario::P1;
        use crate::types::ability::{AbilityKind, TargetRef};

        // Verbatim Oracle text (MTGJSON). Grizzly Bears, the creature
        // Battlegrowth targets, has no rules text.
        const BATTLEGROWTH: &str = "Put a +1/+1 counter on target creature.";
        const CHEERING_CROWD: &str = "At the beginning of each player's first main phase, that \
             player may put a +1/+1 counter on this creature. If they do, they add {C} for each \
             counter on it.";
        const HARDENED_SCALES: &str = "If one or more +1/+1 counters would be put on a creature \
             you control, that many plus one +1/+1 counters are put on it instead.";
        const DOUBLING_SEASON: &str = "If an effect would create one or more tokens under your \
             control, it creates twice that many of those tokens instead.\nIf an effect would put \
             one or more counters on a permanent you control, it puts twice that many of those \
             counters on that permanent instead.";

        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let crowd = scenario
            .add_creature_from_oracle(P0, "Cheering Crowd", 2, 2, CHEERING_CROWD)
            .id();
        scenario.add_enchantment_from_oracle(P1, "Hardened Scales", HARDENED_SCALES);
        scenario.add_enchantment_from_oracle(P1, "Doubling Season", DOUBLING_SEASON);
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let battlegrowth = scenario
            .add_spell_to_hand_from_oracle(P1, "Battlegrowth", true, BATTLEGROWTH)
            .id();
        let mut runner = scenario.build();
        // Battlegrowth's +1/+1 counter on the Bears parks P1's CR 616.1
        // ordering prompt.
        let spell = runner.state().objects[&battlegrowth]
            .abilities
            .iter()
            .find(|ability| ability.kind == AbilityKind::Spell)
            .expect("reach-guard: Battlegrowth has its spell ability");
        assert!(
            matches!(
                *spell.effect,
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: 1 },
                    ..
                }
            ),
            "reach-guard: Battlegrowth puts one +1/+1 counter"
        );
        let put_counter = build_resolved_from_def_with_targets(
            spell,
            battlegrowth,
            P1,
            vec![TargetRef::Object(bears)],
        );
        crate::game::effects::resolve_ability_chain(
            runner.state_mut(),
            &put_counter,
            &mut Vec::new(),
            0,
        )
        .expect("reach-guard: the counter instruction resolves up to P1's ordering prompt");
        let state = runner.state();
        let counters_on_bears = |game_state: &GameState| {
            game_state.objects[&bears]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0)
        };
        assert!(
            state.pending_replacement.is_some()
                && matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. })
                && counters_on_bears(state) == 0,
            "reach-guard: P1's ordering prompt is parked and no counter has landed"
        );
        // Compare the actual parked signature with a nested execute carrier.
        let signature = |present: bool| {
            use crate::types::ability::{AbilityDefinition, PrintedClause, PrintedProducer};
            let mut probe = state.clone();
            let rid = probe.pending_replacement.as_ref().unwrap().candidates[0];
            let mut execute = AbilityDefinition::new(AbilityKind::Spell, Effect::NoOp);
            execute.printed_clause =
                crate::types::display_only::DisplayOnly::new(present.then(|| {
                    Box::new(PrintedClause {
                        face_name: "Sentinel".into(),
                        producer: PrintedProducer::Spell(0),
                        depth: 0,
                        fragment: "private".into(),
                    })
                }));
            probe
                .objects
                .get_mut(&rid.source)
                .unwrap()
                .replacement_definitions
                .get_mut_by_rid(rid)
                .unwrap()
                .execute = Some(Box::new(execute));
            replacement_prompt_signature(&probe).unwrap()
        };
        assert_ne!(
            signature(false),
            replacement_prompt_signature(state).unwrap()
        );
        assert_eq!(signature(false), signature(true));
        // CR 616.1: Hardened Scales first gives (1 + 1) x 2 counters, Doubling
        // Season first 1 x 2 + 1.
        let mut answered: Vec<u32> = settle_projected_replacements(state.clone())
            .iter()
            .map(counters_on_bears)
            .collect();
        answered.sort_unstable();
        assert_eq!(
            answered,
            vec![3, 4],
            "reach-guard: answering P1's prompt puts counters on the Bears"
        );
        let execute = state.objects[&crowd].trigger_definitions[0]
            .definition
            .execute
            .as_deref()
            .expect("reach-guard: Cheering Crowd's trigger has an effect");
        let instruction = build_resolved_from_def(execute, crowd, P0);
        let outcomes = instruction_outcomes(state, &instruction);
        assert!(
            !outcomes.is_empty(),
            "the projection returns the state its instruction leaves"
        );
        for outcome in &outcomes {
            assert_eq!(
                counters_on_bears(outcome),
                0,
                "CR 616.1: P1's ordering prompt is P1's to answer, not the projection's"
            );
        }
    }

    /// CR 605.1a + CR 115.6: Witch Engine (`{T}: Add {B}{B}{B}{B}. Target
    /// opponent gains control of this creature.`) declares a target opponent in
    /// its `GiveControl` sub-ability, so `ActivateAbility` must route through
    /// `TargetSelection` / the stack rather than adding `{B}{B}{B}{B}` inline.
    #[test]
    fn witch_engine_routes_activate_ability_to_target_selection_not_inline_mana() {
        let witch_engine_def = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Black; 4],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(AbilityCost::Tap)
        .sub_ability(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GiveControl {
                target: TargetFilter::SelfRef,
                recipient: TargetFilter::Typed(TypedFilter {
                    controller: Some(ControllerRef::Opponent),
                    ..Default::default()
                }),
            },
        ));
        assert!(
            !is_mana_ability(&witch_engine_def),
            "CR 605.1a: Witch Engine must not classify as a mana ability"
        );

        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        let witch = create_object(
            &mut state,
            CardId(9901),
            PlayerId(0),
            "Witch Engine".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&witch).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.summoning_sick = false;
            Arc::make_mut(&mut obj.abilities).push(witch_engine_def);
        }

        let res = crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: witch,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("Witch Engine activation enters target selection");
        assert!(
            matches!(res.waiting_for, WaitingFor::TargetSelection { .. }),
            "CR 605.1a: targeted Witch Engine activation must prompt for target selection, got {:?}",
            res.waiting_for
        );
        assert_eq!(
            state.players[0].mana_pool.count_color(ManaType::Black),
            0,
            "non-mana ability must not add {{B}}{{B}}{{B}}{{B}} inline before stack resolution"
        );

        // Printed positive witness: Llanowar Elves ("{T}: Add {G}.") routes inline.
        let mut elves_state =
            GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        let elves = create_object(
            &mut elves_state,
            CardId(9902),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = elves_state.objects.get_mut(&elves).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.summoning_sick = false;
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![ManaColor::Green],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Tap),
            );
        }
        let elves_res = crate::game::engine::apply_as_current(
            &mut elves_state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: elves,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("Llanowar Elves mana ability resolves inline");
        assert!(
            matches!(elves_res.waiting_for, WaitingFor::Priority { .. }),
            "CR 605.3b: Llanowar Elves must return directly to Priority, got {:?}",
            elves_res.waiting_for
        );
        assert_eq!(
            elves_state.players[0]
                .mana_pool
                .count_color(ManaType::Green),
            1,
            "CR 605.3b: Llanowar Elves adds {{G}} immediately"
        );

        // Synthetic ablation of Witch Engine without GiveControl: {T}: Add {B}{B}{B}{B}
        // without the targeted GiveControl sub-ability routes inline.
        let mut inline_state =
            GameState::new(crate::types::format::FormatConfig::free_for_all(), 3, 42);
        let witch_ablation = create_object(
            &mut inline_state,
            CardId(9903),
            PlayerId(0),
            "Witch Engine (untargeted ablation)".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = inline_state.objects.get_mut(&witch_ablation).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.summoning_sick = false;
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![ManaColor::Black; 4],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Tap),
            );
        }
        let inline_res = crate::game::engine::apply_as_current(
            &mut inline_state,
            crate::types::actions::GameAction::ActivateAbility {
                source_id: witch_ablation,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        )
        .expect("untargeted mana ability resolves inline");
        assert!(
            matches!(inline_res.waiting_for, WaitingFor::Priority { .. }),
            "reach guard: untargeted mana ability returns directly to Priority, got {:?}",
            inline_res.waiting_for
        );
        assert_eq!(
            inline_state.players[0]
                .mana_pool
                .count_color(ManaType::Black),
            4,
            "reach guard: inline mana ability adds {{B}}{{B}}{{B}}{{B}} immediately"
        );
    }

    /// R10 Phase-1 building block: a mana-ability TapCreatures cost in the
    /// Untap direction delegates candidate selection to the shared casting
    /// authority — a tapped opponent land is eligible, an untapped opponent
    /// land and an own tapped land are not — and its payment untaps through the
    /// shared untap action. Benthic Explorers' cost shape is parsed verbatim
    /// at the parser layer; its full effect lowering is covered by the
    /// integration suite, so this unit pins only the cost transport/payment
    /// authority.
    #[test]
    fn mana_ability_untap_cost_choice_selects_tapped_opponent_land_and_untaps() {
        use crate::types::ability::{
            ControllerRef, TapCreaturesRequirement, TapStateChange, TargetFilter, TypeFilter,
            TypedFilter,
        };
        use crate::types::mana::ManaColor;
        use crate::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario.add_creature(P0, "Benthic Fixture", 1, 1).id();
        let opp_land = scenario.add_basic_land(crate::game::scenario::P1, ManaColor::Blue);
        let opp_land_untapped = scenario.add_basic_land(crate::game::scenario::P1, ManaColor::Blue);
        let own_land = scenario.add_basic_land(P0, ManaColor::Green);
        let mut runner = scenario.build();
        for id in [opp_land, own_land] {
            runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
        }
        let filter: TargetFilter = TypedFilter::new(TypeFilter::Land)
            .controller(ControllerRef::Opponent)
            .into();
        let cost = Some(AbilityCost::TapCreatures {
            requirement: TapCreaturesRequirement::count(1),
            filter: filter.clone(),
            direction: TapStateChange::Untap,
        });
        let (min, max, choices, mode, direction) =
            tap_creature_cost_choice(runner.state(), P0, source, None, &cost, &[])
                .expect("Untap mana-ability cost has a fixed selection choice");
        assert_eq!((min, max), (1, 1));
        assert_eq!(mode, TapCreaturesSelectionMode::Fixed);
        assert_eq!(direction, TapStateChange::Untap);
        assert_eq!(choices, vec![opp_land]);
        assert!(!choices.contains(&opp_land_untapped));
        assert!(!choices.contains(&own_land));

        let mut events = Vec::new();
        tap_selected_creature_for_mana_cost(
            runner.state_mut(),
            source,
            P0,
            opp_land,
            &filter,
            None,
            false,
            TapStateChange::Untap,
            &mut events,
        )
        .expect("the selected tapped opponent land untaps as the mana cost");
        assert!(!runner.state().objects[&opp_land].tapped);
        assert!(events.iter().any(
            |event| matches!(event, crate::types::events::GameEvent::PermanentUntapped { object_id } if *object_id == opp_land)
        ));
        // Negative paired against the same positive payment: the untapped
        // opponent land is not a legal tapped cost resource.
        assert!(tap_selected_creature_for_mana_cost(
            runner.state_mut(),
            source,
            P0,
            opp_land_untapped,
            &filter,
            None,
            false,
            TapStateChange::Untap,
            &mut Vec::new(),
        )
        .is_err());
    }
}

#[cfg(test)]
mod untap_mana_ability_cost_tests {
    use super::*;
    use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, Effect, ManaContribution, ManaProduction, TapStateChange,
    };
    use crate::types::events::GameEvent;
    use crate::types::game_state::{CostResume, PayCostKind, WaitingFor};
    use crate::types::identifiers::ObjectId;
    use crate::types::mana::{ManaColor, ManaType, ManaUnit};
    use crate::types::phase::Phase;

    const BENTHIC_ORACLE: &str =
        "{T}, Untap a tapped land an opponent controls: Add one mana of any type that land could produce.";
    const BLOSSOMBIND_ORACLE: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature can't become untapped and can't have counters put on it.";
    const CRACKLEBURR_ORACLE: &str = "{U/R}{U/R}, {T}, Tap two untapped red creatures you control: This creature deals 3 damage to any target.\n{U/R}{U/R}, {Q}, Untap two tapped blue creatures you control: Return target creature to its owner's hand. ({Q} is the untap symbol.)";
    const JASPERA_SENTINEL_ORACLE: &str =
        "Reach\n{T}, Tap an untapped creature you control: Add one mana of any color.";

    /// The verbatim-parsed Benthic Explorers cost.
    fn benthic_cost() -> AbilityCost {
        let parsed = crate::parser::parse_oracle_text(
            BENTHIC_ORACLE,
            "Benthic Explorers",
            &[],
            &["Creature".to_string()],
            &["Merfolk".to_string(), "Scout".to_string()],
        );
        let cost = parsed
            .abilities
            .iter()
            .find_map(|ability| ability.cost.clone())
            .expect("Benthic Explorers' cost parses");
        assert!(
            matches!(
                &cost,
                AbilityCost::Composite { costs }
                    if costs.iter().any(|leg| matches!(
                        leg,
                        AbilityCost::TapCreatures {
                            direction: TapStateChange::Untap,
                            ..
                        }
                    ))
            ),
            "reach guard: verbatim Benthic cost parses a typed Untap leg, got {cost:?}"
        );
        cost
    }

    /// Benthic Explorers' complete real Oracle definition (cost + "that land
    /// could produce" production), not a made-up cost/effect pairing.
    fn benthic_mana_ability_fixture() -> AbilityDefinition {
        crate::parser::parse_oracle_text(
            BENTHIC_ORACLE,
            "Benthic Explorers",
            &[],
            &["Creature".to_string()],
            &["Merfolk".to_string(), "Scout".to_string()],
        )
        .abilities
        .into_iter()
        .find(is_mana_ability)
        .expect("Benthic Explorers parses its real mana ability")
    }

    fn crackleburr_q_cost() -> AbilityCost {
        let parsed = crate::parser::parse_oracle_text(
            CRACKLEBURR_ORACLE,
            "Crackleburr",
            &[],
            &["Creature".to_string()],
            &["Elemental".to_string()],
        );
        parsed
            .abilities
            .iter()
            .find_map(|ability| {
                let cost = ability.cost.clone()?;
                match &cost {
                    AbilityCost::Composite { costs }
                        if costs.iter().any(|leg| {
                            matches!(
                                leg,
                                AbilityCost::TapCreatures {
                                    direction: TapStateChange::Untap,
                                    ..
                                }
                            )
                        }) =>
                    {
                        Some(cost)
                    }
                    _ => None,
                }
            })
            .expect("Crackleburr's {Q} ability cost parses with a typed Untap leg")
    }

    fn set_tapped(runner: &mut GameRunner, id: ObjectId, tapped: bool) {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = tapped;
    }

    fn attach_aura(runner: &mut GameRunner, aura: ObjectId, host: ObjectId) {
        {
            let state = runner.state_mut();
            state.objects.get_mut(&host).unwrap().attachments.push(aura);
            state.objects.get_mut(&aura).unwrap().attached_to = Some(host.into());
        }
        crate::game::layers::flush_layers(runner.state_mut());
    }

    /// R10: the Untap branch of the shared mana-ability cost-choice authority
    /// delegates to the direction-aware candidate set: an opponent's tapped
    /// land is eligible while own tapped, opponent untapped, and prevented
    /// opponent lands are excluded.
    #[test]
    fn mana_ability_untap_cost_choice_selects_tapped_opponent_land() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_creature(P0, "Benthic Explorers", 2, 4)
            .with_ability_definition(benthic_mana_ability_fixture())
            .id();
        let opp_tapped = scenario.add_basic_land(P1, ManaColor::Blue);
        let opp_untapped = scenario.add_basic_land(P1, ManaColor::Red);
        let own_tapped = scenario.add_basic_land(P0, ManaColor::Green);
        let prevented = scenario
            .add_creature(P1, "Dryad Arbor", 1, 1)
            .with_subtypes(vec!["Forest", "Dryad"])
            .id();
        let aura = scenario
            .add_enchantment_from_oracle(P0, "Blossombind", BLOSSOMBIND_ORACLE)
            .id();
        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            let object = state.objects.get_mut(&prevented).unwrap();
            object
                .card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
            object
                .base_card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
        }
        for id in [opp_tapped, own_tapped, prevented] {
            set_tapped(&mut runner, id, true);
        }
        attach_aura(&mut runner, aura, prevented);

        let cost = Some(benthic_cost());
        let (min, max, choices, mode, direction) =
            tap_creature_cost_choice(runner.state(), P0, source, None, &cost, &[])
                .expect("parsed Benthic cost has a fixed Untap selection choice");
        assert_eq!((min, max), (1, 1));
        assert_eq!(mode, TapCreaturesSelectionMode::Fixed);
        assert_eq!(direction, TapStateChange::Untap);
        assert!(
            choices.contains(&opp_tapped),
            "the opponent's tapped land is offered, got {choices:?}"
        );
        assert!(
            !choices.contains(&opp_untapped),
            "an untapped opponent land is not a tapped cost resource"
        );
        assert!(
            !choices.contains(&own_tapped),
            "own tapped land is excluded by the opponent-control filter"
        );
        assert!(
            !choices.contains(&prevented),
            "CR 614.17b: a prevented untap is not an eligible cost resource"
        );
    }

    /// R10: drive the production prompt/payment path for Benthic Explorers'
    /// complete parsed Oracle definition, asserting the emitted
    /// `WaitingFor::PayCost { kind: TapCreatures { direction: Untap, .. } }`
    /// prompt and the untap payment result plus the real "that land could
    /// produce" blue mana.
    #[test]
    fn mana_ability_untap_cost_prompt_and_payment_untap_land() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_creature(P0, "Benthic Explorers", 2, 4)
            .with_ability_definition(benthic_mana_ability_fixture())
            .id();
        let opp_tapped = scenario.add_basic_land(P1, ManaColor::Blue);
        let opp_untapped = scenario.add_basic_land(P1, ManaColor::Green);
        let own_tapped = scenario.add_basic_land(P0, ManaColor::Red);
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&source)
            .unwrap()
            .summoning_sick = false;
        set_tapped(&mut runner, opp_tapped, true);
        set_tapped(&mut runner, own_tapped, true);

        let def = runner.state().objects[&source]
            .abilities
            .first()
            .expect("Benthic fixture ability exists")
            .clone();
        assert!(is_mana_ability(&def));
        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            runner.state_mut(),
            source,
            P0,
            0,
            &def,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .expect("parsed Benthic-cost mana ability surfaces its Untap selection prompt");
        let WaitingFor::PayCost {
            kind: PayCostKind::TapCreatures { mode, direction },
            choices,
            count,
            min_count,
            resume: CostResume::ManaAbility { mana_ability },
            ..
        } = waiting
        else {
            panic!("expected TapCreatures PayCost prompt, got {waiting:?}");
        };
        assert_eq!(mode, TapCreaturesSelectionMode::Fixed);
        assert_eq!(direction, TapStateChange::Untap);
        assert_eq!((min_count, count), (1, 1));
        assert!(choices.contains(&opp_tapped));
        assert!(!choices.contains(&opp_untapped));
        assert!(!choices.contains(&own_tapped));

        let mut events = Vec::new();
        let waiting = handle_tap_creatures_for_mana_ability(
            runner.state_mut(),
            min_count,
            count,
            mode,
            direction,
            &choices,
            &mana_ability,
            &[opp_tapped],
            &mut events,
        )
        .expect("select the opponent's tapped land to pay the mana cost");
        assert!(
            matches!(waiting, WaitingFor::Priority { .. }),
            "mana ability resolves inline after payment, got {waiting:?}"
        );
        assert!(
            !runner.state().objects[&opp_tapped].tapped,
            "CR 701.26b: the opponent's land untapped as the mana cost"
        );
        assert!(
            runner.state().objects[&source].tapped,
            "the {{T}} source paid its own cost"
        );
        assert!(events.iter().any(
            |event| matches!(event, GameEvent::PermanentUntapped { object_id } if *object_id == opp_tapped)
        ));
        assert_eq!(
            runner.state().players[P0.0 as usize]
                .mana_pool
                .count_color(ManaType::Blue),
            1,
            "the real that-land-could-produce effect produced one blue mana"
        );
    }

    /// CR 107.5 + CR 118.3: a composite `{T}` + Tap-direction cost cannot let
    /// the source satisfy both the tap symbol and the selected tap leg, even
    /// through a restored/hostile pending selection. Real card: Jaspera
    /// Sentinel (`Reach` / `{T}, Tap an untapped creature you control: Add one
    /// mana of any color.`).
    #[test]
    fn composite_tap_symbol_and_tap_creatures_mana_cost_rejects_source_as_tapper() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_creature_from_oracle(P0, "Jaspera Sentinel", 1, 2, JASPERA_SENTINEL_ORACLE)
            .id();
        let other = scenario
            .add_creature_from_oracle(P0, "Savannah Lions", 2, 1, "")
            .id();
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&source)
            .unwrap()
            .summoning_sick = false;
        let (index, def) = runner.state().objects[&source]
            .abilities
            .iter()
            .enumerate()
            .find(|(_, ability)| is_mana_ability(ability))
            .map(|(index, ability)| (index, ability.clone()))
            .expect("Jaspera Sentinel parses its composite tap mana ability");
        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            runner.state_mut(),
            source,
            P0,
            index,
            &def,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .expect("composite {{T}}+Tap mana ability surfaces its tap selection");
        let WaitingFor::PayCost {
            kind:
                PayCostKind::TapCreatures {
                    direction: TapStateChange::Tap,
                    ..
                },
            choices,
            count,
            min_count,
            resume: CostResume::ManaAbility { mana_ability },
            ..
        } = waiting
        else {
            panic!("expected TapCreatures Tap PayCost prompt, got {waiting:?}");
        };
        assert_eq!((min_count, count), (1, 1));
        assert!(
            choices.contains(&other),
            "reach guard: another creature is offered for the tap leg"
        );
        assert!(
            !choices.contains(&source),
            "the source committed to {{T}} is not offered for the TapCreatures leg"
        );

        let mut hostile = *mana_ability;
        hostile.chosen_tappers = Some(vec![source]);
        let mut events = Vec::new();
        let error = advance_mana_ability_activation(runner.state_mut(), hostile, &mut events)
            .expect_err("hostile selection must reject the source satisfying both tap costs");
        let EngineError::ActionNotAllowed(message) = error else {
            panic!("expected ActionNotAllowed, got {error:?}");
        };
        assert!(
            message.contains("Source cannot satisfy both tap costs")
                || message.contains("Selected creature is not an untapped creature you control"),
            "CR 107.5 + CR 118.3: hostile source selection must be rejected, got {message:?}"
        );
    }

    /// CR 107.6 + CR 118.3: a composite `{Q}` + Untap-direction cost cannot
    /// let the source satisfy both the untap symbol and the selected untap
    /// leg. No printed mana ability has this shape; the cost is parsed
    /// verbatim from the nearest printed card Crackleburr while the effect is a
    /// minimal mana fixture so the mana-ability payment path is exercised.
    #[test]
    fn composite_untap_symbol_and_untap_creatures_mana_cost_rejects_source_as_tapper() {
        let ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Blue],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        )
        .cost(crackleburr_q_cost());
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ],
        );
        let source = scenario
            .add_creature(P0, "Crackleburr (mana fixture)", 2, 2)
            .with_color(vec![ManaColor::Blue, ManaColor::Red])
            .with_ability_definition(ability)
            .id();
        let other_a = scenario
            .add_creature(P0, "Blue A", 2, 2)
            .with_color(vec![ManaColor::Blue])
            .id();
        let other_b = scenario
            .add_creature(P0, "Blue B", 2, 2)
            .with_color(vec![ManaColor::Blue])
            .id();
        let mut runner = scenario.build();
        for id in [source, other_a, other_b] {
            let object = runner.state_mut().objects.get_mut(&id).unwrap();
            object.tapped = true;
            object.summoning_sick = false;
        }
        let def = runner.state().objects[&source]
            .abilities
            .first()
            .expect("Crackleburr fixture ability exists")
            .clone();
        assert!(is_mana_ability(&def));
        let mut events = Vec::new();
        let waiting = activate_mana_ability(
            runner.state_mut(),
            source,
            P0,
            0,
            &def,
            &mut events,
            ManaAbilityResume::Priority,
            None,
        )
        .expect("composite {{Q}}+Untap mana ability surfaces its untap selection");
        let WaitingFor::PayCost {
            kind:
                PayCostKind::TapCreatures {
                    direction: TapStateChange::Untap,
                    ..
                },
            choices,
            count,
            min_count,
            resume: CostResume::ManaAbility { mana_ability },
            ..
        } = waiting
        else {
            panic!("expected TapCreatures Untap PayCost prompt, got {waiting:?}");
        };
        assert_eq!((min_count, count), (2, 2));
        assert!(choices.contains(&other_a) && choices.contains(&other_b));
        assert!(
            !choices.contains(&source),
            "the {{Q}} source is not offered for the Untap TapCreatures leg"
        );

        let mut hostile = *mana_ability;
        hostile.chosen_tappers = Some(vec![source]);
        hostile.chosen_mana_payment = Some(vec![ManaType::Blue, ManaType::Blue]);
        let mut events = Vec::new();
        let error = advance_mana_ability_activation(runner.state_mut(), hostile, &mut events)
            .expect_err("hostile selection must reject the source satisfying both untap costs");
        let EngineError::ActionNotAllowed(message) = error else {
            panic!("expected ActionNotAllowed, got {error:?}");
        };
        assert!(
            message.contains("Source cannot satisfy both untap costs")
                || message.contains("Selected permanent is not a tapped permanent that can untap"),
            "CR 107.6 + CR 118.3: hostile source selection must be rejected, got {message:?}"
        );
    }

    /// CR 608.2k + CR 106.7 + CR 118.3 + CR 614.17b: the unified cost-paid
    /// candidate authority includes a sole untap cost's tapped opponent land
    /// choices while excluding own, untapped, and prevented lands; the
    /// sacrifice branch still returns only the payer's own legal sacrifices.
    #[test]
    fn cost_paid_object_candidates_include_single_tapped_opponent_land() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_creature(P0, "Benthic Explorers", 2, 4)
            .with_ability_definition(benthic_mana_ability_fixture())
            .id();
        let opp_tapped = scenario.add_basic_land(P1, ManaColor::Blue);
        let opp_untapped = scenario.add_basic_land(P1, ManaColor::Red);
        let own_tapped = scenario.add_basic_land(P0, ManaColor::Green);
        let prevented = scenario
            .add_creature(P1, "Dryad Arbor", 1, 1)
            .with_subtypes(vec!["Forest", "Dryad"])
            .id();
        let aura = scenario
            .add_enchantment_from_oracle(P0, "Blossombind", BLOSSOMBIND_ORACLE)
            .id();
        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            let object = state.objects.get_mut(&prevented).unwrap();
            object
                .card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
            object
                .base_card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
        }
        for id in [opp_tapped, own_tapped, prevented] {
            set_tapped(&mut runner, id, true);
        }
        attach_aura(&mut runner, aura, prevented);

        let ability = runner.state().objects[&source]
            .abilities
            .first()
            .expect("Benthic fixture ability exists")
            .clone();
        let candidates = cost_paid_object_candidates(runner.state(), P0, source, &ability)
            .expect("a sole untap mana cost has cost-paid candidates");
        assert!(
            candidates.contains(&opp_tapped),
            "the opponent's tapped land is a legal untap candidate, got {candidates:?}"
        );
        assert!(!candidates.contains(&opp_untapped), "untapped excluded");
        assert!(!candidates.contains(&own_tapped), "own land excluded");
        assert!(
            !candidates.contains(&prevented),
            "CR 614.17b: prevented untap excluded"
        );

        // Paired sacrifice branch: the same authority still returns only the
        // payer's own legal sacrifice lands (never the opponent's tapped land).
        let squandered = crate::parser::parse_oracle_text(
            "Sacrifice a land: Add one mana of any type the sacrificed land could produce.",
            "Squandered Resources",
            &[],
            &["Enchantment".to_string()],
            &[],
        );
        let squandered_ability = squandered
            .abilities
            .first()
            .expect("Squandered Resources parses")
            .clone();
        let sacrificed =
            cost_paid_object_candidates(runner.state(), P0, source, &squandered_ability)
                .expect("sacrifice cost still has cost-paid candidates");
        assert!(sacrificed.contains(&own_tapped));
        assert!(!sacrificed.contains(&opp_tapped));
    }
}

#[cfg(test)]
mod mana_tail_on_a_copy_tests {
    use super::*;
    use crate::game::ability_utils::build_resolved_from_def;
    use crate::game::scenario::{GameRunner, GameScenario, P0};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::ability::{ReplacementDefinition, TargetRef};
    use crate::types::counter::parse_counter_type;
    use crate::types::game_state::{PendingContinuation, StackEntryKind};
    use crate::types::phase::Phase;
    use crate::types::resolution::AbilityContinuationFrame;
    use crate::types::zones::Zone;

    /// Whether anything else was going on in the game that was copied.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Outer {
        Nothing,
        Work,
    }

    /// P0's board with these cards. The first is the source.
    fn board(cards: &[&str]) -> (GameRunner, ObjectId) {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let ids: Vec<ObjectId> = cards
            .iter()
            .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
            .collect();
        (scenario.build(), ids[0])
    }

    fn target_only(source: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            vec![],
            source,
            P0,
        )
    }

    fn unfinished_activation(source: ObjectId) -> PendingManaAbility {
        PendingManaAbility {
            player: P0,
            source_id: source,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            ability_index: Some(0),
            rules_execution_node: None,
            color_override: None,
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        }
    }

    /// A spell being paid for, a discard for its cost, a parked mana ability, the rest of a
    /// resolving ability, and the stack entry it belongs to.
    fn add_outer_work(state: &mut GameState) {
        let other = ObjectId(9_001);
        let cast = PendingCast::new(
            other,
            crate::types::identifiers::CardId(9_001),
            target_only(other),
            ManaCost::generic(1),
        );
        state.pending_discard_for_cost = Some(Box::new(PendingDiscardForCostResume::Chosen {
            player: P0,
            pending: cast.clone(),
            chosen: vec![other],
            paused_at_index: 0,
        }));
        state.pending_cast = Some(Box::new(cast));
        state.pending_cost_move_resume = Some(PendingCostMoveResume::ManaAbilityPayment {
            pending: Box::new(unfinished_activation(other)),
            cursor: paid_mana_ability_cursor(),
        });
        let pending = PendingContinuation::new(Box::new(target_only(other)), state);
        state.push_ability_continuation(AbilityContinuationFrame {
            pending,
            choose_zone_trigger_context: None,
        });
        state.resolving_stack_entry = Some(StackEntry {
            id: other,
            source_id: other,
            controller: P0,
            kind: StackEntryKind::ActivatedAbility {
                source_id: other,
                ability: Box::new(target_only(other)),
            },
        });
    }

    fn assert_same_outer_work(after: &GameState, before: &GameState, case: &str) {
        assert_eq!(after.pending_cast, before.pending_cast, "{case}");
        assert_eq!(
            after.pending_discard_for_cost, before.pending_discard_for_cost,
            "{case}"
        );
        assert_eq!(
            after.pending_cost_move_resume, before.pending_cost_move_resume,
            "{case}"
        );
        assert_eq!(after.resolution_stack, before.resolution_stack, "{case}");
        assert_eq!(
            after.resolving_stack_entry, before.resolving_stack_entry,
            "{case}"
        );
    }

    /// Use the ability at `index` of `source` on a search's copy, for red mana if it asks.
    fn use_on_copy(copy: &mut GameState, source: ObjectId, index: usize) -> WaitingFor {
        let ability = copy.objects[&source].abilities[index].clone();
        activate_mana_ability_on_copy(
            copy,
            source,
            P0,
            index,
            &ability,
            &mut Vec::new(),
            ManaAbilityResume::Priority,
            Some(ProductionOverride::SingleColor(ManaType::Red)),
        )
        .expect("the mana ability is used")
    }

    /// CR 615.7: the second ability of Healing Salve ("Prevent the next 3 damage that would be
    /// dealt to any target this turn.") for P0.
    fn prevent_the_next_three(state: &mut GameState) {
        let db = crate::test_support::shared_card_db();
        let salve = db.get_face_by_name("Healing Salve").expect("the card");
        let mut shield = build_resolved_from_def(&salve.abilities[1], ObjectId(9_002), P0);
        shield.targets = vec![TargetRef::Player(P0)];
        crate::game::effects::resolve_ability_chain(state, &shield, &mut Vec::new(), 0)
            .expect("the damage will be prevented");
    }

    /// CR 616.1: orders of replacements and prevention are answered on the copy, the ability
    /// finishes there, and nothing else that was going on is touched.
    #[test]
    fn a_copy_finishes_the_ability_and_leaves_other_work_alone() {
        let cases: [(&str, &[&str], usize, bool); 5] = [
            (
                "damage",
                &["Battlefield Forge", "Urza's Armor", "Furnace of Rath"],
                1,
                false,
            ),
            (
                "prevented damage",
                &["Battlefield Forge", "Furnace of Rath"],
                1,
                true,
            ),
            (
                "roll",
                &["Vexing Puzzlebox", "Barbarian Class", "Pixie Guide"],
                0,
                false,
            ),
            (
                "counter",
                &[
                    "Glittering Stockpile",
                    "Doubling Season",
                    "Winding Constrictor",
                ],
                0,
                false,
            ),
            ("no question", &["Battlefield Forge"], 1, false),
        ];
        for (name, cards, index, shield) in cases {
            for outer in [Outer::Nothing, Outer::Work] {
                let case = format!("{name}, {outer:?}");
                let (runner, source) = board(cards);
                let mut copy = runner.state().clone();
                if shield {
                    prevent_the_next_three(&mut copy);
                }
                if outer == Outer::Work {
                    add_outer_work(&mut copy);
                }
                let before = copy.clone();
                let wait = use_on_copy(&mut copy, source, index);
                assert_eq!(wait, WaitingFor::Priority { player: P0 }, "{case}");
                assert!(copy.pending_replacement.is_none(), "{case}");
                assert!(!copy.has_produced_mana_root(), "{case}");
                assert_eq!(copy.players[0].mana_pool.total(), 1, "{case}");
                assert_same_outer_work(&copy, &before, &case);
            }
        }
    }

    /// CR 605.3a: the same while a spell is being paid for. The payment is still open.
    #[test]
    fn a_copy_keeps_the_payment_open_when_nothing_is_asked() {
        let (runner, forge) = board(&["Battlefield Forge"]);
        let mut copy = runner.state().clone();
        add_outer_work(&mut copy);
        let payment = WaitingFor::ManaPayment {
            player: P0,
            convoke_mode: None,
        };
        copy.set_waiting_for(payment.clone());
        let before = copy.clone();
        use_on_copy(&mut copy, forge, 1);
        assert_eq!(copy.waiting_for, payment);
        assert!(copy.pending_replacement.is_none());
        assert!(!copy.has_produced_mana_root());
        assert_same_outer_work(&copy, &before, "payment");
    }

    /// CR 701.22a: a scry isn't an order of replacements, so the copy stays at the question
    /// and never passes for a finished ability. No printed card has exactly this ability. The
    /// nearest is Under-Construction Skyscraper at level 8 ("{T}: Add {W}, {B}, {G}, or {C}.
    /// Scry 1.").
    #[test]
    fn a_copy_stops_at_a_question_that_isnt_an_order() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P0, &["Card A", "Card B"]);
        let source = scenario
            .add_artifact_from_oracle(P0, "Scrying Stone", "{T}: Add {C}. Scry 1.")
            .id();
        let mut copy = scenario.build().state().clone();
        let cast = PendingCast::new(
            ObjectId(9_001),
            crate::types::identifiers::CardId(9_001),
            target_only(ObjectId(9_001)),
            ManaCost::generic(1),
        );
        copy.pending_cast = Some(Box::new(cast));
        let before = copy.pending_cast.clone();
        let ability = copy.objects[&source].abilities[0].clone();
        let wait = activate_mana_ability_on_copy(
            &mut copy,
            source,
            P0,
            0,
            &ability,
            &mut Vec::new(),
            ManaAbilityResume::Priority,
            None,
        )
        .expect("the mana ability is used");
        assert!(matches!(wait, WaitingFor::ScryChoice { .. }), "{wait:?}");
        assert!(copy.has_produced_mana_root());
        assert_eq!(copy.pending_cast, before);
    }

    /// CR 118.3 + CR 605.3a: whether "{T}, Remove a counter from this" can be paid is read off
    /// the source. Using the ability on a copy agrees whenever the answer is yes.
    #[test]
    fn a_counter_cost_is_judged_without_a_copy() {
        for (card, index, counter, needed) in [
            ("Gemstone Mine", 0, "mining", 1),
            ("Peat Bog", 0, "depletion", 1),
            ("Vivid Crag", 1, "charge", 1),
            ("Weather Maker", 1, "charge", 2),
            ("Channeler Initiate", 0, "-1/-1", 1),
            ("Jeweled Amulet", 1, "charge", 1),
        ] {
            let (mut runner, source) = board(&[card]);
            for (counters, tapped) in [
                (needed - 1, false),
                (needed, false),
                (needed - 1, true),
                (needed, true),
            ] {
                let object = runner.state_mut().objects.get_mut(&source).expect(card);
                object.tapped = tapped;
                object
                    .counters_mut(Reader::Outside)
                    .insert(parse_counter_type(counter), counters);
                let state = runner.state();
                let ability = &state.objects[&source].abilities[index];
                let label = format!("{card}, {counters} counters, tapped: {tapped}");
                crate::game::perf_counters::reset();
                let quick = can_activate_mana_ability_now(state, P0, source, index, ability);
                let copies = crate::game::perf_counters::snapshot().state_clone_for_legality;
                assert_eq!(quick, counters == needed && !tapped, "{label}");
                assert!(
                    !quick
                        || can_activate_mana_ability_by_simulation(
                            state, P0, source, index, ability
                        ),
                    "{label}"
                );
                assert_eq!(copies, 0, "{label}");
            }
        }
    }

    /// CR 119.4 + CR 106.3: a life loss is also looked up as a payment of life, and mana has an
    /// event of its own. An effect on either is seen, on a permanent or floating. An effect on
    /// mana matters only to a later instruction that adds mana, not to the Forge's damage.
    ///
    /// No printed card has exactly the second ability, the Forge's with its {C} put in place of
    /// the damage. The nearest is The Lorwyn Lizard ("If you control all eight, add an additional
    /// {W}{W}{U}{U}{B}{B}{R}{R}{G}{G}.").
    #[test]
    fn effects_on_paid_life_and_produced_mana_are_seen() {
        let (runner, source) = board(&["Battlefield Forge"]);
        let abilities = &runner.state().objects[&source].abilities;
        let damages = abilities[1].clone();
        let mut adds_more = damages.clone();
        adds_more.sub_ability = Some(Box::new(abilities[0].clone()));
        for (event, amounts, mana) in [
            (ReplacementEvent::PayLife, true, false),
            (ReplacementEvent::ProduceMana, false, true),
            (ReplacementEvent::Draw, false, false),
        ] {
            let definition = ReplacementDefinition::new(event.clone());
            let mut attached = runner.state().clone();
            let object = attached.objects.get_mut(&source).expect("the land");
            object.replacement_definitions = vec![definition.clone()].into();
            let mut floating = runner.state().clone();
            floating.pending_damage_replacements.push(definition);
            for state in [&attached, &floating] {
                let found = TailReplacements::of(state);
                assert_eq!(
                    (found.amounts, found.mana, found.graveyard_moves),
                    (amounts, mana, false),
                    "{event:?}"
                );
                let gates = ManaActivationGates::compute(state);
                let could_ask = |ability| later_instructions_could_ask(source, ability, &gates);
                assert_eq!(could_ask(&damages), amounts, "{event:?}");
                assert_eq!(could_ask(&adds_more), amounts || mana, "{event:?}");
            }
        }
    }

    #[test]
    fn a_refused_answer_never_looks_like_a_finished_ability() {
        let (runner, forge) = board(&["Battlefield Forge", "Urza's Armor", "Furnace of Rath"]);
        let mut asked = runner.state().clone();
        let ability = asked.objects[&forge].abilities[1].clone();
        let wait = activate_mana_ability(
            &mut asked,
            forge,
            P0,
            1,
            &ability,
            &mut Vec::new(),
            ManaAbilityResume::Priority,
            Some(ProductionOverride::SingleColor(ManaType::Red)),
        )
        .expect("the mana ability is used");
        assert!(matches!(wait, WaitingFor::ReplacementChoice { .. }));
        // Without the parked event there is nothing to apply the answer to.
        asked.pending_replacement = None;
        assert!(!answer_replacement_orders_on_copy(
            &mut asked,
            &mut Vec::new()
        ));
        assert!(!matches!(asked.waiting_for, WaitingFor::Priority { .. }));
    }
}
