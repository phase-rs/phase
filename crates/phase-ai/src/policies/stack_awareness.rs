use engine::game::effects::deal_damage::CombatDamageForecast;
use engine::game::effects::stack_reach::{stack_entry_node_reach, NodeReach};
use engine::game::effects::{bound_object_move_destination, is_selected_object_library_move};
use engine::game::game_object::GameObject;
use engine::game::object_reads::Reader;
use engine::types::ability::{Effect, QuantityExpr, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{GameState, StackEntry, StackEntryKind};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use std::collections::HashMap;

use crate::eval::evaluate_creature;
use crate::features::DeckFeatures;

use super::activation::turn_only;
use super::chalice_avoidance::spell_can_be_countered;
use super::context::{collect_resolved_abilities, PolicyContext, PolicySweep};
use super::effect_classify::{effect_polarity, is_spell_beneficial, EffectPolarity};
use super::effect_legs::{slot_reading, SlotReading};
use super::registry::{DecisionKind, PolicyId, PolicyReason, PolicyVerdict, TacticalPolicy};
use super::removal_lethality::{outcome_is_lethal, DamageOutcome};

/// Shared by the gate and policies for one immutable decision. Cache the
/// resolution walk as well as the result of each budgeted damage probe.
pub(crate) struct StackForecast<'a> {
    pub(super) damage: CombatDamageForecast<'a>,
    reaches: HashMap<ObjectId, Vec<NodeReach<'a>>>,
}

impl<'a> StackForecast<'a> {
    pub(crate) fn new(state: &'a GameState) -> Self {
        Self {
            damage: CombatDamageForecast::new(state),
            reaches: HashMap::new(),
        }
    }

    pub(crate) fn state(&self) -> &'a GameState {
        self.damage.original()
    }

    pub(crate) fn reaches(
        &mut self,
        entry: &'a StackEntry,
        judged: fn(&Effect) -> bool,
    ) -> Vec<NodeReach<'a>> {
        if !chain_has_effect(entry, judged) {
            return Vec::new();
        }
        self.reaches
            .entry(entry.id)
            .or_insert_with(|| {
                // CR 701.14a + CR 701.14c: fights also propose damage events
                // during reach discovery, even though the fighters are the dealers.
                if chain_has_effect(entry, |effect| {
                    is_damage(effect) || matches!(effect, Effect::Fight { .. })
                }) {
                    self.damage.stack_reach(entry)
                } else {
                    stack_entry_node_reach(self.damage.original(), entry)
                }
            })
            .iter()
            .filter(|reach| judged(&reach.node.effect))
            .cloned()
            .collect()
    }
}

pub struct StackAwarenessPolicy;

impl StackAwarenessPolicy {
    #[cfg(test)]
    pub fn score(&self, ctx: &PolicyContext<'_>) -> f64 {
        self.score_in_sweep(ctx, &mut StackForecast::new(ctx.state))
    }

    fn score_in_sweep(&self, ctx: &PolicyContext<'_>, stack: &mut StackForecast<'_>) -> f64 {
        match &ctx.candidate.action {
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(id)),
            } => score_target(ctx, 0, *id, stack),
            GameAction::SelectTargets { targets } => targets
                .iter()
                .enumerate()
                .map(|(position, t)| match t {
                    TargetRef::Object(id) => score_target(ctx, position, *id, stack),
                    _ => 0.0,
                })
                .sum(),
            _ => 0.0,
        }
    }
}

impl TacticalPolicy for StackAwarenessPolicy {
    fn id(&self) -> PolicyId {
        PolicyId::StackAwareness
    }

    fn decision_kinds(&self) -> &'static [DecisionKind] {
        &[DecisionKind::SelectTarget]
    }

    fn activation(
        &self,
        features: &DeckFeatures,
        state: &GameState,
        _player: PlayerId,
    ) -> Option<f32> {
        turn_only(features, state)
    }

    fn verdict(&self, ctx: &PolicyContext<'_>) -> PolicyVerdict {
        self.verdict_in_sweep(ctx, &mut PolicySweep::new(ctx.state, ctx.decision))
    }

    fn verdict_in_sweep(
        &self,
        ctx: &PolicyContext<'_>,
        sweep: &mut PolicySweep<'_>,
    ) -> PolicyVerdict {
        PolicyVerdict::Score {
            delta: self.score_in_sweep(ctx, &mut sweep.stack),
            reason: PolicyReason::new("stack_awareness_score"),
        }
    }
}

fn score_target(
    ctx: &PolicyContext<'_>,
    position: usize,
    target_id: ObjectId,
    stack: &mut StackForecast<'_>,
) -> f64 {
    score_target_redundancy(ctx, position, target_id, stack)
        + score_counter_target_value(ctx, target_id)
        + score_pump_response(ctx, position, target_id, stack)
}

/// Whether the pending spell helps the object that fills the slot at `position`
/// of the submission, by the slot's own reading where it has one.
fn helps_target(ctx: &PolicyContext<'_>, position: usize, target_id: ObjectId) -> bool {
    match slot_reading(ctx, position, &TargetRef::Object(target_id)) {
        SlotReading::Helps => true,
        SlotReading::Hurts => false,
        SlotReading::Survives | SlotReading::Takes(_) | SlotReading::NoOp | SlotReading::Unread => {
            is_spell_beneficial(ctx)
        }
    }
}

fn score_target_redundancy(
    ctx: &PolicyContext<'_>,
    position: usize,
    target_id: ObjectId,
    stack: &mut StackForecast<'_>,
) -> f64 {
    if helps_target(ctx, position, target_id) {
        return 0.0;
    }

    if !has_pending_removal(stack, target_id) {
        return 0.0;
    }

    if stack_lethality(stack, target_id) == Some(false) {
        ctx.penalties().redundant_damage_penalty * 0.5
    } else {
        0.0
    }
}

/// Impact at which a stack entry is worth the AI's best counter, on the
/// [`assess_spell_impact`] scale. Two consumers share it: the last-counter
/// reservation in [`score_counter_target_value`] (below this, spending the AI's
/// only counter is penalized) and the cast-time impact scaling in
/// `effect_timing::counterspell_score` (at or above this, the counter cast keeps
/// its full stack-pressure bracket).
pub(crate) const COUNTER_IMPACT_THRESHOLD: f64 = 3.0;

/// Impact below which countering is card disadvantage: a counter trades exactly
/// one card, so a target worth less than one card is not worth casting it.
/// Used by `effect_timing::counterspell_score` as the floor of the impact ramp.
///
/// This is a *pricing* boundary, not a card-quality judgement: a 1/1 mana dork
/// prices at 1.05 (0.3 mana value + 0.75 body) and clears it, while Birds of
/// Paradise at 0.6 (0.3 + 0.3 for a 0/1 body) holds. Repricing belongs in
/// [`assess_spell_impact`], not in this constant.
pub(crate) const COUNTER_BREAK_EVEN_IMPACT: f64 = 1.0;

/// CR 701.6a: countering removes a spell from the stack. If `entry` is itself a
/// counter, report what countering *it* is worth to `ai_player`: the impact of
/// the most valuable AI-controlled stack object one of its `Counter` nodes acts
/// on ([`stack_entry_node_reach`]) and can counter, or `0.0` when there is none
/// (a rival counter aimed at a third player's spell is someone else's fight —
/// countering it buys the AI nothing).
///
/// Returns `None` when no node of `entry` is a counter, so callers can fall back
/// to [`assess_spell_impact`]. Single authority for the "which spell does this
/// foreign counter threaten" walk, shared with `effect_timing`.
pub(crate) fn foreign_counter_target_of_ai(
    state: &GameState,
    entry: &StackEntry,
    ai_player: PlayerId,
) -> Option<f64> {
    let counters = judged_reaches(state, entry, is_counter);
    if counters.is_empty() {
        return None;
    }

    let mut worth = 0.0_f64;
    for target in counters.iter().flat_map(|reach| &reach.acted_on) {
        let TargetRef::Object(target_id) = target else {
            continue;
        };
        if let Some(threatened) = state.stack.iter().find(|e| e.id == *target_id) {
            // CR 101.2: a spell that can't be countered is not threatened.
            if threatened.controller == ai_player && spell_can_be_countered(state, *target_id) {
                worth = worth.max(assess_spell_impact(state, threatened));
            }
        }
    }
    Some(worth)
}

/// When the AI is casting a counter spell, score the target stack entry by its
/// impact. Higher-value spells (by mana value, creature stats, effects) should be
/// preferred counter targets. Returns 0.0 if the pending spell is not a counter.
fn score_counter_target_value(ctx: &PolicyContext<'_>, target_id: ObjectId) -> f64 {
    // Only applies when the AI's pending spell has a Counter effect
    let is_counter = ctx
        .effects()
        .iter()
        .any(|e| matches!(e, Effect::Counter { .. }));
    if !is_counter {
        return 0.0;
    }

    // Find the stack entry being targeted
    let Some(entry) = ctx.state.stack.iter().find(|e| e.id == target_id) else {
        return 0.0;
    };

    // Not a legitimate counter target: countering your own spell is almost always
    // wrong, and so is countering a rival's counter that is aimed at a third
    // player's spell — that resolves someone else's fight at the AI's expense.
    if entry.controller == ctx.ai_player
        || matches!(
            foreign_counter_target_of_ai(ctx.state, entry, ctx.ai_player),
            Some(worth) if worth <= 0.0
        )
    {
        return -10.0;
    }

    let mut score = assess_spell_impact(ctx.state, entry);

    // Last-counter reservation: if this is the AI's only counterspell, penalize
    // spending it on low-impact targets. Save it for something that matters.
    if score < COUNTER_IMPACT_THRESHOLD {
        let counters_in_hand =
            super::strategy_helpers::count_counterspells_in_hand(ctx.state, ctx.ai_player);
        if counters_in_hand == 1 {
            score += ctx.penalties().counter_last_reservation_penalty;
        }
    }

    // Low-MV creature penalty: scale by counter density in hand.
    // With many counters, save them for high-impact threats. With few counters,
    // the current threat IS the thing to counter — don't hold out for something better.
    if let Some(obj) = ctx.state.objects.get(&entry.source_id) {
        let is_cheap_creature = obj.mana_cost.mana_value() <= 2
            && obj
                .card_types
                .core_types
                .contains(&engine::types::card_type::CoreType::Creature);
        if is_cheap_creature {
            let intent = crate::eval::strategic_intent(ctx.state, ctx.ai_player);
            if !matches!(intent, crate::eval::StrategicIntent::Stabilize) {
                let counters_in_hand =
                    super::strategy_helpers::count_counterspells_in_hand(ctx.state, ctx.ai_player);
                // 1 counter = no penalty, 2 = -0.3, 3+ = -0.6
                let penalty = -0.3 * (counters_in_hand as f64 - 1.0).clamp(0.0, 2.0);
                score += penalty;
            }
        }
    }

    score
}

/// When the AI's pending spell is harmful, boost targeting a creature that an
/// opponent is currently pumping on the stack — removing it wastes both the
/// creature and the pump spell (2-for-1).
fn score_pump_response(
    ctx: &PolicyContext<'_>,
    position: usize,
    target_id: ObjectId,
    stack: &mut StackForecast<'_>,
) -> f64 {
    if helps_target(ctx, position, target_id) {
        return 0.0;
    }

    // The bonus assumes the target survives the pending removal.
    if stack_lethality(stack, target_id) != Some(false) {
        return 0.0;
    }

    let has_opponent_pump = stack.state().stack.iter().any(|entry| {
        entry.controller != ctx.ai_player
            && stack
                .reaches(entry, is_pump)
                .iter()
                .any(|reach| acts_on(reach, target_id))
    });

    if has_opponent_pump {
        ctx.penalties().pump_response_bonus
    } else {
        0.0
    }
}

/// Estimate the game impact of a stack entry based on its effects.
/// Used for counter-target valuation and protect-my-spell incentives.
pub(crate) fn assess_spell_impact(state: &GameState, entry: &StackEntry) -> f64 {
    match &entry.kind {
        StackEntryKind::Spell { .. } => {
            let mv = state
                .objects
                .get(&entry.source_id)
                .map(|o| o.mana_cost.mana_value())
                .unwrap_or(0) as f64;

            let mut score = mv * 0.3;

            let abilities = entry
                .ability()
                .map(collect_resolved_abilities)
                .unwrap_or_default();
            for ability in abilities {
                score += match &ability.effect {
                    Effect::ExtraTurn { count, .. } => {
                        engine::game::quantity::resolve_quantity_with_targets(state, count, ability)
                            .max(0) as f64
                            * 5.0
                    }
                    // CR 608.2c: a selected-object library move (Chaos Warp)
                    // moves its declared target, not a population.
                    effect if is_selected_object_library_move(effect) => 0.0,
                    Effect::DestroyAll { .. }
                    | Effect::DamageAll { .. }
                    | Effect::ChangeZoneAll { .. } => 4.0,
                    Effect::GainControl { .. } | Effect::GainControlAll { .. } => 2.5,
                    Effect::Destroy { .. } | Effect::Fight { .. } => 1.5,
                    Effect::Counter { .. } => 1.5,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value },
                        ..
                    } => *value as f64 * 1.5,
                    Effect::DealDamage { .. } => 1.0,
                    Effect::SearchLibrary { .. } => 1.0,
                    Effect::Token { .. } => 0.5,
                    _ => 0.0,
                };
            }

            // Creature spells: factor in the creature's board value
            let creature_value = evaluate_creature(state, entry.source_id);
            if creature_value > 0.0 {
                score += creature_value * 0.3;
            }

            score.min(8.0)
        }
        // Activated/triggered abilities: moderate value — they're free to re-trigger.
        // KeywordAction (Crew/Equip/Saddle/Station) is similarly low-value to counter:
        // the cost was paid at announcement and the activation can be repeated.
        StackEntryKind::ActivatedAbility { .. }
        | StackEntryKind::TriggeredAbility { .. }
        | StackEntryKind::KeywordAction { .. } => 0.5,
        // Combat damage on the stack is neither a spell nor an ability, so no
        // counter can target it (CR 112.1 + CR 113.3b) and no protect-my-spell
        // incentive applies. This function values COUNTER TARGETS, so an entry
        // that can never be one is worth nothing to it.
        StackEntryKind::CombatDamage { .. } => 0.0,
    }
}

fn acts_on(reach: &NodeReach<'_>, object: ObjectId) -> bool {
    reach.acted_on.contains(&TargetRef::Object(object))
}

/// Whether a node of `entry`'s chain (the root, its `sub_ability` subtree and
/// its `else_ability` subtree, [`collect_resolved_abilities`]) has an effect
/// `judged` accepts. False for an entry with no ability.
///
/// Every [`NodeReach::node`] that [`stack_entry_node_reach`] returns for
/// `entry` is borrowed from this chain (its `push_node` pushes a node and walks
/// its two children, `push_unanswered_below` pushes the nodes below a stop). So
/// when this is false no node of the entry's reach is one `judged` accepts,
/// and a reader that reads only such nodes skips the entry before building its
/// reach ([`judged_reaches`]).
pub(crate) fn chain_has_effect(entry: &StackEntry, judged: fn(&Effect) -> bool) -> bool {
    entry.ability().is_some_and(|root| {
        collect_resolved_abilities(root)
            .into_iter()
            .any(|node| judged(&node.effect))
    })
}

/// The nodes of `entry`'s reach ([`stack_entry_node_reach`]) whose effect
/// `judged` accepts, in reach order. When no node of the entry's chain has
/// such an effect ([`chain_has_effect`]) the answer is empty and the reach is
/// not built: every reach node is a node of that chain.
///
/// The one place a stack reader pairs its chain prefilter with its node
/// filter, so the entries a reader skips and the nodes it reads are decided
/// by the same predicate.
pub(crate) fn judged_reaches<'a>(
    state: &GameState,
    entry: &'a StackEntry,
    judged: fn(&Effect) -> bool,
) -> Vec<NodeReach<'a>> {
    if !chain_has_effect(entry, judged) {
        return Vec::new();
    }
    stack_entry_node_reach(state, entry)
        .into_iter()
        .filter(|reach| judged(&reach.node.effect))
        .collect()
}

/// A harmful effect ([`effect_polarity`]): the nodes [`has_pending_removal`],
/// `self_protection_classify::any_stack_harmful_answerable_by_grants` and
/// `spellskite_priority::stack_has_redirectable_threat` read.
pub(crate) fn is_harmful(effect: &Effect) -> bool {
    matches!(effect_polarity(effect), EffectPolarity::Harmful)
}

/// What a node that acts on an object does to it, as the walks in
/// [`will_target_die_from_stack`] and
/// `tactical_gate::pump_can_save_from_hostile_stack` read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemovalStep {
    /// CR 701.8a: destroys it.
    Destroy,
    /// CR 701.6a: counters it.
    Counter,
    /// Returns it to a hand or the zone the bounce names.
    Bounce,
    /// Moves it to `destination`.
    ChangeZone { destination: Zone },
    /// CR 120.3: deals damage to it.
    Damage,
}

/// The [`RemovalStep`] a node with `effect` takes, or `None` for an effect
/// neither walk acts on. Both walks match on this, and
/// [`removes_or_damages`] is whether it answers a step, so the entries and
/// nodes their prefilter skips are exactly those neither walk reads.
pub(crate) fn removal_step(effect: &Effect) -> Option<RemovalStep> {
    match effect {
        Effect::Destroy { .. } => Some(RemovalStep::Destroy),
        Effect::Counter { .. } => Some(RemovalStep::Counter),
        Effect::Bounce { .. } => Some(RemovalStep::Bounce),
        Effect::DealDamage { .. } => Some(RemovalStep::Damage),
        // CR 608.2c: the engine's classification of a move of the object(s) a
        // node acts on, the selected-object library move (Chaos Warp) included.
        _ => bound_object_move_destination(effect)
            .map(|destination| RemovalStep::ChangeZone { destination }),
    }
}

/// Whether `effect` takes a [`RemovalStep`]: the nodes the walks in
/// [`will_target_die_from_stack`] and
/// `tactical_gate::pump_can_save_from_hostile_stack` read.
pub(crate) fn removes_or_damages(effect: &Effect) -> bool {
    removal_step(effect).is_some()
}

/// The [`RemovalStep`] of each node that acts on `object_id`, with the node,
/// in the order the entries resolve ([`nodes_acting_on`]).
pub(crate) fn removal_steps_acting_on<'a>(
    stack: &mut StackForecast<'a>,
    object_id: ObjectId,
) -> Vec<(RemovalStep, ObjectId, NodeReach<'a>)> {
    nodes_acting_on(stack, object_id, removes_or_damages)
        .into_iter()
        .filter_map(|(entry, reach)| {
            removal_step(&reach.node.effect).map(|step| (step, entry, reach))
        })
        .collect()
}

/// Whether `object` is a creature permanent `player` controls: a creature that
/// is a phased-in permanent ([`GameObject::is_phased_in_permanent`], the
/// engine's existence test for a permanent: CR 109.2 + CR 110.1). A phased-out
/// permanent is treated as though it does not exist and is not on the
/// battlefield (CR 702.26b + CR 702.26d), and a card that left the battlefield
/// is a new object (CR 400.7), so neither is a creature a pump or a protective
/// grant can reach.
pub(crate) fn is_creature_permanent_controlled_by(object: &GameObject, player: PlayerId) -> bool {
    object.is_phased_in_permanent()
        && object.controller == player
        && object.card_types.core_types.contains(&CoreType::Creature)
}

/// The effects [`score_pump_response`] reads: a pump of power and toughness.
fn is_pump(effect: &Effect) -> bool {
    matches!(effect, Effect::Pump { .. } | Effect::DoublePT { .. })
}

/// The effect [`foreign_counter_target_of_ai`] reads.
fn is_counter(effect: &Effect) -> bool {
    matches!(effect, Effect::Counter { .. })
}

/// The effect whose damage
/// `self_protection_classify::any_stack_harmful_answerable_by_grants` totals.
pub(crate) fn is_damage(effect: &Effect) -> bool {
    matches!(effect, Effect::DealDamage { .. })
}

/// Whether another stack entry has a harmful node that acts on this object
/// ([`stack_entry_node_reach`]). An entry is not its own pending removal: a
/// spell that exiles itself does so only by resolving. An entry with no
/// harmful node ([`judged_reaches`]) is skipped before its reach is built.
pub(crate) fn has_pending_removal(stack: &mut StackForecast<'_>, target_id: ObjectId) -> bool {
    let state = stack.state();
    state
        .stack
        .iter()
        .filter(|entry| entry.id != target_id)
        .any(|entry| {
            stack
                .reaches(entry, is_harmful)
                .iter()
                .any(|reach| acts_on(reach, target_id))
        })
}

/// Estimate whether pending stack effects will remove this object (creature or spell).
pub(crate) fn will_target_die_from_stack(
    stack: &mut StackForecast<'_>,
    target_id: ObjectId,
) -> bool {
    stack_lethality(stack, target_id) == Some(true)
}

/// A definite removal settles the question even if a damage hit is unknown.
fn stack_lethality(stack: &mut StackForecast<'_>, target_id: ObjectId) -> Option<bool> {
    let state = stack.state();
    let object = state.objects.get(&target_id)?;
    let mut hits = Vec::new();

    for (step, entry, reach) in removal_steps_acting_on(stack, target_id) {
        match step {
            // Destroy is lethal unless target is indestructible
            RemovalStep::Destroy if can_be_destroyed(object) => {
                return Some(true);
            }
            // Counter removes the spell from the stack. CR 101.2: unless
            // it can't be countered.
            RemovalStep::Counter if spell_can_be_countered(state, target_id) => return Some(true),
            // Bounce removes from battlefield
            RemovalStep::Bounce => return Some(true),
            // ChangeZone to non-battlefield removes from battlefield
            RemovalStep::ChangeZone {
                destination: Zone::Exile | Zone::Graveyard | Zone::Hand | Zone::Library,
            } => {
                return Some(true);
            }
            RemovalStep::Damage => hits.push((entry, reach)),
            // An indestructible object, a spell that can't be countered and a
            // move to another zone: the read goes on.
            RemovalStep::Destroy | RemovalStep::Counter | RemovalStep::ChangeZone { .. } => {}
        }
    }

    stack_damage(stack, object, hits).map(|dealt| damage_kills(object, &dealt, 0))
}

/// CR 702.12b: a permanent with indestructible can't be destroyed.
pub(crate) fn can_be_destroyed(object: &GameObject) -> bool {
    !object.has_keyword(&Keyword::Indestructible)
}

/// The nodes with an effect `judged` accepts that act on `object_id`
/// ([`stack_entry_node_reach`]) of every stack entry except the one whose id is
/// `object_id`, in the order the entries resolve (CR 405.5: the top one first).
///
/// A caller passes every effect its walk acts on. An entry with no such node
/// ([`judged_reaches`]) is skipped before its reach is built, and leaving
/// out the other nodes keeps the order of the rest.
pub(crate) fn nodes_acting_on<'a>(
    stack: &mut StackForecast<'a>,
    object_id: ObjectId,
    judged: fn(&Effect) -> bool,
) -> Vec<(ObjectId, NodeReach<'a>)> {
    stack
        .state()
        .stack
        .iter()
        .rev()
        .filter(|entry| entry.id != object_id)
        .flat_map(|entry| {
            stack
                .reaches(entry, judged)
                .into_iter()
                .map(move |reach| (entry.id, reach))
        })
        .filter(|(_, reach)| acts_on(reach, object_id))
        .collect()
}

/// CR 704.5g: only a complete total can establish that damage is nonlethal.
/// An unknown amount, unresolved placement or exhausted probe invalidates
/// the total. No hits and fully prevented hits both have a known zero total.
pub(crate) fn stack_damage<'a>(
    stack: &mut StackForecast<'_>,
    object: &GameObject,
    hits: impl IntoIterator<Item = (ObjectId, NodeReach<'a>)>,
) -> Option<Vec<DamageOutcome>> {
    hits.into_iter()
        .map(|(entry, reach)| node_damage(stack, entry, &reach, object))
        .collect()
}

/// CR 120.3: what a `DealDamage` node with a known amount does to `object`, on
/// the scale [`outcome_is_lethal`] judges.
///
/// CR 702.16e + CR 120.3d + CR 702.2b: use the bound dealer for protection
/// prevention, the damage result, and deathtouch. Recipient-wide statics can
/// still change the damage result when the dealer is unknown.
fn node_damage(
    stack: &mut StackForecast<'_>,
    entry: ObjectId,
    reach: &NodeReach<'_>,
    object: &GameObject,
) -> Option<DamageOutcome> {
    let amount = reach.damage_to(&TargetRef::Object(object.id))?;
    let hit = stack
        .damage
        .stack_hit(entry, reach.damage_source, object.id, amount)?;
    // CR 702.2b: uncertain counter placement still permits deathtouch.
    (hit.minus_counters.is_some() || hit.deathtouch).then_some(DamageOutcome {
        marked: hit.marked,
        minus_counters: hit.minus_counters.unwrap_or_default(),
        deathtouch: hit.deathtouch,
    })
}

/// CR 704.5f + CR 704.5g + CR 704.5h: whether `dealt`, dealt together, kills
/// `object` once it has `toughness_bonus` more toughness.
pub(crate) fn damage_kills(
    object: &GameObject,
    dealt: &[DamageOutcome],
    toughness_bonus: i32,
) -> bool {
    let total = dealt
        .iter()
        .fold(DamageOutcome::default(), |total, one| DamageOutcome {
            marked: total.marked.saturating_add(one.marked),
            minus_counters: total.minus_counters.saturating_add(one.minus_counters),
            deathtouch: total.deathtouch || one.deathtouch,
        });
    if toughness_bonus == 0 {
        return outcome_is_lethal(object, &total);
    }
    let mut pumped = object.clone();
    pumped.set_toughness(
        object
            .toughness(Reader::Outside)
            .map(|toughness| toughness.saturating_add(toughness_bonus)),
    );
    outcome_is_lethal(&pumped, &total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::game::effects::deal_damage::stack_damage_would_result_in_counters;

    fn has_pending_removal(state: &GameState, target: ObjectId) -> bool {
        super::has_pending_removal(&mut StackForecast::new(state), target)
    }

    fn will_target_die_from_stack(state: &GameState, target: ObjectId) -> bool {
        super::will_target_die_from_stack(&mut StackForecast::new(state), target)
    }

    use crate::config::AiConfig;
    use engine::ai_support::{ActionMetadata, AiDecisionContext, CandidateAction, TacticalClass};
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::game::zones::create_object;
    use engine::types::ability::{
        BounceSelection, EffectKind, QuantityRef, ResolvedAbility, TargetFilter,
    };
    use engine::types::card_type::CoreType;
    use engine::types::game_state::{
        GameState, PendingCast, StackEntry, StackEntryKind, TargetEffectDetail,
        TargetSelectionSlot, WaitingFor,
    };
    use engine::types::identifiers::{CardId, ObjectId};
    use engine::types::mana::ManaCost;
    use engine::types::player::PlayerId;
    use engine::types::zones::Zone;

    fn make_state() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state
    }

    fn add_creature(
        state: &mut GameState,
        owner: PlayerId,
        power: i32,
        toughness: i32,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(power));
        obj.set_toughness(Some(toughness));
        id
    }

    fn push_stack_entry(state: &mut GameState, effect: Effect, targets: Vec<TargetRef>) {
        let ability = ResolvedAbility::new(effect, targets, ObjectId(999), PlayerId(1));
        state.stack.push_back(StackEntry {
            id: ObjectId(state.next_object_id),
            source_id: ObjectId(999),
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                ability: Some(Box::new(ability)),
                card_id: CardId(999),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });
        state.next_object_id += 1;
    }

    fn counter_effect() -> Effect {
        Effect::Counter {
            target: TargetFilter::StackSpell,
            source_rider: None,
            countered_spell_zone: None,
        }
    }

    fn extra_turn(count: QuantityExpr) -> Effect {
        Effect::ExtraTurn {
            target: TargetFilter::Controller,
            count,
        }
    }

    #[test]
    fn spell_impact_values_each_extra_turn_and_uses_the_owning_node_context() {
        let mut state = make_state();
        let unrelated_id = push_spell(&mut state, PlayerId(1), 0, Effect::NoOp, vec![]);
        let unrelated = state
            .stack
            .iter()
            .find(|entry| entry.id == unrelated_id)
            .unwrap();
        assert_eq!(assess_spell_impact(&state, unrelated), 0.0);

        let one_id = push_spell(
            &mut state,
            PlayerId(1),
            0,
            extra_turn(QuantityExpr::Fixed { value: 1 }),
            vec![],
        );
        let one = state.stack.iter().find(|entry| entry.id == one_id).unwrap();
        assert_eq!(assess_spell_impact(&state, one), 5.0);

        let two_id = push_spell(
            &mut state,
            PlayerId(1),
            0,
            extra_turn(QuantityExpr::Fixed { value: 2 }),
            vec![],
        );
        let two = state.stack.iter().find(|entry| entry.id == two_id).unwrap();
        assert_eq!(assess_spell_impact(&state, two), 8.0);

        let source_card_id = CardId(state.next_object_id);
        let source_id = create_object(
            &mut state,
            source_card_id,
            PlayerId(1),
            "Context Spell".into(),
            Zone::Stack,
        );
        let mut root = ResolvedAbility::new(Effect::NoOp, vec![], source_id, PlayerId(1));
        root.chosen_x = Some(1);
        let mut child = ResolvedAbility::new(
            extra_turn(QuantityExpr::Ref {
                qty: QuantityRef::Variable { name: "X".into() },
            }),
            vec![],
            source_id,
            PlayerId(1),
        );
        child.chosen_x = Some(2);
        root.sub_ability = Some(Box::new(child));
        let mut root_one = root.clone();
        root_one
            .sub_ability
            .as_mut()
            .expect("dynamic child")
            .chosen_x = Some(1);
        let entry = StackEntry {
            id: ObjectId(state.next_object_id),
            source_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                ability: Some(Box::new(root)),
                card_id: CardId(state.next_object_id),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        };
        assert_eq!(assess_spell_impact(&state, &entry), 8.0);
        let one_entry = StackEntry {
            id: ObjectId(state.next_object_id + 1),
            source_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                ability: Some(Box::new(root_one)),
                card_id: CardId(state.next_object_id + 1),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        };
        assert_eq!(assess_spell_impact(&state, &one_entry), 5.0);
    }

    /// Sibling of [`push_stack_entry`] for multiplayer counter fixtures: the entry
    /// carries an explicit `controller` and is backed by a real object, so
    /// [`assess_spell_impact`] can read its mana value. Returns the entry id.
    fn push_spell(
        state: &mut GameState,
        controller: PlayerId,
        mana_value: u32,
        effect: Effect,
        targets: Vec<TargetRef>,
    ) -> ObjectId {
        let source_id = create_object(
            state,
            CardId(state.next_object_id),
            controller,
            "Spell".to_string(),
            Zone::Stack,
        );
        state.objects.get_mut(&source_id).unwrap().mana_cost = ManaCost::generic(mana_value);
        let ability = ResolvedAbility::new(effect, targets, source_id, controller);
        let id = source_id;
        state.stack.push_back(StackEntry {
            id,
            source_id,
            controller,
            kind: StackEntryKind::Spell {
                ability: Some(Box::new(ability)),
                card_id: CardId(id.0),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });
        id
    }

    #[test]
    fn server_target_selection_bounds_stack_damage_work() {
        use crate::auto_play::run_ai_action;
        use crate::config::{create_config, AiDifficulty, Platform};
        use crate::session::AiSession;
        use engine::game::replacement::measure_replacement_work;
        use engine::types::game_state::CastPaymentMode;
        use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
        use engine::types::phase::Phase;
        use rand::{rngs::SmallRng, SeedableRng};

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]); 3],
        );
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{B}{B}"))
            .id();
        scenario.add_enchantment_from_oracle(
            P0, "Everlasting Torment",
            "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
        );
        let targets: Vec<_> = (0..40)
            .map(|_| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id())
            .collect();
        scenario.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); targets.len()],
        );
        let shocks: Vec<_> = targets
            .iter()
            .map(|_| {
                scenario
                    .add_spell_to_hand_from_oracle(
                        P1,
                        "Shock",
                        true,
                        "Shock deals 2 damage to any target.",
                    )
                    .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
                    .id()
            })
            .collect();
        let mut runner = scenario.build();
        runner
            .pass_holding_team()
            .expect("pass to the Shock caster");
        for (shock, &target) in shocks.into_iter().zip(&targets) {
            runner.cast(shock).target_object(target).commit();
        }
        runner
            .pass_holding_team()
            .expect("pass to the Murder caster");
        assert_eq!(runner.state().stack.len(), targets.len());
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id: runner.state().objects[&spell].card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("announce removal");
        let state = runner.state_mut();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        assert!(
            engine::ai_support::build_decision_context(state)
                .candidates
                .len()
                >= targets.len()
        );
        let session = AiSession::arc_from_game(state);
        let mut config = create_config(AiDifficulty::VeryEasy, Platform::Native);
        config.search.time_budget_ms = Some(0);
        let mut rng = SmallRng::seed_from_u64(42);
        let (result, work) = measure_replacement_work(|| {
            run_ai_action(
                state,
                &[P0].into(),
                &[(P0, config)].into(),
                &mut rng,
                &session,
            )
        });
        let action = result
            .continue_value()
            .expect("server committed target")
            .action;
        assert!(
            matches!(action, GameAction::ChooseTarget { target: Some(TargetRef::Object(id)) } if targets.contains(&id))
        );
        assert!(
            work.static_walks <= 32 && work.legacy_object_scans == 0 && work.index_rebuilds == 1,
            "{work:?}"
        );
    }

    fn make_target_ctx(
        _state: &GameState,
        target_id: ObjectId,
        source_effect: Effect,
    ) -> (AiDecisionContext, CandidateAction) {
        let ability = ResolvedAbility::new(source_effect, Vec::new(), ObjectId(888), PlayerId(1));
        let pending_cast = PendingCast::new(ObjectId(888), CardId(888), ability, ManaCost::zero());
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::TargetSelection {
                player: PlayerId(1),
                pending_cast: Box::new(pending_cast),
                target_slots: vec![TargetSelectionSlot {
                    legal_targets: vec![TargetRef::Object(target_id)],
                    optional: false,
                    chooser: None,
                    effect_kind: EffectKind::NoOp,
                    effect_detail: TargetEffectDetail::None,
                }],
                mode_labels: Vec::new(),
                selection: Default::default(),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target_id)),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(1)), TacticalClass::Target),
        };
        (decision, candidate)
    }

    fn score_policy(
        state: &GameState,
        decision: &AiDecisionContext,
        candidate: &CandidateAction,
    ) -> f64 {
        let config = AiConfig::default();
        let ctx = PolicyContext {
            state,
            decision,
            candidate,
            ai_player: PlayerId(1),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        StackAwarenessPolicy.score(&ctx)
    }

    // --- Helper tests ---

    #[test]
    fn has_pending_removal_finds_destroy() {
        let mut state = make_state();
        let creature = add_creature(&mut state, PlayerId(0), 3, 3);
        push_stack_entry(
            &mut state,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(creature)],
        );
        assert!(has_pending_removal(&state, creature));
    }

    #[test]
    fn has_pending_removal_ignores_different_target() {
        let mut state = make_state();
        let creature_a = add_creature(&mut state, PlayerId(0), 3, 3);
        let creature_b = add_creature(&mut state, PlayerId(0), 2, 2);
        push_stack_entry(
            &mut state,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(creature_a)],
        );
        assert!(!has_pending_removal(&state, creature_b));
    }

    #[test]
    fn will_target_die_destroy() {
        let mut state = make_state();
        let creature = add_creature(&mut state, PlayerId(0), 3, 3);
        push_stack_entry(
            &mut state,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(creature)],
        );
        assert!(will_target_die_from_stack(&state, creature));
    }

    #[test]
    fn will_target_die_indestructible_survives_destroy() {
        let mut state = make_state();
        let creature = add_creature(&mut state, PlayerId(0), 3, 3);
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .keywords
            .push(Keyword::Indestructible);
        push_stack_entry(
            &mut state,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(creature)],
        );
        assert!(!will_target_die_from_stack(&state, creature));
    }

    #[test]
    fn exhausted_stack_forecast_keeps_cached_hits_and_declines_new_ones() {
        use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
        use engine::types::phase::Phase;

        for torment in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            if torment {
                scenario.add_enchantment_from_oracle(
                    P0, "Everlasting Torment",
                    "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
                );
            }
            let first = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
            let second = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
            let spells = [first, second].map(|target| {
                scenario.add_basic_land(P0, ManaColor::Red);
                let spell = scenario
                    .add_spell_to_hand_from_oracle(
                        P0,
                        "Shock",
                        true,
                        "Shock deals 2 damage to any target.",
                    )
                    .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
                    .id();
                (spell, target)
            });
            let mut runner = scenario.build();
            for (spell, target) in spells {
                runner.cast(spell).target_object(target).commit();
            }
            let state = runner.state();
            assert_eq!(state.stack.len(), 2);
            assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
            let mut stack = StackForecast::new(state);
            assert_eq!(stack_lethality(&mut stack, first), Some(true));
            while stack.damage.reserve_projection().is_some() {}
            assert_eq!(stack_lethality(&mut stack, first), Some(true));
            assert_eq!(
                stack_lethality(&mut stack, second),
                (!torment).then_some(true)
            );
            assert!(will_target_die_from_stack(state, second));
        }
    }

    #[test]
    fn will_target_die_lethal_damage() {
        let mut state = make_state();
        let creature = add_creature(&mut state, PlayerId(0), 2, 3);
        push_stack_entry(
            &mut state,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(creature)],
        );
        assert!(will_target_die_from_stack(&state, creature));
    }

    #[test]
    fn will_target_die_insufficient_damage() {
        let mut state = make_state();
        let creature = add_creature(&mut state, PlayerId(0), 2, 4);
        push_stack_entry(
            &mut state,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(creature)],
        );
        assert!(!will_target_die_from_stack(&state, creature));
    }

    #[test]
    fn will_target_die_bounce() {
        let mut state = make_state();
        let creature = add_creature(&mut state, PlayerId(0), 3, 3);
        push_stack_entry(
            &mut state,
            Effect::Bounce {
                target: TargetFilter::Any,
                destination: None,
                selection: BounceSelection::Targeted,
            },
            vec![TargetRef::Object(creature)],
        );
        assert!(will_target_die_from_stack(&state, creature));
    }

    // --- Policy-level tests ---

    #[test]
    fn no_penalty_when_different_targets() {
        let mut state = make_state();
        let creature_a = add_creature(&mut state, PlayerId(0), 3, 3);
        let creature_b = add_creature(&mut state, PlayerId(0), 2, 2);
        push_stack_entry(
            &mut state,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(creature_a)],
        );

        let (decision, candidate) = make_target_ctx(
            &state,
            creature_b,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
        );
        let score = score_policy(&state, &decision, &candidate);
        assert!(
            score.abs() < 0.01,
            "No penalty when targeting different creature, got {score}"
        );
    }

    #[test]
    fn empty_stack_no_penalty() {
        let mut state = make_state();
        let creature = add_creature(&mut state, PlayerId(0), 3, 3);

        let (decision, candidate) = make_target_ctx(
            &state,
            creature,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
        );
        let score = score_policy(&state, &decision, &candidate);
        assert!(
            score.abs() < 0.01,
            "No penalty with empty stack, got {score}"
        );
    }

    #[test]
    fn indestructible_not_penalized_second_removal() {
        let mut state = make_state();
        let creature = add_creature(&mut state, PlayerId(0), 3, 3);
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .keywords
            .push(Keyword::Indestructible);
        // First Destroy won't kill it (indestructible)
        push_stack_entry(
            &mut state,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(creature)],
        );

        // Second removal should still get partial penalty (there IS pending removal,
        // just not lethal)
        let (decision, candidate) = make_target_ctx(
            &state,
            creature,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 5 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
        );
        let score = score_policy(&state, &decision, &candidate);
        // Should get partial penalty (redundant_damage * 0.5), not full redundant_removal
        assert!(
            score < 0.0 && score > -5.0,
            "Should get partial penalty for indestructible, got {score}"
        );
    }

    /// Three players: B (P0) counters `victim_controller`'s spell. When the victim
    /// is C (P2), countering B's counter only resolves C's spell — the AI (P1)
    /// would be fighting someone else's fight for a card. Returns B's entry id.
    fn three_player_counter_war(victim_controller: PlayerId) -> (GameState, ObjectId) {
        let mut state = GameState::new(engine::types::format::FormatConfig::free_for_all(), 3, 42);
        state.turn_number = 2;
        let victim = push_spell(&mut state, victim_controller, 4, Effect::NoOp, Vec::new());
        let rival_counter = push_spell(
            &mut state,
            PlayerId(0),
            2,
            counter_effect(),
            vec![TargetRef::Object(victim)],
        );
        (state, rival_counter)
    }

    #[test]
    fn counter_target_rival_counter_on_third_party_spell_is_penalised() {
        let (state, rival_counter) = three_player_counter_war(PlayerId(2));
        let (decision, candidate) = make_target_ctx(&state, rival_counter, counter_effect());
        let score = score_policy(&state, &decision, &candidate);
        assert!(
            score <= -10.0,
            "A rival counter aimed at a third player's spell must not be a counter \
             target, got {score}"
        );
    }

    #[test]
    fn counter_target_rival_counter_on_own_spell_is_valued() {
        // PlayerId(1) is the AI seat that `score_policy` scores from.
        let (state, rival_counter) = three_player_counter_war(PlayerId(1));
        let (decision, candidate) = make_target_ctx(&state, rival_counter, counter_effect());
        let score = score_policy(&state, &decision, &candidate);
        assert!(
            score > 0.0,
            "A rival counter aimed at the AI's own spell is a legitimate counter \
             target, got {score}"
        );
    }

    const CHAOS_WARP: &str = "The owner of target permanent shuffles it into their library, then reveals the top card of their library. If it's a permanent card, they put it onto the battlefield.";

    const SWALLOWED_BY_LEVIATHAN: &str = "Choose target spell. Surveil 2, then counter the chosen spell unless its controller pays {1} for each card in your graveyard. (To surveil 2, look at the top two cards of your library, then put any number of them into your graveyard and the rest on top of your library in any order.)";
    const BOON_OF_EREBOS: &str =
        "Target creature gets +2/+0 until end of turn. Regenerate it. You lose 2 life.";
    const TAIL_SWIPE: &str = "Choose target creature you control and target creature you don't control. If you cast this spell during your main phase, the creature you control gets +1/+1 until end of turn. Then those creatures fight each other. (Each deals damage equal to its power to the other.)";
    const SELF_DESTRUCT: &str = "Target creature you control deals X damage to any other target and X damage to itself, where X is its power.";
    const ARC_TRAIL: &str =
        "Arc Trail deals 2 damage to any target and 1 damage to any other target.";
    const DISSECTION_PRACTICE: &str = "Target opponent loses 1 life and you gain 1 life.\nUp to one target creature gets +1/+1 until end of turn.\nUp to one target creature gets -1/-1 until end of turn.";
    const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
    const TEFERIS_PROTECTION: &str = "Until your next turn, your life total can't change and you gain protection from everything. All permanents you control phase out. (While they're phased out, they're treated as though they don't exist. They phase in before you untap during your untap step.)\nExile Teferi's Protection.";

    /// The chain of the stack entry `id`, node by node.
    fn chain_nodes(state: &GameState, id: ObjectId) -> Vec<ResolvedAbility> {
        let entry = state.stack.iter().find(|e| e.id == id).expect("entry");
        collect_resolved_abilities(entry.ability().expect("ability"))
            .into_iter()
            .cloned()
            .collect()
    }

    /// A stack object for a spell `controller` casts, with mana value `mana_value`.
    fn spell_object(state: &mut GameState, controller: PlayerId, mana_value: u32) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            controller,
            "Spell".to_string(),
            Zone::Stack,
        );
        state.objects.get_mut(&id).unwrap().mana_cost = ManaCost::generic(mana_value);
        id
    }

    /// Pushes `root` as a spell entry that shares its source object's id, as a
    /// cast spell's entry does.
    fn push_chain(state: &mut GameState, controller: PlayerId, root: ResolvedAbility) -> ObjectId {
        let id = root.source_id;
        state.stack.push_back(StackEntry {
            id,
            source_id: id,
            controller,
            kind: StackEntryKind::Spell {
                ability: Some(Box::new(root)),
                card_id: CardId(id.0),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });
        id
    }

    fn target_only(target: ObjectId, source: ObjectId, controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(target)],
            source,
            controller,
        )
    }

    fn destroy_node(
        filter: TargetFilter,
        targets: Vec<TargetRef>,
        source: ObjectId,
    ) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Destroy {
                target: filter,
                cant_regenerate: false,
            },
            targets,
            source,
            PlayerId(0),
        )
    }

    fn main_phase_runner(
        scenario: engine::game::scenario::GameScenario,
    ) -> engine::game::scenario::GameRunner {
        use engine::game::scenario::P0;
        use engine::types::phase::Phase;
        let mut runner = scenario.build();
        let s = runner.state_mut();
        s.turn_number = 3;
        s.active_player = P0;
        s.phase = Phase::PreCombatMain;
        s.waiting_for = WaitingFor::Priority { player: P0 };
        runner
    }

    /// CR 608.2c: Chaos Warp lowers to a `TargetOnly` declaration and a bound
    /// `ChangeZoneAll` move. The removal walk reads that move through the
    /// engine's shared classification and reach, so its live target is pending
    /// removal into its owner's library, and the single-object move is not
    /// valued as a board wipe.
    #[test]
    fn chaos_warp_on_the_stack_tucks_its_live_target() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let chaos_warp = scenario
            .add_spell_to_hand_from_oracle(P1, "Chaos Warp", true, CHAOS_WARP)
            .id();
        let mut runner = main_phase_runner(scenario);
        engine::game::engine::apply_as_current_for_simulation(
            runner.state_mut(),
            GameAction::PassPriority,
        )
        .expect("P0 passes priority");
        runner.cast(chaos_warp).target_object(bear).commit();
        let state = runner.state();
        let entry = state.stack.back().expect("Chaos Warp").clone();
        assert!(
            chain_nodes(state, entry.id)
                .iter()
                .any(|node| matches!(node.effect, Effect::ChangeZoneAll { .. })),
            "reach guard: the move is the bound ChangeZoneAll"
        );
        let steps: Vec<_> = removal_steps_acting_on(&mut StackForecast::new(state), bear)
            .into_iter()
            .map(|(step, _, _)| step)
            .collect();
        assert_eq!(
            steps,
            vec![RemovalStep::ChangeZone {
                destination: Zone::Library
            }]
        );
        assert!(will_target_die_from_stack(state, bear));
        assert!(
            assess_spell_impact(state, &entry) < 4.0,
            "a single declared target is not priced as a sweeper"
        );
    }

    #[test]
    fn swallowed_by_leviathan_still_answers_the_spell_it_chose() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::{ManaColor, ManaCostShard};
        use engine::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bear = scenario
            .add_creature_to_hand(P0, "Bear", 2, 2)
            .with_mana_cost(ManaCost::generic(2))
            .id();
        for _ in 0..2 {
            scenario.add_basic_land(P0, ManaColor::Green);
        }
        let swallowed = scenario
            .add_spell_to_hand_from_oracle(
                P1,
                "Swallowed by Leviathan",
                true,
                SWALLOWED_BY_LEVIATHAN,
            )
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 2,
            })
            .id();
        for _ in 0..3 {
            scenario.add_basic_land(P1, ManaColor::Blue);
        }
        // The counter's unless cost counts these, so it is not {0}.
        for _ in 0..3 {
            scenario.add_creature_to_graveyard(P1, "Dead", 1, 1);
        }
        let mut runner = main_phase_runner(scenario);
        runner.cast(bear).commit();
        let bear_spell = runner.state().stack.back().expect("the bear spell").id;
        engine::game::engine::apply_as_current_for_simulation(
            runner.state_mut(),
            GameAction::PassPriority,
        )
        .expect("P0 passes priority");
        runner.cast(swallowed).target_object(bear_spell).commit();
        let state = runner.state();
        let entry = state.stack.back().expect("Swallowed by Leviathan").clone();
        let counter = chain_nodes(state, entry.id)
            .into_iter()
            .find(|node| matches!(node.effect, Effect::Counter { .. }))
            .expect("reach guard: the chain counters");
        assert!(
            counter.targets.is_empty()
                && counter.effect.target_filter() == Some(&TargetFilter::Any),
            "reach guard: the counter declares nothing and names no parent anaphor"
        );
        assert!(has_pending_removal(state, bear_spell));
        assert!(will_target_die_from_stack(state, bear_spell));
        assert!(foreign_counter_target_of_ai(state, &entry, P0).is_some_and(|worth| worth > 0.0));
    }

    #[test]
    fn boon_of_erebos_does_not_make_its_creature_pending_removal() {
        use engine::game::scenario::{GameScenario, P0};
        use engine::types::mana::{ManaColor, ManaCostShard};
        use engine::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
        let boon = scenario
            .add_spell_to_hand_from_oracle(P0, "Boon of Erebos", true, BOON_OF_EREBOS)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 0,
            })
            .id();
        scenario.add_basic_land(P0, ManaColor::Black);
        let mut runner = scenario.build();
        runner.cast(boon).target_object(bear).commit();
        let state = runner.state();
        let nodes = chain_nodes(state, state.stack.back().expect("Boon").id);
        assert!(
            nodes[0].targets.contains(&TargetRef::Object(bear)),
            "reach guard: the chain targets the creature"
        );
        assert!(
            nodes
                .iter()
                .any(|node| matches!(effect_polarity(&node.effect), EffectPolarity::Harmful)),
            "reach guard: the chain has a harmful node"
        );
        assert!(!has_pending_removal(state, bear));
    }

    #[test]
    fn tail_swipe_harms_both_fighters() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::ManaColor;
        use engine::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let own = scenario.add_creature(P0, "Own", 3, 3).id();
        let theirs = scenario.add_creature(P1, "Theirs", 4, 4).id();
        let swipe = scenario
            .add_spell_to_hand_from_oracle(P0, "Tail Swipe", true, TAIL_SWIPE)
            .with_mana_cost(ManaCost::generic(1))
            .id();
        scenario.add_basic_land(P0, ManaColor::Green);
        let mut runner = scenario.build();
        runner.cast(swipe).target_objects(&[own, theirs]).commit();
        let state = runner.state();
        let nodes = chain_nodes(state, state.stack.back().expect("Tail Swipe").id);
        assert_eq!(
            nodes[0].targets,
            vec![TargetRef::Object(own)],
            "reach guard: the root declares only the caster's creature"
        );
        assert!(
            nodes
                .iter()
                .any(|node| matches!(node.effect, Effect::Fight { .. }) && node.targets.is_empty()),
            "reach guard: the fight declares nothing"
        );
        assert!(has_pending_removal(state, own));
        assert!(has_pending_removal(state, theirs));
    }

    #[test]
    fn self_destruct_harms_the_target_its_later_node_declares() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::{ManaColor, ManaCostShard};
        use engine::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let own = scenario.add_creature(P0, "Own", 3, 3).id();
        let other = scenario.add_creature(P1, "Other", 3, 3).id();
        let card = scenario
            .add_spell_to_hand_from_oracle(P0, "Self-Destruct", true, SELF_DESTRUCT)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            })
            .id();
        for _ in 0..2 {
            scenario.add_basic_land(P0, ManaColor::Red);
        }
        let mut runner = scenario.build();
        runner.cast(card).target_objects(&[own, other]).commit();
        let state = runner.state();
        let nodes = chain_nodes(state, state.stack.back().expect("Self-Destruct").id);
        assert!(
            !nodes[0].targets.contains(&TargetRef::Object(other)),
            "reach guard: the root does not target the other creature"
        );
        assert!(
            has_pending_removal(state, own),
            "control: the damage the creature deals itself is read"
        );
        assert!(has_pending_removal(state, other));
    }

    #[test]
    fn harm_aimed_elsewhere_in_the_chain_is_not_removal_of_the_roots_target() {
        let mut state = make_state();
        let aimed = add_creature(&mut state, PlayerId(1), 2, 2);
        let harmed = add_creature(&mut state, PlayerId(1), 2, 2);
        let source = spell_object(&mut state, PlayerId(0), 2);
        let mut root = target_only(aimed, source, PlayerId(0));
        root.sub_ability = Some(Box::new(destroy_node(
            TargetFilter::Any,
            vec![TargetRef::Object(harmed)],
            source,
        )));
        push_chain(&mut state, PlayerId(0), root);
        assert!(
            has_pending_removal(&state, harmed),
            "reach guard: the harmful child is read"
        );
        assert!(!has_pending_removal(&state, aimed));
    }

    #[test]
    fn a_harmful_child_inheriting_the_roots_target_is_removal_of_it() {
        let mut state = make_state();
        let aimed = add_creature(&mut state, PlayerId(1), 2, 2);
        let source = spell_object(&mut state, PlayerId(0), 2);
        let mut root = target_only(aimed, source, PlayerId(0));
        assert_eq!(
            effect_polarity(&root.effect),
            EffectPolarity::Contextual,
            "reach guard: the root is not harmful"
        );
        root.sub_ability = Some(Box::new(destroy_node(
            TargetFilter::ParentTarget,
            Vec::new(),
            source,
        )));
        push_chain(&mut state, PlayerId(0), root);
        assert!(has_pending_removal(&state, aimed));
        assert!(will_target_die_from_stack(&state, aimed));
    }

    #[test]
    fn arc_trail_kills_the_creature_its_second_node_damages() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::{ManaColor, ManaCostShard};
        use engine::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let grazed = scenario.add_creature(P1, "Grazed", 3, 3).id();
        let killed = scenario.add_creature(P1, "Killed", 1, 1).id();
        let card = scenario
            .add_spell_to_hand_from_oracle(P0, "Arc Trail", true, ARC_TRAIL)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            })
            .id();
        for _ in 0..2 {
            scenario.add_basic_land(P0, ManaColor::Red);
        }
        let mut runner = scenario.build();
        runner.cast(card).target_objects(&[grazed, killed]).commit();
        let state = runner.state();
        let nodes = chain_nodes(state, state.stack.back().expect("Arc Trail").id);
        assert_eq!(
            nodes
                .iter()
                .map(|node| node.targets.clone())
                .collect::<Vec<_>>(),
            vec![
                vec![TargetRef::Object(grazed)],
                vec![TargetRef::Object(killed)]
            ],
            "reach guard: each damage node declares its own creature"
        );
        assert!(will_target_die_from_stack(state, killed));
        assert!(!will_target_die_from_stack(state, grazed));
    }

    #[test]
    fn dissection_practice_pump_below_its_life_loss_earns_no_pump_response() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::{ManaColor, ManaCostShard};
        use engine::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let pumped = scenario.add_creature(P0, "Pumped", 2, 2).id();
        let shrunk = scenario.add_creature(P1, "Shrunk", 3, 3).id();
        let card = scenario
            .add_spell_to_hand_from_oracle(P0, "Dissection Practice", true, DISSECTION_PRACTICE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 0,
            })
            .id();
        scenario.add_basic_land(P0, ManaColor::Black);
        let mut runner = scenario.build();
        runner
            .cast(card)
            .target_player(P1)
            .target_objects(&[pumped, shrunk])
            .commit();
        let state = runner.state();
        let nodes = chain_nodes(state, state.stack.back().expect("Dissection Practice").id);
        assert!(
            !nodes[0].targets.contains(&TargetRef::Object(pumped)),
            "reach guard: the root does not target the pumped creature"
        );
        assert!(
            nodes
                .iter()
                .any(|node| matches!(node.effect, Effect::Pump { .. })
                    && node.targets == vec![TargetRef::Object(pumped)]),
            "reach guard: a pump node declares it"
        );
        // The AI in `make_target_ctx` is `PlayerId(1)`; the pump is P0's.
        let pump_response = |state: &GameState| {
            let (decision, candidate) = make_target_ctx(
                state,
                pumped,
                Effect::Destroy {
                    target: TargetFilter::Any,
                    cant_regenerate: false,
                },
            );
            score_policy(state, &decision, &candidate)
        };
        // The pump follows the life loss, which the engine does not answer
        // past.
        let score = pump_response(state);
        assert_eq!(score, 0.0);

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let pumped = scenario.add_creature(P0, "Pumped", 2, 2).id();
        let card = scenario
            .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            })
            .id();
        scenario.add_basic_land(P0, ManaColor::Green);
        let mut runner = scenario.build();
        runner.cast(card).target_object(pumped).commit();
        let (decision, candidate) = make_target_ctx(
            runner.state(),
            pumped,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
        );
        let score = score_policy(runner.state(), &decision, &candidate);
        assert!(
            score > 0.0,
            "reach guard: a pump that is its entry's first instruction earns the response, got {score}"
        );
    }

    #[test]
    fn a_counter_aimed_elsewhere_in_the_chain_does_not_threaten_the_ais_spell() {
        let mut state = make_state();
        let ai_spell = spell_object(&mut state, PlayerId(1), 4);
        push_chain(
            &mut state,
            PlayerId(1),
            ResolvedAbility::new(Effect::NoOp, Vec::new(), ai_spell, PlayerId(1)),
        );
        let rival_spell = spell_object(&mut state, PlayerId(0), 4);
        push_chain(
            &mut state,
            PlayerId(0),
            ResolvedAbility::new(Effect::NoOp, Vec::new(), rival_spell, PlayerId(0)),
        );
        let worth = |state: &mut GameState, countered: ObjectId| {
            let source = spell_object(state, PlayerId(0), 2);
            let mut root = ResolvedAbility::new(
                Effect::TargetOnly {
                    target: TargetFilter::StackSpell,
                },
                vec![TargetRef::Object(ai_spell)],
                source,
                PlayerId(0),
            );
            root.sub_ability = Some(Box::new(ResolvedAbility::new(
                counter_effect(),
                vec![TargetRef::Object(countered)],
                source,
                PlayerId(0),
            )));
            let id = push_chain(state, PlayerId(0), root);
            let entry = state.stack.iter().find(|e| e.id == id).cloned().unwrap();
            let worth = foreign_counter_target_of_ai(state, &entry, PlayerId(1));
            state.stack.pop_back();
            worth
        };
        assert!(
            worth(&mut state, ai_spell).is_some_and(|worth| worth > 0.0),
            "reach guard: a counter node aimed at the AI's spell is read"
        );
        assert_eq!(worth(&mut state, rival_spell), Some(0.0));
    }

    #[test]
    fn an_entry_below_a_stack_object_does_not_answer_it() {
        let mut state = make_state();
        let spell = spell_object(&mut state, PlayerId(1), 4);
        push_chain(
            &mut state,
            PlayerId(1),
            ResolvedAbility::new(Effect::NoOp, Vec::new(), spell, PlayerId(1)),
        );
        let counter_source = spell_object(&mut state, PlayerId(0), 2);
        let counter = push_chain(
            &mut state,
            PlayerId(0),
            ResolvedAbility::new(
                counter_effect(),
                vec![TargetRef::Object(spell)],
                counter_source,
                PlayerId(0),
            ),
        );
        let counter_entry = |state: &GameState| {
            state
                .stack
                .iter()
                .find(|e| e.id == counter)
                .cloned()
                .unwrap()
        };
        assert!(
            has_pending_removal(&state, spell),
            "control: above the spell"
        );
        assert!(
            will_target_die_from_stack(&state, spell),
            "control: above the spell"
        );
        assert!(
            foreign_counter_target_of_ai(&state, &counter_entry(&state), PlayerId(1))
                .is_some_and(|worth| worth > 0.0),
            "control: above the spell"
        );
        state.stack.swap(0, 1);
        assert_eq!(
            state.stack.back().map(|e| e.id),
            Some(spell),
            "reach guard: the spell now resolves first"
        );
        assert!(!has_pending_removal(&state, spell));
        assert!(!will_target_die_from_stack(&state, spell));
        assert_eq!(
            foreign_counter_target_of_ai(&state, &counter_entry(&state), PlayerId(1)),
            Some(0.0)
        );
    }

    #[test]
    fn a_spell_that_exiles_itself_is_not_its_own_pending_removal() {
        use engine::game::scenario::{GameScenario, P0};
        use engine::types::mana::ManaColor;
        use engine::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let card = scenario
            .add_spell_to_hand_from_oracle(P0, "Teferi's Protection", true, TEFERIS_PROTECTION)
            .with_mana_cost(ManaCost::generic(1))
            .id();
        scenario.add_basic_land(P0, ManaColor::White);
        let mut runner = scenario.build();
        runner.cast(card).commit();
        // The exile follows an instruction the engine does not answer past,
        // so it does not answer the exile; with the instructions before it
        // made `NoOp`s it does.
        let mut state = runner.state().clone();
        let entry_id = state.stack.back().expect("Teferi's Protection").id;
        let mut node = state
            .stack
            .back_mut()
            .and_then(StackEntry::ability_mut)
            .expect("Teferi's Protection");
        while node.sub_ability.is_some() {
            node.effect = Effect::NoOp;
            node = node.sub_ability.as_deref_mut().expect("a node below");
        }
        let entry = state.stack.back().expect("Teferi's Protection");
        assert!(
            stack_entry_node_reach(&state, entry).iter().any(|reach| {
                acts_on(reach, entry_id)
                    && matches!(effect_polarity(&reach.node.effect), EffectPolarity::Harmful)
            }),
            "reach guard: a harmful node of the spell acts on the spell itself"
        );
        assert!(!has_pending_removal(&state, entry_id));
        assert!(!will_target_die_from_stack(&state, entry_id));
    }

    const CHANCELLOR_OF_THE_ANNEX: &str = "You may reveal this card from your opening hand. If you do, when each opponent casts their first spell of the game, counter that spell unless that player pays {1}.\nFlying\nWhenever an opponent casts a spell, counter it unless that player pays {1}.";

    #[test]
    fn a_counter_trigger_threatens_the_spell_that_triggered_it() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::ManaColor;
        use engine::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let chancellor = scenario
            .add_creature_from_oracle(P0, "Chancellor of the Annex", 5, 6, CHANCELLOR_OF_THE_ANNEX)
            .id();
        let bear = scenario
            .add_creature_to_hand(P1, "Bear", 2, 2)
            .with_mana_cost(ManaCost::generic(2))
            .id();
        for _ in 0..2 {
            scenario.add_basic_land(P1, ManaColor::Green);
        }
        let mut runner = scenario.build();
        let s = runner.state_mut();
        s.turn_number = 3;
        s.active_player = P1;
        s.waiting_for = WaitingFor::Priority { player: P1 };
        s.priority_player = P1;
        runner.cast(bear).commit();
        for _ in 0..6 {
            if runner.state().stack.back().map(|e| e.source_id) == Some(chancellor) {
                break;
            }
            runner.act(GameAction::PassPriority).expect("pass priority");
        }
        let state = runner.state();
        let entry = state
            .stack
            .back()
            .filter(|e| e.source_id == chancellor)
            .expect("reach guard: the Chancellor trigger is on top");
        assert!(
            entry.ability().is_some_and(|root| root.targets.is_empty()),
            "reach guard: the trigger declares no target"
        );
        assert!(foreign_counter_target_of_ai(state, entry, P1).is_some_and(|worth| worth > 0.0));
        assert!(has_pending_removal(state, bear));
    }

    const SHOCK: &str = "Shock deals 2 damage to any target.";
    const CANCEL: &str = "Counter target spell.";
    const SUPREME_VERDICT: &str = "This spell can't be countered.\nDestroy all creatures.";
    const PRODIGAL_PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";
    const KRAUL_HARPOONER: &str = "Reach\nUndergrowth — When this creature enters, choose up to one target creature you don't control with flying. This creature gets +X/+0 until end of turn, where X is the number of creature cards in your graveyard, then you may have this creature fight that creature.";

    /// P0 casts Shock at P1's creature with toughness `toughness` and
    /// `keywords`.
    fn shock_at(
        toughness: i32,
        keywords: &[Keyword],
    ) -> (engine::game::scenario::GameRunner, ObjectId) {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::{ManaColor, ManaCostShard};
        use engine::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let victim = {
            let mut builder = scenario.add_creature(P1, "Victim", 2, toughness);
            for keyword in keywords {
                builder.with_keyword(keyword.clone());
            }
            builder.id()
        };
        let shock = scenario
            .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            })
            .id();
        scenario.add_basic_land(P0, ManaColor::Red);
        let mut runner = scenario.build();
        runner.cast(shock).target_object(victim).commit();
        (runner, victim)
    }

    #[test]
    fn indestructible_survives_lethal_damage_on_the_stack() {
        let (runner, victim) = shock_at(2, &[]);
        assert!(
            will_target_die_from_stack(runner.state(), victim),
            "reach guard: 2 damage kills a plain 2-toughness creature"
        );
        let (runner, victim) = shock_at(2, &[Keyword::Indestructible]);
        assert!(
            has_pending_removal(runner.state(), victim),
            "reach guard: the damage node acts on the creature"
        );
        assert!(!will_target_die_from_stack(runner.state(), victim));
    }

    /// A 1/1 of P1's with `keyword` pings P0's creature with toughness
    /// `toughness` and `victim_keywords`: the activation, on the stack.
    fn ping_at(
        keyword: Option<Keyword>,
        toughness: i32,
        victim_keywords: &[Keyword],
    ) -> (GameState, ObjectId) {
        use engine::game::ability_utils::build_resolved_from_def_with_targets;
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let victim = {
            let mut builder = scenario.add_creature(P0, "Victim", 1, toughness);
            for keyword in victim_keywords {
                builder.with_keyword(keyword.clone());
            }
            builder.id()
        };
        let pinger = {
            let mut builder = scenario.add_creature_from_oracle(
                P1,
                "Prodigal Pyromancer",
                1,
                1,
                PRODIGAL_PYROMANCER,
            );
            if let Some(keyword) = keyword {
                builder.with_keyword(keyword);
            }
            builder.id()
        };
        let mut state = scenario.build().state().clone();
        let ability = build_resolved_from_def_with_targets(
            &state.objects[&pinger].abilities[0],
            pinger,
            P1,
            vec![TargetRef::Object(victim)],
        );
        let id = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        state.stack.push_back(StackEntry {
            id,
            source_id: pinger,
            controller: P1,
            kind: StackEntryKind::ActivatedAbility {
                source_id: pinger,
                ability: Box::new(ability),
            },
        });
        (state, victim)
    }

    #[test]
    fn deathtouch_and_wither_are_read_from_the_damage_source() {
        let (state, victim) = ping_at(None, 5, &[]);
        assert!(
            has_pending_removal(&state, victim),
            "reach guard: the ping acts on the creature"
        );
        assert!(!will_target_die_from_stack(&state, victim));
        let (state, victim) = ping_at(Some(Keyword::Deathtouch), 5, &[]);
        assert!(will_target_die_from_stack(&state, victim));

        let (state, victim) = ping_at(None, 1, &[Keyword::Indestructible]);
        assert!(
            !will_target_die_from_stack(&state, victim),
            "reach guard: marked damage does not kill an indestructible creature"
        );
        let (state, victim) = ping_at(Some(Keyword::Wither), 1, &[Keyword::Indestructible]);
        assert!(will_target_die_from_stack(&state, victim));
    }

    #[test]
    fn ballista_deathtouch_kills_through_solemnity_under_torment() {
        use crate::context::AiContext;
        use crate::policies::context::{PolicyContext, SearchDepth};
        use crate::policies::removal_lethality::{
            lethality_bonus, pending_damage_to_object, PendingDamage,
        };
        use engine::types::counter::CounterType;
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 2],
        );
        let ballista = scenario
            .add_creature_from_oracle(
                P0, "Walking Ballista", 0, 0,
                "This creature enters with X +1/+1 counters on it.\n{4}: Put a +1/+1 counter on this creature.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target.",
            )
            .as_artifact_creature()
            .id();
        scenario.with_counter(ballista, CounterType::Plus1Plus1, 2);
        let collar = scenario
            .add_artifact_from_oracle(
                P0, "Basilisk Collar",
                "Equipped creature has deathtouch and lifelink. (Any amount of damage it deals to a creature is enough to destroy it. Damage dealt by this creature also causes you to gain that much life.)\nEquip {2} ({2}: Attach to target creature you control. Equip only as a sorcery.)",
            )
            .with_subtypes(vec!["Equipment"])
            .id();
        scenario.add_enchantment_from_oracle(
            P0, "Everlasting Torment",
            "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
        );
        scenario.add_enchantment_from_oracle(
            P1, "Solemnity",
            "Players can't get counters.\nCounters can't be put on artifacts, creatures, enchantments, or lands.",
        );
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let mut runner = scenario.build();
        engine::game::layers::evaluate_layers(runner.state_mut());
        runner.activate(collar, 0).target_object(ballista).resolve();
        assert!(runner.state().objects[&ballista].has_keyword(&Keyword::Deathtouch));
        let ping_index = runner.state().objects[&ballista]
            .abilities
            .iter()
            .position(|ability| matches!(ability.effect.as_ref(), Effect::DealDamage { .. }))
            .expect("Walking Ballista's damage ability");
        runner
            .act(GameAction::ActivateAbility {
                source_id: ballista,
                ability_index: ping_index,
                payment_mode: Default::default(),
            })
            .expect("announce the Ballista ping");
        let state = runner.state();
        let decision = engine::ai_support::build_decision_context(state);
        let target_action = GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        };
        let candidate = decision
            .candidates
            .iter()
            .find(|candidate| candidate.action == target_action)
            .expect("Grizzly Bears is a legal target");
        let config = AiConfig::default();
        let context = AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate,
            ai_player: P0,
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: SearchDepth::Root,
        };
        assert_eq!(
            pending_damage_to_object(&ctx, bears),
            PendingDamage::Dealt(DamageOutcome {
                deathtouch: true,
                ..DamageOutcome::default()
            }),
        );
        assert!(lethality_bonus(&ctx, bears, &state.objects[&bears]) > 0.0);
        runner.act(target_action).expect("target Grizzly Bears");
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(runner.state().stack[0].source_id, ballista);
        let predicted_death = will_target_die_from_stack(runner.state(), bears);
        assert!(predicted_death);
        runner.resolve_top();
        let state = runner.state();
        assert!(state.stack.is_empty());
        assert_eq!(
            state.objects[&bears].zone == Zone::Graveyard,
            predicted_death
        );
        assert!(
            !state.counter_added_this_turn.entries().iter().any(|entry| {
                entry.record.object_id == bears
                    && entry.record.counter_type == CounterType::Minus1Minus1
            })
        );
    }

    fn darksteel_myr(scenario: &mut GameScenario) -> ObjectId {
        scenario
                .add_creature(P1, "Darksteel Myr", 0, 1)
                .as_artifact_creature()
                .from_oracle_text_with_keywords(
                    &["Indestructible"],
                    r#"Indestructible (Damage and effects that say "destroy" don't destroy this creature. If its toughness is 0 or less, it still dies.)"#,
                )
                .id()
    }

    /// CR 120.2b + CR 702.90c: the attacking creature deals the damage, so
    /// its infect determines whether the Myr gets counters or marked damage.
    #[test]
    fn extra_arms_stack_lethality_tracks_attacking_dealer() {
        use engine::game::combat::AttackTarget;
        use engine::types::counter::CounterType;
        use engine::types::phase::Phase;

        for infect in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let attacker = if infect {
                scenario.add_creature(P0, "Glistener Elf", 1, 1)
                    .from_oracle_text_with_keywords(
                        &["Infect"],
                        "Infect (This creature deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)",
                    ).id()
            } else {
                scenario
                    .add_creature_from_oracle(P0, "Llanowar Elves", 1, 1, "{T}: Add {G}.")
                    .id()
            };
            let aura = scenario.add_enchantment_from_oracle(
                P0, "Extra Arms",
                "Enchant creature\nWhenever enchanted creature attacks, it deals 2 damage to any target.",
            ).with_subtypes(vec!["Aura"]).id();
            let myr = darksteel_myr(&mut scenario);
            let mut runner = scenario.build();
            engine::game::effects::attach::attach_to(runner.state_mut(), aura, attacker);
            engine::game::layers::evaluate_layers(runner.state_mut());
            runner.advance_to_combat();
            runner
                .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
                .expect("attack alone");
            assert!(matches!(
                &runner.state().waiting_for,
                WaitingFor::TriggerTargetSelection { player: P0, selection, .. }
                    if selection.current_legal_targets.contains(&TargetRef::Object(myr))
            ));
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(myr)),
                })
                .expect("target Darksteel Myr with Extra Arms");
            let state = runner.state();
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(state.stack.len(), 1);
            assert_eq!(state.stack[0].source_id, aura);
            assert_eq!(
                state.objects[&attacker].has_keyword(&Keyword::Infect),
                infect
            );
            assert!(state.objects[&myr].has_keyword(&Keyword::Indestructible));
            let predicted = will_target_die_from_stack(state, myr);
            assert_eq!(predicted, infect);
            runner.resolve_top();
            let state = runner.state();
            assert!(state.stack.is_empty());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            // CR 704.5f + CR 702.12b: zero toughness bypasses indestructible.
            if predicted {
                assert_eq!(state.objects[&myr].zone, Zone::Graveyard);
                assert!(state
                    .counter_added_this_turn
                    .entries()
                    .iter()
                    .any(|entry| entry.record.object_id == myr
                        && entry.record.counter_type == CounterType::Minus1Minus1
                        && entry.record.count == 2));
            } else {
                assert_eq!(state.objects[&myr].zone, Zone::Battlefield);
                assert_eq!(state.objects[&myr].damage_marked(Reader::Outside), 2);
            }
        }
    }

    fn tainted_strike(scenario: &mut GameScenario) -> ObjectId {
        use engine::types::mana::parse_mtgjson_mana_cost;
        scenario
                .add_spell_to_hand_from_oracle(P0, "Tainted Strike", true,
                    "Target creature gets +1/+0 and gains infect until end of turn. (It deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)")
                .with_mana_cost(parse_mtgjson_mana_cost("{B}"))
                .id()
    }

    /// CR 602.2b + CR 608.2h: sacrifice is paid before the pending ability
    /// deals damage. The dealer's last-known infect changes the result under
    /// CR 120.3d and can kill an indestructible creature under CR 704.5f.
    #[test]
    fn sacrificed_fanatic_uses_last_known_infect() {
        use engine::types::counter::CounterType;
        use engine::types::game_state::CastPaymentMode;
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::phase::Phase;

        for infect in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.with_mana_pool(
                P0,
                vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![])],
            );
            let fanatic = scenario
                .add_creature_from_oracle(
                    P0,
                    "Mogg Fanatic",
                    1,
                    1,
                    "Sacrifice this creature: It deals 1 damage to any target.",
                )
                .id();
            let myr = darksteel_myr(&mut scenario);
            let strike = tainted_strike(&mut scenario);
            let mut runner = scenario.build();
            engine::game::layers::evaluate_layers(runner.state_mut());
            if infect {
                runner.cast(strike).target_object(fanatic).resolve();
            }
            assert_eq!(
                runner.state().objects[&fanatic].has_keyword(&Keyword::Infect),
                infect
            );
            assert!(runner.state().objects[&myr].has_keyword(&Keyword::Indestructible));
            runner
                .act(GameAction::ActivateAbility {
                    source_id: fanatic,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("announce Mogg Fanatic's ability");
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ));
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(myr)),
                })
                .expect("target Darksteel Myr");
            let state = runner.state();
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(state.stack.len(), 1);
            assert_eq!(state.stack[0].source_id, fanatic);
            assert_eq!(state.objects[&fanatic].zone, Zone::Graveyard);
            assert!(!state.objects[&fanatic].has_keyword(&Keyword::Infect));
            assert_eq!(state.objects[&myr].zone, Zone::Battlefield);
            let predicted = will_target_die_from_stack(state, myr);
            assert_eq!(
                predicted, infect,
                "pending Fanatic damage with infect={infect}"
            );
            runner.resolve_top();
            let state = runner.state();
            assert!(state.stack.is_empty());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            let target = &state.objects[&myr];
            assert_eq!(
                target.zone,
                if predicted {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            );
            assert_eq!(
                state
                    .counter_added_this_turn
                    .entries()
                    .iter()
                    .any(|entry| entry.record.object_id == myr
                        && entry.record.counter_type == CounterType::Minus1Minus1
                        && entry.record.count == 1),
                infect
            );
            if !infect {
                assert_eq!(target.damage_marked(Reader::Outside), 1);
            }
        }
    }

    #[test]
    fn asmo_self_damage_uses_the_myrs_infect_and_protection() {
        use engine::types::counter::CounterType;
        use engine::types::game_state::{CastPaymentMode, PayCostKind};
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::phase::Phase;

        for (torment, infect, protected, expected_counters) in [
            (false, true, false, 6),
            (false, true, true, 0),
            (false, false, false, 0),
            (true, false, false, 6),
            (true, false, true, 6),
        ] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.with_mana_pool(
                P0,
                vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![])],
            );
            scenario.with_mana_pool(
                P1,
                vec![ManaUnit::new(
                    ManaType::Colorless,
                    ObjectId(0),
                    false,
                    vec![],
                )],
            );
            let myr = darksteel_myr(&mut scenario);
            let asmo = scenario
                .add_creature_from_oracle(
                    P0, "Asmoranomardicadaistinaculdacar", 3, 3,
                    "As long as you've discarded a card this turn, you may pay {B/R} to cast this spell.\nWhen Asmoranomardicadaistinaculdacar enters, you may search your library for a card named The Underworld Cookbook, reveal it, put it into your hand, then shuffle.\nSacrifice two Foods: Target creature deals 6 damage to itself.",
                )
                .id();
            let foods = [0, 1].map(|_| {
                scenario
                    .add_artifact_from_oracle(P0, "Candy Trail", "When this artifact enters, scry 2.\n{2}, {T}, Sacrifice this artifact: You gain 3 life and draw a card.")
                    .with_subtypes(vec!["Food", "Clue"])
                    .id()
            });
            let strike = tainted_strike(&mut scenario);
            let tower = scenario
                .add_land_from_oracle(P1, "Tower of the Magistrate",
                    "{T}: Add {C}.\n{1}, {T}: Target creature gains protection from artifacts until end of turn.")
                .id();
            if torment {
                scenario.add_enchantment_from_oracle(
                    P0, "Everlasting Torment",
                    "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
                );
            }
            let mut runner = scenario.build();
            engine::game::layers::evaluate_layers(runner.state_mut());
            if infect {
                runner.cast(strike).target_object(myr).resolve();
            }
            assert!(runner.state().objects[&myr].has_keyword(&Keyword::Indestructible));
            assert_eq!(
                runner.state().objects[&myr].has_keyword(&Keyword::Infect),
                infect
            );

            let asmo_index = runner.state().objects[&asmo]
                .abilities
                .iter()
                .position(|ability| ability.kind == engine::types::ability::AbilityKind::Activated)
                .expect("Asmo's activated ability");
            runner
                .act(GameAction::ActivateAbility {
                    source_id: asmo,
                    ability_index: asmo_index,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("announce Asmo's ability");
            let mut paid_foods = false;
            for _ in 0..4 {
                let action = match &runner.state().waiting_for {
                    WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(myr)),
                    },
                    WaitingFor::PayCost {
                        player: P0,
                        kind: PayCostKind::Sacrifice,
                        count: 2,
                        choices,
                        ..
                    } => {
                        assert!(foods.iter().all(|food| choices.contains(food)));
                        paid_foods = true;
                        GameAction::SelectCards {
                            cards: foods.to_vec(),
                        }
                    }
                    WaitingFor::Priority { .. } => break,
                    other => panic!("Asmo activation stopped at {other:?}"),
                };
                runner.act(action).expect("complete Asmo's activation");
            }
            assert_eq!(runner.state().stack.len(), 1);
            assert_eq!(runner.state().stack[0].source_id, asmo);
            assert!(paid_foods, "Asmo must reach the two-Food payment");
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            assert!(foods
                .iter()
                .all(|food| runner.state().objects[food].zone == Zone::Graveyard));

            let unprotected_damage_node = protected.then(|| {
                let state = runner.state();
                let hit = stack_entry_node_reach(state, &state.stack[0])
                    .into_iter()
                    .find(|step| {
                        acts_on(step, myr) && matches!(step.node.effect, Effect::DealDamage { .. })
                    })
                    .expect("self-damage reaches the Myr before protection");
                assert_eq!(hit.damage_source.map(|source| source.source_id), Some(myr));
                (hit.node.clone(), hit.damage_source, hit.damage_shares)
            });
            if protected {
                if matches!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { player: P0 }
                ) {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass to the Tower's controller");
                }
                runner
                    .act(GameAction::ActivateAbility {
                        source_id: tower,
                        ability_index: 1,
                        payment_mode: CastPaymentMode::Auto,
                    })
                    .expect("announce Tower's protection ability");
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(myr)),
                    })
                    .expect("target the Myr with Tower");
                if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pay Tower's generic mana cost");
                }
                assert_eq!(runner.state().stack.len(), 2);
                assert_eq!(runner.state().stack[1].source_id, tower);
                runner.resolve_top();
                assert!(
                    runner.state().objects[&myr].has_keyword(&Keyword::Protection(
                        engine::types::keywords::ProtectionTarget::CardType("artifacts".into())
                    ))
                );
            }

            let state = runner.state();
            assert_eq!(state.stack.len(), 1);
            let reach = stack_entry_node_reach(state, &state.stack[0]);
            let hit = reach.iter().find(|step| {
                acts_on(step, myr) && matches!(step.node.effect, Effect::DealDamage { .. })
            });
            let predicted_counters = if protected && !torment {
                assert!(
                    hit.is_none(),
                    "fresh reach must exclude prevented self-damage"
                );
                // Fresh reach filters prevented hits before node_damage can check the dealer.
                let (node, damage_source, damage_shares) =
                    unprotected_damage_node.expect("captured damage node");
                let probe = NodeReach {
                    node: &node,
                    acted_on: vec![TargetRef::Object(myr)],
                    damage_source,
                    damage_shares,
                };
                let target = &state.objects[&myr];
                let outcome = node_damage(
                    &mut StackForecast::new(state),
                    state.stack[0].id,
                    &probe,
                    target,
                )
                .expect("fixed self-damage");
                assert_eq!(outcome.minus_counters, 0);
                assert!(!outcome_is_lethal(target, &outcome));
                0
            } else {
                let hit = hit.expect("unprevented self-damage reaches the Myr");
                assert_eq!(hit.damage_source.map(|source| source.source_id), Some(myr));
                node_damage(
                    &mut StackForecast::new(state),
                    state.stack[0].id,
                    hit,
                    &state.objects[&myr],
                )
                .expect("fixed self-damage prediction")
                .minus_counters
            };
            let predicted_death = will_target_die_from_stack(state, myr);
            assert_eq!(
                stack_damage_would_result_in_counters(state, None, &TargetRef::Object(myr)),
                torment,
            );

            runner.resolve_top();
            let state = runner.state();
            assert!(state.stack.is_empty());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            let counters: u32 = state
                .counter_added_this_turn
                .entries()
                .iter()
                .filter(|entry| {
                    entry.record.object_id == myr
                        && entry.record.counter_type == CounterType::Minus1Minus1
                })
                .map(|entry| entry.counters_placed())
                .sum();
            let expected_death = expected_counters > 0;
            let died = state.objects[&myr].zone == Zone::Graveyard;
            assert_eq!(
                (counters, died),
                (expected_counters, expected_death),
                "Torment: {torment}, infect: {infect}, protection: {protected}",
            );
            assert_eq!(
                state.objects[&myr].zone,
                if expected_death {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            );
            assert_eq!((predicted_counters, predicted_death), (counters, died));
        }
    }

    #[test]
    fn damage_another_object_deals_is_not_read_from_the_nodes_source() {
        let (mut state, victim) = ping_at(Some(Keyword::Deathtouch), 5, &[]);
        let dealer = add_creature(&mut state, PlayerId(1), 1, 1);
        let node = state
            .stack
            .back_mut()
            .and_then(StackEntry::ability_mut)
            .expect("the ping");
        let Effect::DealDamage { damage_source, .. } = &mut node.effect else {
            panic!("the ping deals damage");
        };
        *damage_source = Some(engine::types::ability::DamageSource::Target);
        node.targets = vec![TargetRef::Object(dealer), TargetRef::Object(victim)];
        let entry = state.stack.back().expect("the ping");
        assert!(
            stack_entry_node_reach(&state, entry)
                .iter()
                .any(|reach| acts_on(reach, victim)),
            "reach guard: the damage acts on the creature"
        );
        assert!(!will_target_die_from_stack(&state, victim));
    }

    #[test]
    fn a_spell_that_cant_be_countered_is_not_threatened_by_a_counter() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::ManaColor;
        use engine::types::phase::Phase;
        for uncounterable in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let spell = if uncounterable {
                scenario
                    .add_spell_to_hand_from_oracle(P0, "Supreme Verdict", false, SUPREME_VERDICT)
                    .with_mana_cost(ManaCost::generic(1))
                    .id()
            } else {
                scenario
                    .add_creature_to_hand(P0, "Bear", 2, 2)
                    .with_mana_cost(ManaCost::generic(1))
                    .id()
            };
            scenario.add_basic_land(P0, ManaColor::White);
            let cancel = scenario
                .add_spell_to_hand_from_oracle(P1, "Cancel", true, CANCEL)
                .with_mana_cost(ManaCost::generic(1))
                .id();
            scenario.add_basic_land(P1, ManaColor::Blue);
            let mut runner = main_phase_runner(scenario);
            runner.cast(spell).commit();
            let spell = runner.state().stack.back().expect("the AI's spell").id;
            engine::game::engine::apply_as_current_for_simulation(
                runner.state_mut(),
                GameAction::PassPriority,
            )
            .expect("P0 passes priority");
            runner.cast(cancel).target_object(spell).commit();
            let state = runner.state();
            let entry = state.stack.back().expect("Cancel");
            assert!(
                stack_entry_node_reach(state, entry)
                    .iter()
                    .any(|reach| acts_on(reach, spell)),
                "reach guard: the counter acts on the spell"
            );
            let worth = foreign_counter_target_of_ai(state, entry, P0);
            if uncounterable {
                assert!(!will_target_die_from_stack(state, spell));
                assert_eq!(worth, Some(0.0));
            } else {
                assert!(will_target_die_from_stack(state, spell), "control");
                assert!(worth.is_some_and(|worth| worth > 0.0), "control");
            }
        }
    }

    /// `score_pump_response` for `PlayerId(1)` choosing `target` for a
    /// destroy spell.
    fn pump_response(state: &GameState, target: ObjectId) -> f64 {
        let (decision, candidate) = make_target_ctx(
            state,
            target,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
        );
        let config = AiConfig::default();
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(1),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        score_pump_response(&ctx, 0, target, &mut StackForecast::new(state))
    }

    #[test]
    fn kraul_harpooner_pumps_itself_not_the_creature_it_chose() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::ManaColor;
        use engine::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let flyer = scenario.add_creature(P1, "Flyer", 2, 2).flying().id();
        let harpooner = scenario
            .add_creature_to_hand_from_oracle(P0, "Kraul Harpooner", 3, 2, KRAUL_HARPOONER)
            .with_mana_cost(ManaCost::generic(1))
            .id();
        scenario.add_basic_land(P0, ManaColor::Green);
        for _ in 0..2 {
            scenario.add_creature_to_graveyard(P0, "Dead", 1, 1);
        }
        let mut runner = scenario.build();
        runner.cast(harpooner).commit();
        runner.resolve_top();
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(flyer)),
            })
            .expect("the trigger chooses the flyer");
        let state = runner.state();
        let entry = state.stack.back().expect("the Harpooner trigger");
        assert_eq!(
            entry.ability().map(|root| root.targets.clone()),
            Some(vec![TargetRef::Object(flyer)]),
            "reach guard: the root declares only the flyer"
        );
        assert!(
            stack_entry_node_reach(state, entry).iter().any(|reach| {
                matches!(reach.node.effect, Effect::Pump { .. }) && acts_on(reach, harpooner)
            }),
            "reach guard: the pump node acts on the Harpooner"
        );
        assert!(pump_response(state, harpooner) > 0.0);
        assert_eq!(pump_response(state, flyer), 0.0);
    }

    #[test]
    fn a_pumped_creature_already_dying_to_deathtouch_earns_no_pump_response() {
        use engine::game::scenario::P0;
        for deathtouch in [false, true] {
            // The AI's ping, answered by P0's pump.
            let (mut state, victim) = ping_at(deathtouch.then_some(Keyword::Deathtouch), 5, &[]);
            let pump_source = spell_object(&mut state, P0, 1);
            push_chain(
                &mut state,
                P0,
                ResolvedAbility::new(
                    Effect::Pump {
                        power: engine::types::ability::PtValue::Fixed(3),
                        toughness: engine::types::ability::PtValue::Fixed(3),
                        target: TargetFilter::Any,
                    },
                    vec![TargetRef::Object(victim)],
                    pump_source,
                    P0,
                ),
            );
            let score = pump_response(&state, victim);
            if deathtouch {
                assert_eq!(score, 0.0);
            } else {
                assert!(
                    score > 0.0,
                    "reach guard: the pump earns the response, got {score}"
                );
            }
        }
    }

    /// A predicate the stack readers pass to [`chain_has_effect`], with its name.
    type NamedJudge = (&'static str, fn(&Effect) -> bool);

    /// The predicates the stack readers pass to [`chain_has_effect`], named.
    const JUDGED: [NamedJudge; 5] = [
        ("is_harmful", is_harmful),
        ("removes_or_damages", removes_or_damages),
        ("is_pump", is_pump),
        ("is_counter", is_counter),
        ("is_damage", is_damage),
    ];

    #[test]
    fn chain_has_effect_finds_a_judged_effect_on_any_node_reach_answers() {
        use crate::test_support::with_landfall_triggers;
        let mut state = make_state();
        let victim = add_creature(&mut state, PlayerId(0), 2, 2);
        let countered = spell_object(&mut state, PlayerId(0), 2);
        // A root that does nothing, with damage below it.
        let damage_source = spell_object(&mut state, PlayerId(1), 1);
        let mut damage_root =
            ResolvedAbility::new(Effect::NoOp, Vec::new(), damage_source, PlayerId(1));
        damage_root.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(victim)],
            damage_source,
            PlayerId(1),
        )));
        let damage = push_chain(&mut state, PlayerId(1), damage_root);
        // A root that does nothing, with a counter in its else leg.
        let counter_source = spell_object(&mut state, PlayerId(1), 1);
        let mut counter_root =
            ResolvedAbility::new(Effect::NoOp, Vec::new(), counter_source, PlayerId(1));
        counter_root.else_ability = Some(Box::new(ResolvedAbility::new(
            counter_effect(),
            vec![TargetRef::Object(countered)],
            counter_source,
            PlayerId(1),
        )));
        let counter = push_chain(&mut state, PlayerId(1), counter_root);
        // A permanent spell, which has no ability.
        let permanent = spell_object(&mut state, PlayerId(1), 2);
        state.stack.push_back(StackEntry {
            id: permanent,
            source_id: permanent,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                ability: None,
                card_id: CardId(permanent.0),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });
        let state = with_landfall_triggers(&state, PlayerId(0));
        let landfall = state.stack[0].id;
        assert!(
            matches!(state.stack[0].kind, StackEntryKind::TriggeredAbility { .. }),
            "reach guard: a landfall trigger is at the bottom"
        );

        // Per entry, what each of `JUDGED` answers.
        for (id, expected) in [
            (landfall, [false, false, false, false, false]),
            (damage, [true, true, false, false, true]),
            (counter, [true, true, false, true, false]),
            (permanent, [false, false, false, false, false]),
        ] {
            let entry = state.stack.iter().find(|e| e.id == id).expect("entry");
            let reaches = stack_entry_node_reach(&state, entry);
            for ((name, judged), expected) in JUDGED.into_iter().zip(expected) {
                // The reach answers for the judged node too: a chain answer
                // of false would drop a node a reader reads.
                assert_eq!(
                    reaches.iter().any(|reach| judged(&reach.node.effect)),
                    expected,
                    "reach guard: {name} on the reach of entry {id:?}"
                );
                assert_eq!(
                    chain_has_effect(entry, judged),
                    expected,
                    "{name} on the chain of entry {id:?}"
                );
            }
        }
    }

    #[test]
    fn pending_removal_is_found_among_landfall_triggers_without_reading_their_reach() {
        use crate::test_support::{reading_with_reach_count, with_landfall_triggers};
        use engine::game::scenario::P0;
        let mut state = make_state();
        let creature = add_creature(&mut state, PlayerId(0), 3, 3);
        let other = add_creature(&mut state, PlayerId(0), 2, 2);
        push_stack_entry(
            &mut state,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(creature)],
        );
        let landfall = with_landfall_triggers(&state, PlayerId(0));
        assert_eq!(
            landfall.stack.len(),
            3,
            "reach guard: a landfall trigger below and above the removal"
        );
        for (object, removed) in [(creature, true), (other, false)] {
            let (found, builds) = reading_with_reach_count(|| has_pending_removal(&state, object));
            assert_eq!(found, removed);
            assert!(builds > 0, "reach guard: the removal's reach is read");
            assert_eq!(
                reading_with_reach_count(|| has_pending_removal(&landfall, object)),
                (removed, builds),
                "the same answer, without reading the triggers' reach"
            );
        }

        // The production entry: the AI's destroy spell choosing P1's creature
        // that P0's Shock damages without killing.
        let (runner, victim) = shock_at(3, &[]);
        assert!(
            has_pending_removal(runner.state(), victim)
                && !will_target_die_from_stack(runner.state(), victim),
            "reach guard: pending removal that does not kill"
        );
        let expected = AiConfig::default()
            .policy_penalties
            .redundant_damage_penalty
            * 0.5;
        assert!(expected < 0.0, "reach guard: a penalty");
        for board in [
            runner.state().clone(),
            with_landfall_triggers(runner.state(), P0),
        ] {
            let (decision, candidate) = make_target_ctx(
                &board,
                victim,
                Effect::Destroy {
                    target: TargetFilter::Any,
                    cant_regenerate: false,
                },
            );
            assert_eq!(score_policy(&board, &decision, &candidate), expected);
        }
    }

    #[test]
    fn stack_damage_is_judged_among_landfall_triggers_without_reading_their_reach() {
        use crate::test_support::{reading_with_reach_count, with_landfall_triggers};
        use engine::game::scenario::P0;
        for (toughness, dies) in [(2, true), (3, false)] {
            let (runner, victim) = shock_at(toughness, &[]);
            let plain = runner.state();
            let landfall = with_landfall_triggers(plain, P0);
            let (answer, builds) =
                reading_with_reach_count(|| will_target_die_from_stack(plain, victim));
            assert_eq!(answer, dies, "2 damage to toughness {toughness}");
            assert!(builds > 0, "reach guard: the Shock's reach is read");
            assert_eq!(
                reading_with_reach_count(|| will_target_die_from_stack(&landfall, victim)),
                (dies, builds),
                "the same answer, without reading the triggers' reach"
            );
        }
    }

    #[test]
    fn a_pump_response_is_found_among_landfall_triggers_without_reading_their_reach() {
        use crate::test_support::{reading_with_reach_count, with_landfall_triggers};
        use engine::game::scenario::P0;
        use engine::types::ability::{DoublePTMode, PtValue};
        for pump in [
            Effect::Pump {
                power: PtValue::Fixed(3),
                toughness: PtValue::Fixed(3),
                target: TargetFilter::Any,
            },
            Effect::DoublePT {
                mode: DoublePTMode::PowerAndToughness,
                target: TargetFilter::Any,
                factor: 2,
            },
        ] {
            // The AI's ping at P0's creature, answered by P0's pump.
            let (mut state, victim) = ping_at(None, 5, &[]);
            let pump_source = spell_object(&mut state, P0, 1);
            push_chain(
                &mut state,
                P0,
                ResolvedAbility::new(pump, vec![TargetRef::Object(victim)], pump_source, P0),
            );
            let landfall = with_landfall_triggers(&state, P0);
            let (score, builds) = reading_with_reach_count(|| pump_response(&state, victim));
            assert!(
                score > 0.0,
                "reach guard: the pump earns the response, got {score}"
            );
            assert_eq!(
                reading_with_reach_count(|| pump_response(&landfall, victim)),
                (score, builds),
                "the same answer, without reading the triggers' reach"
            );
        }
    }

    #[test]
    fn a_foreign_counter_is_valued_among_landfall_triggers_without_reading_their_reach() {
        use crate::test_support::{reading_with_reach_count, with_landfall_triggers};
        let mut state = make_state();
        let ai_spell = spell_object(&mut state, PlayerId(1), 4);
        push_chain(
            &mut state,
            PlayerId(1),
            ResolvedAbility::new(Effect::NoOp, Vec::new(), ai_spell, PlayerId(1)),
        );
        let counter_source = spell_object(&mut state, PlayerId(0), 2);
        let counter = push_chain(
            &mut state,
            PlayerId(0),
            ResolvedAbility::new(
                counter_effect(),
                vec![TargetRef::Object(ai_spell)],
                counter_source,
                PlayerId(0),
            ),
        );
        let landfall = with_landfall_triggers(&state, PlayerId(0));
        let entry_in = |state: &GameState| {
            state
                .stack
                .iter()
                .find(|e| e.id == counter)
                .cloned()
                .expect("the counter")
        };
        let entry = entry_in(&state);
        let (worth, builds) =
            reading_with_reach_count(|| foreign_counter_target_of_ai(&state, &entry, PlayerId(1)));
        assert!(
            worth.is_some_and(|worth| worth > 0.0),
            "reach guard: the counter is aimed at the AI's spell"
        );
        assert_eq!(builds, 1);
        let entry = entry_in(&landfall);
        assert_eq!(
            reading_with_reach_count(|| foreign_counter_target_of_ai(
                &landfall,
                &entry,
                PlayerId(1)
            )),
            (worth, 1)
        );
        let triggers: Vec<StackEntry> = landfall
            .stack
            .iter()
            .filter(|e| matches!(e.kind, StackEntryKind::TriggeredAbility { .. }))
            .cloned()
            .collect();
        assert_eq!(triggers.len(), 3, "reach guard: three landfall triggers");
        for trigger in &triggers {
            assert_eq!(
                reading_with_reach_count(|| foreign_counter_target_of_ai(
                    &landfall,
                    trigger,
                    PlayerId(1)
                )),
                (None, 0),
                "a trigger without a counter is no counter, and its reach is not read"
            );
        }
    }

    /// P1 casts a pump with damage below it, both aimed at P0's 2/2 creature.
    /// Returns the creature and the chain's stack entry id.
    fn pump_with_damage_below(state: &mut GameState) -> (ObjectId, ObjectId) {
        use engine::types::ability::PtValue;
        let victim = add_creature(state, PlayerId(0), 2, 2);
        let source = spell_object(state, PlayerId(1), 1);
        // A pump with damage below it, both aimed at the creature.
        let mut root = ResolvedAbility::new(
            Effect::Pump {
                power: PtValue::Fixed(1),
                toughness: PtValue::Fixed(1),
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(victim)],
            source,
            PlayerId(1),
        );
        root.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(victim)],
            source,
            PlayerId(1),
        )));
        let chain = push_chain(state, PlayerId(1), root);
        (victim, chain)
    }

    #[test]
    fn nodes_acting_on_reads_only_the_judged_nodes_that_act_on_the_object() {
        let mut state = make_state();
        let (victim, chain) = pump_with_damage_below(&mut state);
        let entry = state.stack.iter().find(|e| e.id == chain).expect("chain");
        let reaches = stack_entry_node_reach(&state, entry);
        assert!(
            reaches.len() == 2
                && reaches
                    .iter()
                    .all(|reach| reach.acted_on == vec![TargetRef::Object(victim)]),
            "reach guard: both nodes act on the creature"
        );

        let kinds = |judged: fn(&Effect) -> bool| -> Vec<EffectKind> {
            nodes_acting_on(&mut StackForecast::new(&state), victim, judged)
                .iter()
                .map(|(_, reach)| EffectKind::from(&reach.node.effect))
                .collect()
        };
        assert_eq!(kinds(is_damage), vec![EffectKind::DealDamage]);
        assert_eq!(kinds(is_pump), vec![EffectKind::Pump]);
    }

    #[test]
    fn judged_reaches_reads_only_the_judged_nodes_of_an_entry_whose_chain_has_one() {
        use crate::test_support::reading_with_reach_count;
        let mut state = make_state();
        let (_, chain) = pump_with_damage_below(&mut state);
        let entry = state.stack.iter().find(|e| e.id == chain).expect("chain");
        assert_eq!(
            stack_entry_node_reach(&state, entry).len(),
            2,
            "reach guard: the reach has the pump and the damage"
        );
        let kinds = |judged: fn(&Effect) -> bool| {
            reading_with_reach_count(|| {
                judged_reaches(&state, entry, judged)
                    .iter()
                    .map(|reach| EffectKind::from(&reach.node.effect))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(kinds(is_damage), (vec![EffectKind::DealDamage], 1));
        assert_eq!(kinds(is_pump), (vec![EffectKind::Pump], 1));
        // No counter in the chain: nothing, and the reach is not built.
        assert_eq!(kinds(is_counter), (Vec::new(), 0));
    }

    #[test]
    fn removal_step_names_what_each_effect_the_walks_read_does() {
        use engine::parser::oracle::parse_oracle_text;
        for (name, text, card_type, step) in [
            (
                "Murder",
                "Destroy target creature.",
                "Instant",
                Some(RemovalStep::Destroy),
            ),
            ("Cancel", CANCEL, "Instant", Some(RemovalStep::Counter)),
            (
                "Unsummon",
                "Return target creature to its owner's hand.",
                "Instant",
                Some(RemovalStep::Bounce),
            ),
            (
                "Cremate",
                "Exile target card from a graveyard.\nDraw a card.",
                "Instant",
                Some(RemovalStep::ChangeZone {
                    destination: Zone::Exile,
                }),
            ),
            (
                "Zombify",
                "Return target creature card from your graveyard to the battlefield.",
                "Sorcery",
                Some(RemovalStep::ChangeZone {
                    destination: Zone::Battlefield,
                }),
            ),
            ("Shock", SHOCK, "Instant", Some(RemovalStep::Damage)),
            ("Giant Growth", GIANT_GROWTH, "Instant", None),
        ] {
            let parsed = parse_oracle_text(text, name, &[], &[card_type.to_string()], &[]);
            let effect = &parsed.abilities[0].effect;
            assert_eq!(removal_step(effect), step, "{name}");
            assert_eq!(removes_or_damages(effect), step.is_some(), "{name}");
        }
    }
}
