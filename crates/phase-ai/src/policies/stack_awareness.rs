use engine::game::casting::spell_has_effective_keywords;
use engine::game::effects::deal_damage::CombatDamageForecast;
use engine::game::effects::stack_reach::{stack_entry_node_reach, NodeReach};
use engine::game::effects::{bound_object_move_destination, is_selected_object_library_move};
use engine::game::game_object::GameObject;
use engine::game::object_reads::Reader;
use engine::game::players;
use engine::game::restrictions::spell_confined_to_sorcery_timing;
use engine::game::stack::{spell_is_exiled_on_leaving_stack, stack_object_controller};
use engine::game::static_abilities::static_kind_in_force;
use engine::types::ability::{
    is_mana_ability, AbilityDefinition, Effect, QuantityExpr, ResolvedAbility,
    SpellStackToGraveyardReplacement, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastingVariant, GameState, StackEntry, StackEntryKind};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticModeKind;
use engine::types::zones::Zone;
use std::collections::HashMap;

use crate::eval::evaluate_creature;
use crate::features::DeckFeatures;

use super::activation::turn_only;
use super::chalice_avoidance::spell_can_be_countered;
use super::context::{collect_resolved_abilities, PolicyContext, PolicySweep};
use super::effect_classify::{
    effect_polarity, is_spell_beneficial, target_player_sweep_amount, EffectPolarity,
};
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
        + score_counter_target_value(ctx, target_id, stack)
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

/// The most one stack object can be worth, on the [`assess_spell_impact`] scale.
const MAX_SPELL_IMPACT: f64 = 8.0;

/// What countering one stack object does for the AI's side. The values are on
/// the [`assess_spell_impact`] scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CounterWorth {
    /// Appears to gain the AI's side nothing. A judgment, not a proof.
    NoGain,
    /// No gain found, but one is possible.
    Nothing,
    /// Stops an opposing stack object that would have resolved.
    Stops(f64),
    /// Lets a stack object of the AI's side survive.
    Protects(f64),
}

impl CounterWorth {
    pub(crate) fn value(self) -> f64 {
        match self {
            CounterWorth::NoGain | CounterWorth::Nothing => 0.0,
            CounterWorth::Stops(value) | CounterWorth::Protects(value) => value,
        }
    }
}

/// A stack entry and the stack objects it counters if it resolves.
struct StackLink<'a> {
    entry: &'a StackEntry,
    /// `None` for an entry that is no counter, and for a counter whose targets
    /// the reach authority does not answer.
    aims: Option<Vec<ObjectId>>,
}

impl StackLink<'_> {
    fn is_aimed_at(&self, object: ObjectId) -> bool {
        self.aims
            .as_ref()
            .is_some_and(|aims| aims.contains(&object))
    }

    /// CR 118.12a: whether the controller of what this counters can pay to keep
    /// it, as with Mana Leak and ward.
    fn is_payable_counter(&self) -> bool {
        self.entry.ability().is_some_and(|root| {
            collect_resolved_abilities(root)
                .into_iter()
                .filter(|node| is_counter(&node.effect))
                .all(|node| node.unless_pay.is_some())
        })
    }

    /// Whether this counter leaves the card it counters out of the graveyard.
    fn redirects(&self) -> bool {
        chain_has_effect(self.entry, |effect| {
            matches!(
                effect,
                Effect::Counter {
                    countered_spell_zone: Some(_),
                    ..
                }
            )
        })
    }

    /// Whether this does nothing but counter, so that nobody gains anything if
    /// it loses its target.
    fn is_plain_counter(&self) -> bool {
        self.entry.ability().is_some_and(|root| {
            collect_resolved_abilities(root).into_iter().all(|node| {
                matches!(
                    node.effect,
                    Effect::Counter {
                        source_rider: None,
                        countered_spell_zone: None,
                        ..
                    }
                )
            })
        })
    }
}

/// How the AI's counter changes what becomes of one stack object.
#[derive(Clone, Copy)]
enum Fate {
    Resolves,
    Leaves,
}

/// CR 405.5 + CR 701.6a: which stack objects resolve, read from the top of the
/// stack down: an entry resolves unless a counter above it that resolves is
/// aimed at it. Countering one object is worth the difference between the stack
/// as it stands and the stack without that object, so a spell that is countered
/// anyway is worth nothing, and a counter is worth whatever it was going to
/// stop. The single authority for that question, shared with `effect_timing`.
pub(crate) struct CounterForecast<'a> {
    state: &'a GameState,
    ai: PlayerId,
    /// Top of the stack first.
    links: Vec<StackLink<'a>>,
    /// Whether each of `links` resolves as the stack stands.
    resolves: Vec<bool>,
    waiting_is_free: bool,
}

impl<'a> CounterForecast<'a> {
    /// The forecast for the decision in `ctx`, whose pending spell, if any, is
    /// the counter being priced.
    pub(crate) fn for_decision(stack: &mut StackForecast<'a>, ctx: &PolicyContext<'_>) -> Self {
        let casting = ctx
            .decision
            .waiting_for
            .pending_cast_ref()
            .map(|pending| pending.object_id);
        Self::new(stack, ctx.ai_player, casting)
    }

    /// `casting` is the spell the AI is announcing: its entry is already on the
    /// stack (CR 601.2a), and it is not part of what the counter would change.
    pub(crate) fn new(
        stack: &mut StackForecast<'a>,
        ai: PlayerId,
        casting: Option<ObjectId>,
    ) -> Self {
        let state = stack.state();
        let links: Vec<_> = state
            .stack
            .iter()
            .rev()
            .filter(|entry| Some(entry.id) != casting)
            .map(|entry| {
                let targets: Vec<_> = stack
                    .reaches(entry, is_counter)
                    .into_iter()
                    .flat_map(|reach| reach.acted_on)
                    .collect();
                let aims = (!targets.is_empty()).then(|| {
                    targets
                        .into_iter()
                        .filter_map(|target| match target {
                            // CR 101.2: a spell that can't be countered is not
                            // threatened.
                            TargetRef::Object(id)
                                if state.stack.iter().any(|below| below.id == id)
                                    && spell_can_be_countered(state, id) =>
                            {
                                Some(id)
                            }
                            TargetRef::Object(_) | TargetRef::Player(_) => None,
                        })
                        .collect()
                });
                StackLink { entry, aims }
            })
            .collect();
        Self {
            state,
            ai,
            resolves: resolving(&links, |_, counters| counters.is_empty()),
            waiting_is_free: links
                .first()
                .is_some_and(|top| leaves_later_counters_castable(top.entry)),
            links,
        }
    }

    /// What countering `target` is worth. `redirect` is where the AI's counter
    /// puts a spell it counters, if not into the graveyard.
    pub(crate) fn worth(
        &self,
        target: ObjectId,
        redirect: Option<&SpellStackToGraveyardReplacement>,
    ) -> CounterWorth {
        self.links
            .iter()
            .position(|link| link.entry.id == target)
            .map_or(CounterWorth::Nothing, |index| {
                self.worth_at(index, redirect)
            })
    }

    /// [`Self::worth`] of every stack object.
    pub(crate) fn worths(
        &self,
        redirect: Option<&SpellStackToGraveyardReplacement>,
    ) -> Vec<CounterWorth> {
        (0..self.links.len())
            .map(|index| self.worth_at(index, redirect))
            .collect()
    }

    fn worth_at(
        &self,
        index: usize,
        redirect: Option<&SpellStackToGraveyardReplacement>,
    ) -> CounterWorth {
        let link = &self.links[index];
        let target = link.entry.id;
        let doomed = !self.resolves[index];
        if self.is_ours(link.entry) {
            return if doomed
                && matches!(redirect, Some(SpellStackToGraveyardReplacement::Hand))
                && self.returns_to_our_hand(link.entry)
            {
                CounterWorth::Protects(COUNTER_BREAK_EVEN_IMPACT)
            } else {
                CounterWorth::Nothing
            };
        }
        if doomed && self.waiting_is_free {
            match self.first_counter(target) {
                Some(first) if first.is_plain_counter() => return CounterWorth::NoGain,
                // CR 608.2b: without its target, that counter would not draw its
                // card either.
                Some(first) if !first.redirects() => return CounterWorth::Nothing,
                Some(_) | None => {}
            }
        }
        if matches!(redirect, Some(SpellStackToGraveyardReplacement::Hand))
            && self.recast_looks_free(link.entry)
        {
            return CounterWorth::NoGain;
        }

        // From here a doomed target is priced as if it would resolve: the
        // counter already aimed at it may fail, or leaves its owner the card.
        let changes: Vec<(&StackLink<'_>, Fate)> =
            if link.aims.as_ref().is_some_and(|aims| !aims.is_empty()) {
                let standing = resolving(&self.links, |at, counters| {
                    at == index || counters.is_empty()
                });
                let without = resolving(&self.links, |at, counters| {
                    at != index
                        && (counters.is_empty()
                            || self.only_payment_is_left(at, counters, &standing))
                });
                self.links
                    .iter()
                    .zip(standing.into_iter().zip(without))
                    .filter_map(|(link, resolves)| match resolves {
                        (true, false) => Some((link, Fate::Leaves)),
                        (false, true) => Some((link, Fate::Resolves)),
                        (true, true) | (false, false) => None,
                    })
                    .collect()
            } else {
                vec![(link, Fate::Leaves)]
            };

        let mut net = 0.0;
        let mut stops = false;
        let mut protects = false;
        for (changed, fate) in changes {
            let ours = self.is_ours(changed.entry);
            let value = self.link_value(changed, ours);
            match (ours, fate) {
                (true, Fate::Resolves) => {
                    protects = true;
                    net += value;
                }
                (true, Fate::Leaves) => net -= value,
                (false, Fate::Resolves) => net -= value,
                (false, Fate::Leaves) => {
                    // A counter is worth stopping only for what it stops, which
                    // the other changes hold: the card it draws is no reason.
                    stops |= !chain_has_effect(changed.entry, is_counter);
                    net += value;
                }
            }
        }
        if net >= 0.0 && protects {
            CounterWorth::Protects(net.min(MAX_SPELL_IMPACT))
        } else if net >= 0.0 && stops {
            CounterWorth::Stops(net.min(MAX_SPELL_IMPACT))
        } else if self.only_answers_gifts(link) {
            CounterWorth::NoGain
        } else {
            CounterWorth::Nothing
        }
    }

    /// Whether `link` does nothing but counter spells whose resolving would do
    /// nothing to or for the AI's side.
    fn only_answers_gifts(&self, link: &StackLink<'_>) -> bool {
        let lone_counter =
            link.entry
                .ability()
                .is_some_and(|root| match collect_resolved_abilities(root)[..] {
                    [node] => is_counter(&node.effect),
                    _ => false,
                });
        lone_counter
            && link.aims.as_ref().is_some_and(|aims| {
                !aims.is_empty()
                    && aims.iter().all(|&aim| {
                        self.links
                            .iter()
                            .any(|below| below.entry.id == aim && self.is_gift(below.entry))
                    })
            })
    }

    /// An opponent's permanent spell that, once in play, only makes mana for its
    /// controller or has no text at all, such as Llanowar Elves.
    fn is_gift(&self, entry: &StackEntry) -> bool {
        !self.is_ours(entry)
            && matches!(entry.kind, StackEntryKind::Spell { ability: None, .. })
            && self.state.objects.get(&entry.id).is_some_and(|spell| {
                spell
                    .card_types
                    .core_types
                    .iter()
                    .any(|core_type| core_type.is_permanent_type())
                    && spell.parse_warnings.is_empty()
                    && spell.trigger_definitions.is_empty()
                    && spell.static_definitions.is_empty()
                    && spell.replacement_definitions.is_empty()
                    && spell.abilities.iter().all(only_makes_mana)
                    && !spell_has_effective_keywords(self.state, entry.id)
            })
    }

    /// Whether a counter that returns `entry`'s spell to its owner's hand lets
    /// that opponent cast it again now for nothing, as with Remand on a Mox. The
    /// restrictions read here are not all there are, so this may weigh a
    /// candidate but not forbid it.
    fn recast_looks_free(&self, entry: &StackEntry) -> bool {
        let StackEntryKind::Spell {
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
            ..
        } = &entry.kind
        else {
            return false;
        };
        let Some(spell) = self.state.objects.get(&entry.id) else {
            return false;
        };
        let owner = spell.owner;
        spell.cast_from_zone == Some(Zone::Hand)
            && matches!(&spell.mana_cost, ManaCost::Cost { shards, generic: 0 } if shards.is_empty())
            // CR 118.8d: a kicker leaves the mana cost at {0}, and the stack entry
            // of a permanent spell does not record it.
            && spell.additional_cost.is_none()
            && spell.casting_restrictions.is_empty()
            && spell.is_represented_by_a_card()
            && owner == stack_object_controller(self.state, entry)
            && players::is_opponent(self.state, self.ai, owner)
            && self.state.restrictions.is_empty()
            && ![
                StaticModeKind::CantCastFrom,
                StaticModeKind::CantBeCast,
                StaticModeKind::CantCastDuring,
                StaticModeKind::PerTurnCastLimit,
                StaticModeKind::ImposeAdditionalCost,
                StaticModeKind::ModifyCost,
            ]
            .into_iter()
            .any(|kind| static_kind_in_force(self.state, kind))
            && ((matches!(
                self.state.phase,
                Phase::PreCombatMain | Phase::PostCombatMain
            ) && players::is_turn_player(self.state, owner))
                || !spell_confined_to_sorcery_timing(self.state, owner, entry.id))
            && spell_can_be_countered(self.state, entry.id)
    }

    /// Whether the AI's counter leaves the entry at `at`, one of ours, under
    /// nothing but counters its controller can pay for. `counters` are the ones
    /// still aimed at it, and one that would have resolved in `standing` must be
    /// gone: paying alone is no gain from the AI's counter.
    fn only_payment_is_left(&self, at: usize, counters: &[usize], standing: &[bool]) -> bool {
        let entry = self.links[at].entry;
        self.is_ours(entry)
            && counters
                .iter()
                .all(|&counter| self.links[counter].is_payable_counter())
            && (0..at).any(|above| {
                standing[above]
                    && self.links[above].is_aimed_at(entry.id)
                    && !counters.contains(&above)
            })
    }

    /// CR 102.3 + CR 112.2: teammates' stack objects and spells the AI's side
    /// took control of are ours.
    fn is_ours(&self, entry: &StackEntry) -> bool {
        !players::is_opponent(
            self.state,
            self.ai,
            stack_object_controller(self.state, entry),
        )
    }

    /// Whether a counter that puts `entry`'s spell into its owner's hand gives
    /// the AI's side the card. CR 707.10a: a copy ceases to exist there.
    fn returns_to_our_hand(&self, entry: &StackEntry) -> bool {
        let StackEntryKind::Spell {
            casting_variant, ..
        } = &entry.kind
        else {
            return false;
        };
        !spell_is_exiled_on_leaving_stack(self.state, entry.id, *casting_variant)
            && self.state.objects.get(&entry.id).is_some_and(|spell| {
                spell.is_represented_by_a_card()
                    && !players::is_opponent(self.state, self.ai, spell.owner)
            })
    }

    /// The counter that will counter `target`: the topmost one that resolves and
    /// is aimed at it.
    fn first_counter(&self, target: ObjectId) -> Option<&StackLink<'a>> {
        self.links
            .iter()
            .zip(&self.resolves)
            .find(|(link, resolves)| **resolves && link.is_aimed_at(target))
            .map(|(first, _)| first)
    }

    /// What `link` resolving is worth to its side. What a counter stops is in
    /// the walk, so the counter itself is worth only its other nodes. With its
    /// targets unknown, ours is priced as any spell and a rival's as no threat.
    fn link_value(&self, link: &StackLink<'_>, ours: bool) -> f64 {
        match link.aims {
            Some(_) => link
                .entry
                .ability()
                .map(collect_resolved_abilities)
                .unwrap_or_default()
                .into_iter()
                .filter(|node| !is_counter(&node.effect))
                .map(|node| effect_impact(self.state, node))
                .sum(),
            None if !ours && chain_has_effect(link.entry, is_counter) => 0.0,
            None => assess_spell_impact(self.state, link.entry),
        }
    }
}

/// A mana ability with nothing beside the mana.
fn only_makes_mana(ability: &AbilityDefinition) -> bool {
    is_mana_ability(ability)
        && matches!(*ability.effect, Effect::Mana { target: None, .. })
        && ability.sub_ability.is_none()
        && ability.else_ability.is_none()
}

/// Whether each of `links`, top of the stack first, resolves. `judge` answers
/// for one entry, given its index and those of the resolving counters aimed at
/// it.
fn resolving(links: &[StackLink<'_>], judge: impl Fn(usize, &[usize]) -> bool) -> Vec<bool> {
    let mut counters: HashMap<ObjectId, Vec<usize>> = HashMap::new();
    links
        .iter()
        .enumerate()
        .map(|(at, link)| {
            let aimed_here = counters.get(&link.entry.id).map_or(&[][..], Vec::as_slice);
            let resolves = judge(at, aimed_here);
            if resolves {
                for &aim in link.aims.iter().flatten() {
                    counters.entry(aim).or_default().push(at);
                }
            }
            resolves
        })
        .collect()
}

/// CR 117.3b + CR 117.4: only the top of the stack resolves before the AI next
/// has priority. Whether `top` is sure to leave the AI able to counter then: a
/// closed list, so an entry with no ability or any other effect answers no.
fn leaves_later_counters_castable(top: &StackEntry) -> bool {
    top.ability().is_some_and(|root| {
        collect_resolved_abilities(root).into_iter().all(|node| {
            matches!(
                node.effect,
                Effect::Counter {
                    source_rider: None,
                    ..
                } | Effect::Draw { .. }
                    | Effect::Scry { .. }
                    | Effect::GainLife { .. }
            )
        })
    })
}

/// When the AI is casting a counter spell, score the target stack entry by what
/// countering it changes ([`CounterForecast`]). Returns 0.0 if the pending spell
/// is not a counter.
fn score_counter_target_value(
    ctx: &PolicyContext<'_>,
    target_id: ObjectId,
    stack: &mut StackForecast<'_>,
) -> f64 {
    // Only applies when the AI's pending spell has a Counter effect
    let Some(redirect) = ctx.effects().into_iter().find_map(|effect| match effect {
        Effect::Counter {
            countered_spell_zone,
            ..
        } => Some(countered_spell_zone.as_ref()),
        _ => None,
    }) else {
        return 0.0;
    };

    // Find the stack entry being targeted
    let Some(entry) = ctx.state.stack.iter().find(|e| e.id == target_id) else {
        return 0.0;
    };

    let mut score = match CounterForecast::for_decision(stack, ctx).worth(target_id, redirect) {
        CounterWorth::NoGain | CounterWorth::Nothing => return -10.0,
        // Saving a counter for a better threat is no reason to lose the spell.
        CounterWorth::Protects(value) => return value,
        CounterWorth::Stops(value) => value,
    };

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
                score += effect_impact(state, ability);
            }

            // Creature spells: factor in the creature's board value
            let creature_value = evaluate_creature(state, entry.source_id);
            if creature_value > 0.0 {
                score += creature_value * 0.3;
            }

            score.min(MAX_SPELL_IMPACT)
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

/// What one node of a spell adds to its [`assess_spell_impact`].
fn effect_impact(state: &GameState, node: &ResolvedAbility) -> f64 {
    match &node.effect {
        Effect::ExtraTurn { count, .. } => {
            engine::game::quantity::resolve_quantity_with_targets(state, count, node).max(0) as f64
                * 5.0
        }
        // CR 608.2c: a selected-object library move (Chaos Warp)
        // moves its declared target, not a population.
        effect if is_selected_object_library_move(effect) => 0.0,
        Effect::DestroyAll { .. } | Effect::DamageAll { .. } | Effect::ChangeZoneAll { .. } => 4.0,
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
        _ if is_damage(effect) => Some(RemovalStep::Damage),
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

/// The effect [`CounterForecast`] walks.
fn is_counter(effect: &Effect) -> bool {
    matches!(effect, Effect::Counter { .. })
}

/// The effects whose damage to an object the stack readers total: a `DealDamage`, and a
/// sweep that also hits its target player ([`target_player_sweep_amount`], Flame Wave).
pub(crate) fn is_damage(effect: &Effect) -> bool {
    matches!(effect, Effect::DealDamage { .. }) || target_player_sweep_amount(effect).is_some()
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

/// CR 120.3: what a damage node ([`is_damage`]) with a known amount does to `object`, on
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

    use crate::config::{create_config_for_players, AiConfig, AiDifficulty, Platform};
    use crate::search::{choose_action, score_candidates};
    use crate::tactical_gate::{gate_candidates, NO_GAIN_COUNTER_PENALTY};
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
    use engine::types::mana::{ManaColor, ManaCost};
    use engine::types::player::PlayerId;
    use engine::types::zones::Zone;
    use rand::rngs::SmallRng;
    use rand::SeedableRng;

    /// What a plain counter of `target` is worth to `ai`.
    fn counter_worth(state: &GameState, target: ObjectId, ai: PlayerId) -> CounterWorth {
        CounterForecast::new(&mut StackForecast::new(state), ai, None).worth(target, None)
    }

    fn protects(worth: CounterWorth) -> bool {
        matches!(worth, CounterWorth::Protects(value) if value > 0.0)
    }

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
        assert!(protects(counter_worth(state, entry.id, P0)));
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
            let worth = counter_worth(state, id, PlayerId(1));
            state.stack.pop_back();
            worth
        };
        assert!(
            protects(worth(&mut state, ai_spell)),
            "reach guard: a counter node aimed at the AI's spell is read"
        );
        assert_eq!(worth(&mut state, rival_spell), CounterWorth::Nothing);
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
        assert!(
            has_pending_removal(&state, spell),
            "control: above the spell"
        );
        assert!(
            will_target_die_from_stack(&state, spell),
            "control: above the spell"
        );
        assert!(
            protects(counter_worth(&state, counter, PlayerId(1))),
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
            counter_worth(&state, counter, PlayerId(1)),
            CounterWorth::Nothing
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
        assert!(protects(counter_worth(state, entry.id, P1)));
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
            let worth = counter_worth(state, entry.id, P0);
            if uncounterable {
                assert!(!will_target_die_from_stack(state, spell));
                assert_eq!(worth, CounterWorth::Nothing);
            } else {
                assert!(will_target_die_from_stack(state, spell), "control");
                assert!(protects(worth), "control");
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
        let (worth, builds) =
            reading_with_reach_count(|| counter_worth(&state, counter, PlayerId(1)));
        assert!(
            protects(worth),
            "reach guard: the counter is aimed at the AI's spell"
        );
        assert_eq!(builds, 1);
        assert_eq!(
            reading_with_reach_count(|| counter_worth(&landfall, counter, PlayerId(1))),
            (worth, 1),
            "one build for the counter and none for the triggers"
        );
        assert_eq!(
            landfall
                .stack
                .iter()
                .filter(|e| matches!(e.kind, StackEntryKind::TriggeredAbility { .. }))
                .count(),
            3,
            "reach guard: three landfall triggers"
        );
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

    const COUNTERSPELL: &str = CANCEL;
    const REMAND: &str = "Counter target spell. If that spell is countered this way, put it into its owner's hand instead of into that player's graveyard.\nDraw a card.";
    const DISMISS: &str = "Counter target spell.\nDraw a card.";
    const NEGATE: &str = "Counter target noncreature spell.";
    const ESSENCE_SCATTER: &str = "Counter target creature spell.";
    const MANA_LEAK: &str = "Counter target spell unless its controller pays {3}.";
    const TOLARIAN_TERROR: &str = "This spell costs {1} less to cast for each instant and sorcery card in your graveyard.\nWard {2} (Whenever this creature becomes the target of a spell or ability an opponent controls, counter it unless that player pays {2}.)";
    const MENTAL_MISSTEP: &str =
        "({U/P} can be paid with either {U} or 2 life.)\nCounter target spell with mana value 1.";
    const FORCE_OF_WILL: &str = "You may pay 1 life and exile a blue card from your hand rather than pay this spell's mana cost.\nCounter target spell.";
    const VEIL_OF_SUMMER: &str = "Draw a card if an opponent has cast a blue or black spell this turn. Spells you control can't be countered this turn. You and permanents you control gain hexproof from blue and from black until end of turn. (You and they can't be the targets of blue or black spells or abilities your opponents control.)";
    const MURDER: &str = "Destroy target creature.";
    const CRATERHOOF_BEHEMOTH: &str = "Haste\nWhen this creature enters, creatures you control gain trample and get +X/+X until end of turn, where X is the number of creatures you control.";
    const BRIARPACK_ALPHA: &str = "Flash (You may cast this spell any time you could cast an instant.)\nWhen this creature enters, target creature gets +2/+2 until end of turn.";
    const LLANOWAR_ELVES: &str = "{T}: Add {G}.";
    const LEYLINE_OF_THE_VOID: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.";

    const P2: PlayerId = PlayerId(2);
    const P3: PlayerId = PlayerId(3);

    /// P0's main phase, with lands for every seat to cast whatever it holds.
    fn stack_fight(
        format: engine::types::format::FormatConfig,
        seats: u8,
    ) -> engine::game::scenario::GameScenario {
        let lands: Vec<_> = (0..seats)
            .flat_map(|seat| {
                [
                    (PlayerId(seat), ManaColor::Blue, 12),
                    (PlayerId(seat), ManaColor::Black, 3),
                    (PlayerId(seat), ManaColor::Green, 6),
                ]
            })
            .collect();
        lean_fight(format, seats, &lands)
    }

    /// P0's main phase, with only the basic lands listed.
    fn lean_fight(
        format: engine::types::format::FormatConfig,
        seats: u8,
        lands: &[(PlayerId, ManaColor, usize)],
    ) -> engine::game::scenario::GameScenario {
        let mut scenario = GameScenario::new_with_format(format, seats, 42);
        scenario.at_phase(engine::types::phase::Phase::PreCombatMain);
        for &(seat, color, count) in lands {
            for _ in 0..count {
                scenario.add_basic_land(seat, color);
            }
        }
        for seat in 0..seats {
            scenario.with_library_top(PlayerId(seat), &["Plains"; 5]);
        }
        scenario
    }

    fn free_for_all(seats: u8) -> engine::game::scenario::GameScenario {
        stack_fight(engine::types::format::FormatConfig::free_for_all(), seats)
    }

    fn instant(
        scenario: &mut GameScenario,
        player: PlayerId,
        name: &str,
        cost: &str,
        text: &str,
    ) -> ObjectId {
        scenario
            .add_spell_to_hand_from_oracle(player, name, true, text)
            .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost(cost))
            .id()
    }

    fn creature_card(
        scenario: &mut GameScenario,
        player: PlayerId,
        (name, cost, power, toughness, text): (&str, &str, i32, i32, &str),
    ) -> ObjectId {
        scenario
            .add_creature_to_hand_from_oracle(player, name, power, toughness, text)
            .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost(cost))
            .id()
    }

    const CRATERHOOF: (&str, &str, i32, i32, &str) = (
        "Craterhoof Behemoth",
        "{5}{G}{G}{G}",
        5,
        5,
        CRATERHOOF_BEHEMOTH,
    );
    const CRAW_WURM: (&str, &str, i32, i32, &str) = ("Craw Wurm", "{4}{G}{G}", 6, 4, "");
    const ELVES: (&str, &str, i32, i32, &str) = ("Llanowar Elves", "{G}", 1, 1, LLANOWAR_ELVES);

    /// A runner on turn 5, where the turn-phase activation is 1.0.
    fn fight_runner(scenario: GameScenario) -> engine::game::scenario::GameRunner {
        let mut runner = scenario.build();
        runner.state_mut().turn_number = 5;
        runner
    }

    fn pass_to(runner: &mut engine::game::scenario::GameRunner, player: PlayerId) {
        let depth = runner.state().stack.len();
        for _ in 0..8 {
            if runner.state().waiting_for == (WaitingFor::Priority { player }) {
                break;
            }
            runner.act(GameAction::PassPriority).expect("pass priority");
        }
        assert_eq!(
            (
                runner.state().waiting_for.clone(),
                runner.state().stack.len()
            ),
            (WaitingFor::Priority { player }, depth),
            "reach guard: {player:?} has priority over the same stack"
        );
    }

    /// `player` gets priority by the other seats passing and casts `spell`.
    fn cast_onto(
        runner: &mut engine::game::scenario::GameRunner,
        player: PlayerId,
        spell: ObjectId,
        target: Option<ObjectId>,
    ) {
        pass_to(runner, player);
        let cast = runner.cast(spell).decline_optional();
        match target {
            Some(target) => cast.target_object(target).commit(),
            None => cast.commit(),
        };
        assert_eq!(
            top_spell(runner).id,
            spell,
            "reach guard: no other spell is above it"
        );
    }

    /// The topmost spell. Triggers of its cast may be above it.
    fn top_spell(runner: &engine::game::scenario::GameRunner) -> &StackEntry {
        runner
            .state()
            .stack
            .iter()
            .rev()
            .find(|entry| matches!(entry.kind, StackEntryKind::Spell { .. }))
            .expect("a spell is on the stack")
    }

    /// [`cast_onto`] for Mental Misstep, whose Phyrexian mana the cast driver
    /// does not pay.
    fn cast_misstep(
        runner: &mut engine::game::scenario::GameRunner,
        player: PlayerId,
        misstep: ObjectId,
        target: ObjectId,
    ) {
        pass_to(runner, player);
        let card_id = runner.state().objects[&misstep].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: misstep,
                card_id,
                targets: Vec::new(),
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            })
            .expect("announce Mental Misstep");
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                })
                .expect("target the spell");
        }
        runner
            .act(GameAction::SubmitPhyrexianChoices {
                choices: vec![engine::types::game_state::ShardChoice::PayMana],
            })
            .expect("pay {U}");
        let top = top_spell(runner);
        assert_eq!(top.id, misstep, "reach guard: no other spell is above it");
        assert_eq!(
            top.ability().map(|root| root.targets.clone()),
            Some(vec![TargetRef::Object(target)]),
            "reach guard: it is aimed at the spell"
        );
    }

    /// The registry's `policy` delta for `candidate`.
    fn registry_delta(
        state: &GameState,
        ai: PlayerId,
        decision: &AiDecisionContext,
        candidate: &CandidateAction,
        policy: PolicyId,
    ) -> f64 {
        let config = AiConfig::default();
        let verdict = crate::policies::registry::PolicyRegistry::shared()
            .verdicts(&PolicyContext {
                state,
                decision,
                candidate,
                ai_player: ai,
                config: &config,
                context: &crate::context::AiContext::empty(&config.weights),
                cast_facts: None,
                search_depth: crate::policies::context::SearchDepth::Root,
            })
            .into_iter()
            .find_map(|(id, verdict)| (id == policy).then_some(verdict));
        match verdict {
            Some(PolicyVerdict::Score { delta, .. }) => delta,
            _ => panic!("{policy:?} must score {:?}", candidate.action),
        }
    }

    /// The timing score of `ai` casting `counter` now, from the engine's own
    /// candidate.
    fn counter_cast_score(
        runner: &mut engine::game::scenario::GameRunner,
        ai: PlayerId,
        counter: ObjectId,
    ) -> f64 {
        pass_to(runner, ai);
        let state = runner.state();
        let decision = engine::ai_support::build_decision_context(state);
        let candidate = decision
            .candidates
            .iter()
            .find(|c| {
                matches!(c.action, GameAction::CastSpell { object_id, .. } if object_id == counter)
            })
            .expect("reach guard: the engine offers the counter");
        registry_delta(state, ai, &decision, candidate, PolicyId::EffectTiming)
    }

    /// [`counter_cast_score`] on a copy of the game, which leaves priority where
    /// it is.
    fn score_if_cast_now(
        runner: &engine::game::scenario::GameRunner,
        ai: PlayerId,
        counter: ObjectId,
    ) -> f64 {
        let mut copy = engine::game::scenario::GameRunner::from_state(runner.state().clone());
        counter_cast_score(&mut copy, ai, counter)
    }

    /// The stack score of each target the engine offers `ai` for `counter`.
    fn counter_target_scores(
        runner: &mut engine::game::scenario::GameRunner,
        ai: PlayerId,
        counter: ObjectId,
    ) -> HashMap<ObjectId, f64> {
        pass_to(runner, ai);
        let card_id = runner.state().objects[&counter].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: counter,
                card_id,
                targets: Vec::new(),
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            })
            .expect("announce the counter");
        let state = runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::TargetSelection { player, .. } if player == ai),
            "reach guard: the counter chooses its target"
        );
        let decision = engine::ai_support::build_decision_context(state);
        decision
            .candidates
            .iter()
            .filter_map(|candidate| match candidate.action {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(id)),
                } => Some((
                    id,
                    registry_delta(state, ai, &decision, candidate, PolicyId::StackAwareness),
                )),
                _ => None,
            })
            .collect()
    }

    /// The timing score of holding a counter that has nothing worth hitting.
    fn hold_value() -> f64 {
        -0.6 * AiConfig::default().profile.interaction_patience
    }

    #[test]
    fn a_doomed_spell_draws_no_second_counter() {
        for answered in [true, false] {
            let mut scenario = free_for_all(4);
            let elves = creature_card(&mut scenario, P0, ELVES);
            let misstep = instant(&mut scenario, P1, "Mental Misstep", "{U/P}", MENTAL_MISSTEP);
            let counter = instant(&mut scenario, P2, "Counterspell", "{U}{U}", COUNTERSPELL);
            let mut runner = fight_runner(scenario);
            cast_onto(&mut runner, P0, elves, None);
            if answered {
                cast_misstep(&mut runner, P1, misstep, elves);
            }
            let score = counter_cast_score(&mut runner, P2, counter);
            if answered {
                assert_eq!(score, hold_value());
                let targets = counter_target_scores(&mut runner, P2, counter);
                assert_eq!(targets, HashMap::from([(elves, -10.0), (misstep, -10.0)]));
            } else {
                assert!(score > 0.0, "control: uncontested Elves, got {score}");
                assert!(
                    (assess_spell_impact(runner.state(), &runner.state().stack[0]) - 1.05).abs()
                        < 1e-9,
                    "0.3 mana value and 0.75 body"
                );
            }
        }
    }

    #[test]
    fn countering_the_counter_that_saves_a_threat_is_worth_the_threat() {
        let mut scenario = free_for_all(4);
        let craterhoof = creature_card(&mut scenario, P0, CRATERHOOF);
        let counterspell = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
        let force = instant(
            &mut scenario,
            P0,
            "Force of Will",
            "{3}{U}{U}",
            FORCE_OF_WILL,
        );
        let negate = instant(&mut scenario, P2, "Negate", "{1}{U}", NEGATE);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, craterhoof, None);
        cast_onto(&mut runner, P1, counterspell, Some(craterhoof));
        cast_onto(&mut runner, P0, force, Some(counterspell));
        let score = counter_cast_score(&mut runner, P2, negate);
        assert!(score > 0.0, "got {score}");
        assert_eq!(gate_penalty(&mut runner, P2, negate), 0.0);
        assert_casts(&mut runner, P2, negate);
        let targets = counter_target_scores(&mut runner, P2, negate);
        assert_eq!(targets.len(), 2, "reach guard: both counters are offered");
        assert!(targets[&force] > 0.0, "{targets:?}");
        assert_eq!(targets[&counterspell], -10.0);
    }

    #[test]
    fn a_teammates_threatened_spell_is_protected() {
        let mut scenario = stack_fight(engine::types::format::FormatConfig::two_headed_giant(), 4);
        let craterhoof = creature_card(&mut scenario, P0, CRATERHOOF);
        let rival = instant(&mut scenario, P2, "Counterspell", "{U}{U}", COUNTERSPELL);
        let counter = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, craterhoof, None);
        cast_onto(&mut runner, P2, rival, Some(craterhoof));
        assert_eq!(gate_penalty(&mut runner, P1, counter), 0.0);
        let targets = counter_target_scores(&mut runner, P1, counter);
        assert_eq!(targets.len(), 2, "reach guard: both spells are offered");
        assert!(targets[&rival] > 0.0, "{targets:?}");
        assert_eq!(targets[&craterhoof], -10.0);
    }

    #[test]
    fn neither_side_of_two_rivals_fight_draws_a_counter() {
        let mut scenario = free_for_all(3);
        // Before combat the timing score also adds a flat bonus for clearing a
        // blocker, which is not the counter's price.
        scenario.at_phase(engine::types::phase::Phase::PostCombatMain);
        let bears = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
        let murder = instant(&mut scenario, P0, "Murder", "{1}{B}{B}", MURDER);
        let counterspell = instant(&mut scenario, P2, "Counterspell", "{U}{U}", COUNTERSPELL);
        let negate = instant(&mut scenario, P1, "Negate", "{1}{U}", NEGATE);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, murder, Some(bears));
        cast_onto(&mut runner, P2, counterspell, Some(murder));
        assert_eq!(counter_cast_score(&mut runner, P1, negate), hold_value());
        assert_eq!(gate_penalty(&mut runner, P1, negate), 0.0);
        assert_eq!(
            (
                counter_worth(runner.state(), murder, P1),
                counter_worth(runner.state(), counterspell, P1)
            ),
            (CounterWorth::NoGain, CounterWorth::Nothing),
            "Murder is answered; letting it kill a rival's creature may help"
        );
        assert_eq!(
            counter_target_scores(&mut runner, P1, negate),
            HashMap::from([(murder, -10.0), (counterspell, -10.0)])
        );
    }

    #[test]
    fn the_unanswered_spell_is_the_one_countered() {
        let mut scenario = free_for_all(4);
        let elves = creature_card(&mut scenario, P0, ELVES);
        let alpha = scenario
            .add_creature_to_hand_from_oracle(P3, "Briarpack Alpha", 3, 3, BRIARPACK_ALPHA)
            .flash()
            .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{3}{G}"))
            .id();
        let misstep = instant(&mut scenario, P1, "Mental Misstep", "{U/P}", MENTAL_MISSTEP);
        let counter = instant(&mut scenario, P2, "Counterspell", "{U}{U}", COUNTERSPELL);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, elves, None);
        cast_onto(&mut runner, P3, alpha, None);
        cast_misstep(&mut runner, P1, misstep, elves);
        assert_eq!(gate_penalty(&mut runner, P2, counter), 0.0);
        let targets = counter_target_scores(&mut runner, P2, counter);
        assert_eq!(targets.len(), 3, "reach guard: every spell is offered");
        assert!(targets[&alpha] > 0.0, "{targets:?}");
        assert_eq!(targets[&elves], -10.0);
        assert_eq!(targets[&misstep], -10.0);
    }

    #[test]
    fn remand_can_take_back_the_ais_own_doomed_spell() {
        let mut scenario = free_for_all(2);
        let wurm = creature_card(&mut scenario, P0, CRAW_WURM);
        let rival = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
        let remand = instant(&mut scenario, P0, "Remand", "{1}{U}", REMAND);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, wurm, None);
        cast_onto(&mut runner, P1, rival, Some(wurm));
        assert_eq!(gate_penalty(&mut runner, P0, remand), 0.0);
        let targets = counter_target_scores(&mut runner, P0, remand);
        assert!(targets[&wurm] > 0.0, "{targets:?}");
        assert!(
            targets[&rival] > targets[&wurm],
            "resolving the Wurm beats taking it back: {targets:?}"
        );
    }

    /// CR 702.127a: Feed (Mouth // Feed) escaped with Underworld Breach was cast from
    /// a graveyard, so Remand can't return it. Its casting variant doesn't say so; the
    /// cast facts are seeded because the scenario has no split card.
    #[test]
    fn remand_does_not_take_back_a_spell_that_is_exiled_instead() {
        for from_graveyard in [false, true] {
            let mut scenario = free_for_all(2);
            let feed = scenario
                .add_spell_to_hand_from_oracle(
                    P0,
                    "Feed",
                    false,
                    "Draw a card for each creature you control with power 3 or greater.",
                )
                .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{3}{G}"))
                .id();
            let rival = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
            let remand = instant(&mut scenario, P0, "Remand", "{1}{U}", REMAND);
            let mut runner = fight_runner(scenario);
            cast_onto(&mut runner, P0, feed, None);
            cast_onto(&mut runner, P1, rival, Some(feed));
            if from_graveyard {
                let state = runner.state_mut();
                let spell = state.objects.get_mut(&feed).expect("Feed");
                spell.base_keywords = vec![Keyword::Aftermath];
                spell.keywords = vec![Keyword::Aftermath];
                spell.cast_from_zone = Some(Zone::Graveyard);
                let entry = state.stack.iter_mut().find(|entry| entry.id == feed);
                let ability = entry.and_then(StackEntry::ability_mut).expect("Feed");
                ability.context.cast_from_zone = Some(Zone::Graveyard);
            }
            let targets = counter_target_scores(&mut runner, P0, remand);
            assert!(targets[&rival] > 0.0, "reach guard: {targets:?}");
            assert_eq!(targets[&feed] > 0.0, !from_graveyard, "{targets:?}");
        }
    }

    #[test]
    fn the_ais_own_counter_already_answers_a_threat() {
        for answered_back in [false, true] {
            let mut scenario = free_for_all(2);
            let wurm = creature_card(&mut scenario, P0, CRAW_WURM);
            let force = instant(
                &mut scenario,
                P0,
                "Force of Will",
                "{3}{U}{U}",
                FORCE_OF_WILL,
            );
            let first = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
            let second = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
            let mut runner = fight_runner(scenario);
            cast_onto(&mut runner, P0, wurm, None);
            cast_onto(&mut runner, P1, first, Some(wurm));
            if answered_back {
                cast_onto(&mut runner, P0, force, Some(first));
            }
            let score = counter_cast_score(&mut runner, P1, second);
            assert_eq!(
                gate_penalty(&mut runner, P1, second),
                if answered_back {
                    0.0
                } else {
                    NO_GAIN_COUNTER_PENALTY
                }
            );
            if answered_back {
                assert!(score > 0.0, "control: the Wurm resolves, got {score}");
            } else {
                assert_eq!(score, hold_value());
            }
        }
    }

    #[test]
    fn one_counter_cannot_save_a_spell_from_two() {
        for rivals in [1, 2] {
            let mut scenario = free_for_all(2);
            let wurm = creature_card(&mut scenario, P0, CRAW_WURM);
            let hostile: Vec<_> = (0..rivals)
                .map(|_| instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL))
                .collect();
            let counter = instant(&mut scenario, P0, "Counterspell", "{U}{U}", COUNTERSPELL);
            let mut runner = fight_runner(scenario);
            cast_onto(&mut runner, P0, wurm, None);
            for rival in hostile {
                cast_onto(&mut runner, P1, rival, Some(wurm));
            }
            let score = counter_cast_score(&mut runner, P0, counter);
            assert_eq!(gate_penalty(&mut runner, P0, counter), 0.0);
            if rivals == 1 {
                assert!(score > 0.0, "control: one counter saves it, got {score}");
            } else {
                assert_eq!(score, hold_value());
            }
        }
    }

    #[test]
    fn what_a_later_counter_adds_depends_on_the_first_one() {
        // (counters on the Craterhoof in cast order, whether another is worth it)
        let counterspell = ("Counterspell", "{U}{U}", COUNTERSPELL);
        let remand = ("Remand", "{1}{U}", REMAND);
        let dismiss = ("Dismiss", "{2}{U}{U}", DISMISS);
        for (first_counters, worth_it) in [
            (vec![dismiss], false),
            (vec![remand], true),
            (vec![counterspell, remand], true),
        ] {
            let mut scenario = free_for_all(3);
            let craterhoof = creature_card(&mut scenario, P0, CRATERHOOF);
            let hostile: Vec<_> = first_counters
                .iter()
                .map(|(name, cost, text)| instant(&mut scenario, P1, name, cost, text))
                .collect();
            let scatter = instant(
                &mut scenario,
                P2,
                "Essence Scatter",
                "{1}{U}",
                ESSENCE_SCATTER,
            );
            let mut runner = fight_runner(scenario);
            cast_onto(&mut runner, P0, craterhoof, None);
            let unanswered = score_if_cast_now(&runner, P2, scatter);
            assert!(unanswered > 0.0, "reach guard: a threat, got {unanswered}");
            for counter in hostile {
                cast_onto(&mut runner, P1, counter, Some(craterhoof));
            }
            let state = runner.state();
            let top = state.stack.back().expect("the topmost counter");
            assert!(
                judged_reaches(state, top, is_counter)
                    .iter()
                    .any(|reach| acts_on(reach, craterhoof)),
                "reach guard: the engine answers what the counter is aimed at"
            );
            let score = counter_cast_score(&mut runner, P2, scatter);
            assert_eq!(gate_penalty(&mut runner, P2, scatter), 0.0);
            if worth_it {
                assert_eq!(score, unanswered, "{first_counters:?}");
            } else {
                assert_eq!(score, hold_value(), "{first_counters:?}");
            }
        }
    }

    #[test]
    fn a_doomed_spell_is_still_a_target_when_the_answer_may_fail() {
        let mut scenario = free_for_all(2);
        let craterhoof = creature_card(&mut scenario, P0, CRATERHOOF);
        let veil = instant(&mut scenario, P0, "Veil of Summer", "{G}", VEIL_OF_SUMMER);
        let first = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
        let scatter = instant(
            &mut scenario,
            P1,
            "Essence Scatter",
            "{1}{U}",
            ESSENCE_SCATTER,
        );
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, craterhoof, None);
        let unanswered = score_if_cast_now(&runner, P1, scatter);
        assert!(unanswered > 0.0, "reach guard: a threat, got {unanswered}");
        cast_onto(&mut runner, P1, first, Some(craterhoof));
        cast_onto(&mut runner, P0, veil, None);
        assert_eq!(counter_cast_score(&mut runner, P1, scatter), unanswered);
        assert_eq!(gate_penalty(&mut runner, P1, scatter), 0.0);
    }

    #[test]
    fn a_cantrip_counter_is_not_stopped_when_that_frees_a_bigger_threat() {
        let mut scenario = free_for_all(3);
        let craterhoof = creature_card(&mut scenario, P0, CRATERHOOF);
        let dismiss = instant(&mut scenario, P1, "Dismiss", "{2}{U}{U}", DISMISS);
        let counter = instant(&mut scenario, P2, "Counterspell", "{U}{U}", COUNTERSPELL);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, craterhoof, None);
        cast_onto(&mut runner, P1, dismiss, Some(craterhoof));
        let targets = counter_target_scores(&mut runner, P2, counter);
        assert_eq!(targets[&dismiss], -10.0);
    }

    #[test]
    fn a_ward_the_ai_can_pay_does_not_doom_its_spell() {
        let mut scenario = free_for_all(2);
        scenario.at_phase(engine::types::phase::Phase::PostCombatMain);
        let terror = scenario
            .add_creature_from_oracle(P1, "Tolarian Terror", 5, 5, TOLARIAN_TERROR)
            .id();
        let murder = instant(&mut scenario, P0, "Murder", "{1}{B}{B}", MURDER);
        let rival = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
        let counter = instant(&mut scenario, P0, "Counterspell", "{U}{U}", COUNTERSPELL);
        let mut runner = fight_runner(scenario);
        runner.cast(murder).target_object(terror).commit();
        let ward = runner.state().stack.back().expect("the ward trigger").id;
        assert!(
            ward != murder
                && judged_reaches(
                    runner.state(),
                    runner.state().stack.back().expect("the ward trigger"),
                    is_counter
                )
                .iter()
                .any(|reach| acts_on(reach, murder)),
            "reach guard: ward is above Murder and aimed at it"
        );
        cast_onto(&mut runner, P1, rival, Some(murder));
        assert_eq!(runner.state().stack.len(), 3, "reach guard");
        let score = counter_cast_score(&mut runner, P0, counter);
        let targets = counter_target_scores(&mut runner, P0, counter);
        assert!(
            score > 0.0 && targets[&rival] > 0.0,
            "cast {score}, targets {targets:?}"
        );
    }

    #[test]
    fn a_payable_counter_beside_a_hard_one_does_not_doom_the_ais_spell() {
        for leak_first in [true, false] {
            let mut scenario = free_for_all(2);
            let wurm = creature_card(&mut scenario, P0, CRAW_WURM);
            let leak = instant(&mut scenario, P1, "Mana Leak", "{1}{U}", MANA_LEAK);
            let hard = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
            let counter = instant(&mut scenario, P0, "Counterspell", "{U}{U}", COUNTERSPELL);
            let mut runner = fight_runner(scenario);
            cast_onto(&mut runner, P0, wurm, None);
            for rival in if leak_first {
                [leak, hard]
            } else {
                [hard, leak]
            } {
                cast_onto(&mut runner, P1, rival, Some(wurm));
            }
            let score = counter_cast_score(&mut runner, P0, counter);
            let targets = counter_target_scores(&mut runner, P0, counter);
            assert!(
                score > 0.0 && targets[&hard] > 0.0,
                "leak first {leak_first}: cast {score}, targets {targets:?}"
            );
            assert_eq!(targets[&leak], -10.0, "the hard counter remains");
        }
    }

    /// Paying for Mana Leak saves the Wurm whatever becomes of the rivals' fight.
    #[test]
    fn a_payable_counter_gives_no_credit_to_an_unrelated_one() {
        let mut scenario = free_for_all(3);
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let wurm = creature_card(&mut scenario, P0, CRAW_WURM);
        let leak = instant(&mut scenario, P1, "Mana Leak", "{1}{U}", MANA_LEAK);
        let murder = instant(&mut scenario, P2, "Murder", "{1}{B}{B}", MURDER);
        let rival = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
        let counter = instant(&mut scenario, P0, "Counterspell", "{U}{U}", COUNTERSPELL);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, wurm, None);
        cast_onto(&mut runner, P1, leak, Some(wurm));
        cast_onto(&mut runner, P2, murder, Some(bears));
        cast_onto(&mut runner, P1, rival, Some(murder));
        let targets = counter_target_scores(&mut runner, P0, counter);
        assert_eq!(targets[&rival], -10.0, "{targets:?}");
        assert!(targets[&leak] > 0.0, "{targets:?}");
    }

    #[test]
    fn a_rival_counters_card_is_no_reason_to_counter_it() {
        // Sol Ring under Dismiss.
        let mut scenario = free_for_all(3);
        let ring = scenario
            .add_artifact_to_hand_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.")
            .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{1}"))
            .id();
        let dismiss = instant(&mut scenario, P1, "Dismiss", "{2}{U}{U}", DISMISS);
        let counter = instant(&mut scenario, P2, "Counterspell", "{U}{U}", COUNTERSPELL);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, ring, None);
        cast_onto(&mut runner, P1, dismiss, Some(ring));
        assert_eq!(counter_cast_score(&mut runner, P2, counter), hold_value());
        assert_eq!(
            counter_target_scores(&mut runner, P2, counter),
            HashMap::from([(ring, -10.0), (dismiss, -10.0)])
        );
    }

    #[test]
    fn a_rival_counters_card_does_not_price_a_counter_that_cannot_reach_it() {
        let mut scenario = free_for_all(3);
        let birds = creature_card(
            &mut scenario,
            P0,
            (
                "Birds of Paradise",
                "{G}",
                0,
                1,
                "Flying\n{T}: Add one mana of any color.",
            ),
        );
        let first = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
        let dismiss = instant(&mut scenario, P1, "Dismiss", "{2}{U}{U}", DISMISS);
        let scatter = instant(
            &mut scenario,
            P2,
            "Essence Scatter",
            "{1}{U}",
            ESSENCE_SCATTER,
        );
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, birds, None);
        cast_onto(&mut runner, P1, first, Some(birds));
        cast_onto(&mut runner, P1, dismiss, Some(birds));
        assert_eq!(counter_cast_score(&mut runner, P2, scatter), hold_value());
    }

    /// Leyline of the Void replaces where the Wurm would go, so the engine does
    /// not answer what the AI's first counter acts on.
    #[test]
    fn an_own_counter_with_unread_aims_keeps_its_own_price() {
        let mut scenario = free_for_all(2);
        scenario.add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_OF_THE_VOID);
        let wurm = creature_card(&mut scenario, P0, CRAW_WURM);
        let rival = instant(&mut scenario, P0, "Counterspell", "{U}{U}", COUNTERSPELL);
        let first = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
        let second = instant(&mut scenario, P1, "Negate", "{1}{U}", NEGATE);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, wurm, None);
        cast_onto(&mut runner, P1, first, Some(wurm));
        cast_onto(&mut runner, P0, rival, Some(first));
        let state = runner.state();
        let aims = |id: ObjectId| {
            let entry = state.stack.iter().find(|e| e.id == id).expect("a counter");
            judged_reaches(state, entry, is_counter)
                .into_iter()
                .flat_map(|reach| reach.acted_on)
                .count()
        };
        assert_eq!(
            (aims(first), aims(rival)),
            (0, 1),
            "reach guard: only the AI's own counter is unread"
        );
        let targets = counter_target_scores(&mut runner, P1, second);
        assert!(targets[&rival] > 0.0, "{targets:?}");
    }

    const MOX_POISON: &str = "{T}: Add one mana of any color. You get two poison counters.";
    const EVERFLOWING_CHALICE: &str = "Multikicker {2} (You may pay an additional {2} any number of times as you cast this spell.)\nThis artifact enters with a charge counter on it for each time it was kicked.\n{T}: Add {C} for each charge counter on this artifact.";
    const RHYSTIC_STUDY: &str =
        "Whenever an opponent casts a spell, you may draw a card unless that player pays {1}.";
    const YOUNG_PYROMANCER: &str =
        "Whenever you cast an instant or sorcery spell, create a 1/1 red Elemental creature token.";
    const LEDGER_SHREDDER: &str = "Flying\nWhenever a player casts their second spell each turn, this creature connives. (Draw a card, then discard a card. If you discarded a nonland card, put a +1/+1 counter on this creature.)";
    const REACH_THROUGH_MISTS: &str = "Draw a card.";
    const AERIAL_EXTORTIONIST: &str = "Flying\nWhenever this creature enters or deals combat damage to a player, exile up to one target nonland permanent. For as long as that card remains exiled, its owner may cast it.\nWhenever another player casts a spell from anywhere other than their hand, draw a card.";
    const ULAMOG: &str = "When you cast this spell, exile two target permanents.\nIndestructible\nWhenever Ulamog attacks, defending player exiles the top twenty cards of their library.";
    const GLADEMUSE: &str =
        "Whenever a player casts a spell, if it's not their turn, that player draws a card.";
    const BARAL: &str = "Instant and sorcery spells you cast cost {1} less to cast.\nWhenever a spell or ability you control counters a spell, you may draw a card. If you do, discard a card.";
    const BLOOD_HUSTLER: &str = "Whenever you commit a crime, put a +1/+1 counter on this creature. This ability triggers only once each turn. (Targeting opponents, anything they control, and/or cards in their graveyards is a crime.)\n{3}{B}: Target opponent loses 1 life and you gain 1 life.";
    const RECYCLE: &str = "Skip your draw step.\nWhenever you play a card, draw a card.\nYour maximum hand size is two.";
    const PSYCHOSIS_CRAWLER: &str = "Psychosis Crawler's power and toughness are each equal to the number of cards in your hand.\nWhenever you draw a card, each opponent loses 1 life.";
    const RULE_OF_LAW: &str = "Each player can't cast more than one spell each turn.";
    const DAMPING_SPHERE: &str = "If a land is tapped for two or more mana, it produces {C} instead of any other type and amount.\nEach spell a player casts costs {1} more to cast for each other spell that player has cast this turn.";
    const LIER: &str = "Spells can't be countered.\nEach instant and sorcery card in your graveyard has flashback. The flashback cost is equal to that card's mana cost.";
    const EXPERIMENTAL_FRENZY: &str = "You may look at the top card of your library any time.\nYou may play lands and cast spells from the top of your library.\nYou can't play lands or cast spells from your hand.\n{3}{R}: Destroy this enchantment.";
    const SILENCE: &str = "Your opponents can't cast spells this turn.";
    const STORM_SEEKER: &str =
        "Storm Seeker deals damage to target player equal to the number of cards in that player's hand.";

    fn casts(action: &GameAction, spell: ObjectId) -> bool {
        matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell)
    }

    /// The gate's penalty on `ai` casting `counter` now, which the engine offers
    /// and the gate keeps.
    fn gate_penalty(
        runner: &mut engine::game::scenario::GameRunner,
        ai: PlayerId,
        counter: ObjectId,
    ) -> f64 {
        pass_to(runner, ai);
        let state = runner.state();
        let decision = engine::ai_support::build_decision_context(state);
        assert!(
            decision
                .candidates
                .iter()
                .any(|c| casts(&c.action, counter)),
            "reach guard: the engine offers the counter"
        );
        let config = AiConfig::default();
        gate_candidates(
            state,
            &decision,
            decision.candidates.clone(),
            ai,
            &config,
            &crate::context::AiContext::empty(&config.weights),
        )
        .iter()
        .find(|gated| casts(&gated.candidate.action, counter))
        .expect("the cast stays legal")
        .penalty
    }

    /// How many of the first `seeds` measured decisions cast `counter`.
    fn cast_count(
        state: &GameState,
        ai: PlayerId,
        counter: ObjectId,
        difficulty: AiDifficulty,
        seeds: u64,
    ) -> usize {
        (0..seeds)
            .filter(|&seed| {
                let config = measured(state, difficulty, seed);
                choose_action(state, ai, &config, &mut SmallRng::seed_from_u64(seed))
                    .is_some_and(|action| casts(&action, counter))
            })
            .count()
    }

    fn measured(state: &GameState, difficulty: AiDifficulty, seed: u64) -> AiConfig {
        create_config_for_players(difficulty, Platform::Native, state.players.len() as u8)
            .into_measurement(seed)
    }

    /// The softmax share of casting `counter`, which no draw decides.
    fn cast_share(
        state: &GameState,
        ai: PlayerId,
        counter: ObjectId,
        difficulty: AiDifficulty,
    ) -> f64 {
        let config = measured(state, difficulty, 0);
        let scored = score_candidates(state, ai, &config);
        let best = scored
            .iter()
            .map(|row| row.1)
            .fold(f64::NEG_INFINITY, f64::max);
        let weight = |score: f64| ((score - best) / config.temperature).exp();
        let total: f64 = scored.iter().map(|row| weight(row.1)).sum();
        let cast: f64 = scored
            .iter()
            .filter(|row| casts(&row.0, counter))
            .map(|row| weight(row.1))
            .sum();
        cast / total
    }

    /// `ai` holds a counter that gains it nothing: the gate says so, and the AI
    /// passes.
    fn assert_declines(
        runner: &mut engine::game::scenario::GameRunner,
        ai: PlayerId,
        counter: ObjectId,
    ) {
        let penalty = gate_penalty(runner, ai, counter);
        let state = runner.state();
        let results: Vec<_> = [
            (AiDifficulty::Medium, 40, 1),
            (AiDifficulty::Hard, 40, 1),
            (AiDifficulty::VeryHard, 8, 0),
            (AiDifficulty::CEDH, 8, 0),
        ]
        .into_iter()
        .map(|(difficulty, seeds, allowed)| {
            (
                difficulty,
                cast_share(state, ai, counter, difficulty),
                cast_count(state, ai, counter, difficulty, seeds),
                allowed,
            )
        })
        .collect();
        assert!(
            penalty == NO_GAIN_COUNTER_PENALTY
                && results
                    .iter()
                    .all(|(_, share, count, allowed)| *share <= 0.02 && count <= allowed),
            "penalty {penalty}; (difficulty, share, casts, allowed): {results:?}"
        );
    }

    /// The good play is still made, whatever the seed.
    fn assert_casts(
        runner: &mut engine::game::scenario::GameRunner,
        ai: PlayerId,
        counter: ObjectId,
    ) {
        pass_to(runner, ai);
        for difficulty in [AiDifficulty::Medium, AiDifficulty::VeryHard] {
            assert_eq!(
                cast_count(runner.state(), ai, counter, difficulty, 8),
                8,
                "{difficulty:?}"
            );
        }
    }

    /// P0's Llanowar Elves under P1's Mental Misstep, with `counter` in P2's hand
    /// and `islands` to pay for it. `add` puts permanents into play.
    fn elves_under_misstep(
        islands: usize,
        (name, cost, text): (&str, &str, &str),
        add: impl FnOnce(&mut GameScenario),
    ) -> (engine::game::scenario::GameRunner, ObjectId, [ObjectId; 2]) {
        let mut scenario = lean_fight(
            engine::types::format::FormatConfig::free_for_all(),
            4,
            &[
                (P0, ManaColor::Green, 1),
                (P1, ManaColor::Blue, 1),
                (P2, ManaColor::Blue, islands),
            ],
        );
        add(&mut scenario);
        let elves = creature_card(&mut scenario, P0, ELVES);
        let misstep = instant(&mut scenario, P1, "Mental Misstep", "{U/P}", MENTAL_MISSTEP);
        let counter = instant(&mut scenario, P2, name, cost, text);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, elves, None);
        cast_misstep(&mut runner, P1, misstep, elves);
        (runner, counter, [elves, misstep])
    }

    /// P0's Mox Poison, with Remand and two Islands for P1. `add` puts permanents
    /// into play.
    fn mox_and_remand(
        add: impl FnOnce(&mut GameScenario),
    ) -> (engine::game::scenario::GameRunner, ObjectId, ObjectId) {
        let mut scenario = lean_fight(
            engine::types::format::FormatConfig::free_for_all(),
            2,
            &[(P1, ManaColor::Blue, 2)],
        );
        add(&mut scenario);
        let mox = zero_cost_artifact(&mut scenario, "Mox Poison", MOX_POISON);
        let remand = instant(&mut scenario, P1, "Remand", "{1}{U}", REMAND);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, mox, None);
        (runner, remand, mox)
    }

    fn zero_cost_artifact(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
        scenario
            .add_artifact_to_hand_from_oracle(P0, name, text)
            .with_mana_cost(ManaCost::zero())
            .id()
    }

    const COUNTERSPELL_CARD: (&str, &str, &str) = ("Counterspell", "{U}{U}", COUNTERSPELL);
    const DISMISS_CARD: (&str, &str, &str) = ("Dismiss", "{2}{U}{U}", DISMISS);

    #[test]
    fn a_rivals_mana_creature_under_a_counter_is_worth_no_counter() {
        let (mut runner, counter, [elves, misstep]) =
            elves_under_misstep(2, COUNTERSPELL_CARD, |_| {});
        assert_declines(&mut runner, P2, counter);
        assert_eq!(
            counter_worth(runner.state(), elves, P2),
            CounterWorth::NoGain
        );
        assert_eq!(
            counter_worth(runner.state(), misstep, P2),
            CounterWorth::NoGain,
            "it only saves a rival's Elves"
        );
    }

    #[test]
    fn a_counter_that_draws_is_no_better_on_an_answered_mana_creature() {
        let (mut runner, dismiss, _) = elves_under_misstep(4, DISMISS_CARD, |_| {});
        assert_declines(&mut runner, P2, dismiss);
    }

    #[test]
    fn a_draw_trigger_on_top_leaves_the_answered_spell_answered() {
        let (mut runner, counter, [elves, misstep]) =
            elves_under_misstep(2, COUNTERSPELL_CARD, |scenario| {
                scenario.add_enchantment_from_oracle(P0, "Rhystic Study", RHYSTIC_STUDY);
            });
        let top = runner.state().stack.back().expect("the Study trigger").id;
        assert!(
            top != misstep && runner.state().stack.len() == 3,
            "reach guard: P0's trigger from the Misstep is on top"
        );
        assert_declines(&mut runner, P2, counter);
        assert_eq!(
            counter_worth(runner.state(), elves, P2),
            CounterWorth::NoGain
        );
    }

    #[test]
    fn an_opponents_cast_trigger_is_no_payoff_for_the_ais_cast() {
        let (mut runner, counter, _) = elves_under_misstep(2, COUNTERSPELL_CARD, |scenario| {
            scenario.add_enchantment_from_oracle(P2, "Rhystic Study", RHYSTIC_STUDY);
        });
        assert_eq!(
            runner.state().stack.len(),
            4,
            "reach guard: the Elves, a trigger, the Misstep, a trigger"
        );
        assert_declines(&mut runner, P2, counter);
    }

    #[test]
    fn a_spell_its_owner_recasts_for_free_is_worth_no_remand() {
        let (mut runner, remand, mox) = mox_and_remand(|_| {});
        assert_declines(&mut runner, P1, remand);
        let forecast = |redirect| {
            CounterForecast::new(&mut StackForecast::new(runner.state()), P1, None)
                .worth(mox, redirect)
        };
        assert_eq!(
            forecast(Some(&SpellStackToGraveyardReplacement::Hand)),
            CounterWorth::NoGain
        );
        assert_eq!(
            forecast(None),
            CounterWorth::Stops(0.0),
            "a plain counter does stop it"
        );
    }

    /// CR 601.2f: a cost change the player holds, with no such static on the
    /// battlefield, is as much a reason not to call a recast free as a printed
    /// one.
    /// The effect is built by hand: no supported card makes a player-held increase.
    /// The nearest printed one is Academy Loremaster ("spells they cast this turn
    /// cost {2} more to cast").
    #[test]
    fn a_player_held_cost_change_stops_a_recast_looking_free() {
        use engine::types::ability::{ContinuousModification, Duration, StaticDefinition};
        use engine::types::mana::ManaCost;
        use engine::types::statics::{CostModifyMode, CostReductionReach, StaticMode};

        let (mut runner, _, mox) = mox_and_remand(|_| {});
        let forecast = |runner: &engine::game::scenario::GameRunner| {
            CounterForecast::new(&mut StackForecast::new(runner.state()), P1, None)
                .worth(mox, Some(&SpellStackToGraveyardReplacement::Hand))
        };
        assert_eq!(
            forecast(&runner),
            CounterWorth::NoGain,
            "reach guard: without the effect the recast looks free"
        );

        runner.state_mut().add_transient_continuous_effect(
            mox,
            P0,
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: P0 },
            vec![ContinuousModification::GrantStaticAbility {
                definition: Box::new(StaticDefinition::new(StaticMode::ModifyCost {
                    mode: CostModifyMode::Raise,
                    amount: ManaCost::generic(1),
                    spell_filter: None,
                    dynamic_count: None,
                    reach: CostReductionReach::SpillsToGeneric,
                })),
            }],
            None,
        );
        assert!(
            !engine::game::functioning_abilities::static_kind_present(
                runner.state(),
                StaticModeKind::ModifyCost
            ),
            "reach guard: no object carries the cost change"
        );
        assert_ne!(forecast(&runner), CounterWorth::NoGain);
    }

    #[test]
    fn a_second_counter_on_an_answered_threat_is_declined() {
        let mut scenario = lean_fight(
            engine::types::format::FormatConfig::free_for_all(),
            2,
            &[(P0, ManaColor::Green, 6), (P1, ManaColor::Blue, 4)],
        );
        let wurm = creature_card(&mut scenario, P0, CRAW_WURM);
        let [first, second] =
            [(); 2].map(|()| instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL));
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, wurm, None);
        cast_onto(&mut runner, P1, first, Some(wurm));
        assert_declines(&mut runner, P1, second);
    }

    #[test]
    fn a_threat_the_owner_must_pay_for_again_is_remanded() {
        let mut scenario = lean_fight(
            engine::types::format::FormatConfig::free_for_all(),
            2,
            &[(P0, ManaColor::Green, 6), (P1, ManaColor::Blue, 2)],
        );
        let wurm = creature_card(&mut scenario, P0, CRAW_WURM);
        let remand = instant(&mut scenario, P1, "Remand", "{1}{U}", REMAND);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, wurm, None);
        assert_eq!(gate_penalty(&mut runner, P1, remand), 0.0);
        assert_casts(&mut runner, P1, remand);
    }

    #[test]
    fn the_ais_own_or_unanswered_mana_creature_draws_no_penalty() {
        // The AI's own Elves under the Misstep, then a rival's uncontested ones.
        for ai in [P0, P2] {
            let mut scenario = free_for_all(4);
            let elves = creature_card(&mut scenario, P0, ELVES);
            let misstep = instant(&mut scenario, P1, "Mental Misstep", "{U/P}", MENTAL_MISSTEP);
            let counter = instant(&mut scenario, ai, "Counterspell", "{U}{U}", COUNTERSPELL);
            let mut runner = fight_runner(scenario);
            cast_onto(&mut runner, P0, elves, None);
            if ai == P0 {
                cast_misstep(&mut runner, P1, misstep, elves);
            }
            assert_eq!(gate_penalty(&mut runner, ai, counter), 0.0, "{ai:?}");
        }
    }

    #[test]
    fn a_zero_cost_spell_with_a_kicker_is_not_a_free_recast() {
        for kicks in [3, 0] {
            let mut scenario = lean_fight(
                engine::types::format::FormatConfig::free_for_all(),
                2,
                &[(P0, ManaColor::Green, 6), (P1, ManaColor::Blue, 2)],
            );
            let chalice =
                zero_cost_artifact(&mut scenario, "Everflowing Chalice", EVERFLOWING_CHALICE);
            let remand = instant(&mut scenario, P1, "Remand", "{1}{U}", REMAND);
            let mut runner = fight_runner(scenario);
            let cast = runner.cast(chalice);
            if kicks == 0 {
                cast.decline_optional().commit();
            } else {
                cast.accept_optional().commit();
            }
            assert!(
                matches!(
                    top_spell(&runner).kind,
                    StackEntryKind::Spell { actual_mana_spent, .. } if actual_mana_spent == 2 * kicks
                ),
                "reach guard: kicked {kicks} times"
            );
            assert_eq!(gate_penalty(&mut runner, P1, remand), 0.0, "{kicks} kicks");
        }
    }

    #[test]
    fn a_free_recast_that_is_restricted_draws_no_penalty() {
        type Board = (&'static str, fn(&mut GameScenario));
        let boards: [Board; 3] = [
            ("Rule of Law", |scenario| {
                scenario.add_enchantment_from_oracle(P1, "Rule of Law", RULE_OF_LAW);
            }),
            ("Damping Sphere", |scenario| {
                scenario.add_artifact_from_oracle(P1, "Damping Sphere", DAMPING_SPHERE);
            }),
            ("Lier, Disciple of the Drowned", |scenario| {
                scenario.add_creature_from_oracle(P0, "Lier, Disciple of the Drowned", 3, 4, LIER);
            }),
        ];
        for (name, add) in boards {
            let (mut runner, remand, _) = mox_and_remand(add);
            assert!(
                matches!(
                    top_spell(&runner).kind,
                    StackEntryKind::Spell {
                        actual_mana_spent: 0,
                        ..
                    }
                ),
                "reach guard: the Mox was free under {name}"
            );
            assert_eq!(gate_penalty(&mut runner, P1, remand), 0.0, "{name}");
        }
        let (mut runner, remand, mox) = mox_and_remand(|_| {});
        // The card would return to the AI's hand, not to its caster's.
        runner
            .state_mut()
            .objects
            .get_mut(&mox)
            .expect("the Mox")
            .owner = P1;
        assert_eq!(gate_penalty(&mut runner, P1, remand), 0.0, "the AI's card");
    }

    #[test]
    fn a_free_spell_cast_from_the_library_is_not_a_free_recast() {
        let mut scenario = lean_fight(
            engine::types::format::FormatConfig::free_for_all(),
            2,
            &[(P1, ManaColor::Blue, 2)],
        );
        scenario.add_enchantment_from_oracle(P0, "Experimental Frenzy", EXPERIMENTAL_FRENZY);
        let mox = scenario
            .add_creature_to_library_top(P0, "Mox Poison", 0, 0)
            .as_artifact()
            .from_oracle_text(MOX_POISON)
            .with_mana_cost(ManaCost::zero())
            .id();
        let remand = instant(&mut scenario, P1, "Remand", "{1}{U}", REMAND);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, mox, None);
        assert_eq!(
            runner.state().objects[&mox].cast_from_zone,
            Some(Zone::Library),
            "reach guard"
        );
        assert_eq!(gate_penalty(&mut runner, P1, remand), 0.0);
    }

    #[test]
    fn a_counter_whose_cast_pays_the_ai_draws_no_penalty() {
        type Board = (&'static str, f64, fn(&mut GameScenario));
        let on_the_mox: [Board; 4] = [
            ("Young Pyromancer", 0.0, |scenario| {
                scenario.add_creature_from_oracle(P1, "Young Pyromancer", 2, 1, YOUNG_PYROMANCER);
            }),
            // Draws for whoever casts on another player's turn.
            ("Glademuse", 0.0, |scenario| {
                scenario.add_enchantment_from_oracle(P0, "Glademuse", GLADEMUSE);
            }),
            // "Another player", and only from outside the hand.
            ("Aerial Extortionist", NO_GAIN_COUNTER_PENALTY, |scenario| {
                scenario.add_creature_from_oracle(
                    P1,
                    "Aerial Extortionist",
                    4,
                    3,
                    AERIAL_EXTORTIONIST,
                );
            }),
            // Its cast trigger works only while it is on the stack.
            (
                "Ulamog, the Ceaseless Hunger",
                NO_GAIN_COUNTER_PENALTY,
                |scenario| {
                    scenario.add_creature_from_oracle(
                        P1,
                        "Ulamog, the Ceaseless Hunger",
                        10,
                        10,
                        ULAMOG,
                    );
                },
            ),
        ];
        for (name, penalty, add) in on_the_mox {
            let (mut runner, remand, _) = mox_and_remand(add);
            assert_eq!(gate_penalty(&mut runner, P1, remand), penalty, "{name}");
        }
        let on_the_elves: [(Board, (&str, &str, &str)); 5] = [
            (
                ("Baral, Chief of Compliance", 0.0, |scenario| {
                    scenario.add_creature_from_oracle(
                        P2,
                        "Baral, Chief of Compliance",
                        1,
                        3,
                        BARAL,
                    );
                }),
                COUNTERSPELL_CARD,
            ),
            (
                ("Blood Hustler", 0.0, |scenario| {
                    scenario.add_creature_from_oracle(P2, "Blood Hustler", 3, 1, BLOOD_HUSTLER);
                }),
                COUNTERSPELL_CARD,
            ),
            (
                ("Recycle", 0.0, |scenario| {
                    scenario.add_enchantment_from_oracle(P2, "Recycle", RECYCLE);
                }),
                COUNTERSPELL_CARD,
            ),
            (
                ("Psychosis Crawler, drawing", 0.0, |scenario| {
                    scenario
                        .add_creature_from_oracle(P2, "Psychosis Crawler", 0, 0, PSYCHOSIS_CRAWLER)
                        .as_artifact_creature();
                }),
                DISMISS_CARD,
            ),
            (
                (
                    "Psychosis Crawler, not drawing",
                    NO_GAIN_COUNTER_PENALTY,
                    |scenario| {
                        scenario
                            .add_creature_from_oracle(
                                P2,
                                "Psychosis Crawler",
                                0,
                                0,
                                PSYCHOSIS_CRAWLER,
                            )
                            .as_artifact_creature();
                    },
                ),
                COUNTERSPELL_CARD,
            ),
        ];
        for ((name, penalty, add), counter) in on_the_elves {
            let (mut runner, counter, _) = elves_under_misstep(4, counter, add);
            assert_eq!(gate_penalty(&mut runner, P2, counter), penalty, "{name}");
        }
    }

    #[test]
    fn an_ordinal_cast_trigger_counts_only_for_that_spell() {
        for cast_before in [0, 1] {
            let mut scenario = lean_fight(
                engine::types::format::FormatConfig::free_for_all(),
                2,
                &[(P1, ManaColor::Blue, 3)],
            );
            scenario.add_creature_from_oracle(P1, "Ledger Shredder", 1, 3, LEDGER_SHREDDER);
            let mists = instant(
                &mut scenario,
                P1,
                "Reach Through Mists",
                "{U}",
                REACH_THROUGH_MISTS,
            );
            let mox = zero_cost_artifact(&mut scenario, "Mox Poison", MOX_POISON);
            let remand = instant(&mut scenario, P1, "Remand", "{1}{U}", REMAND);
            let mut runner = fight_runner(scenario);
            if cast_before == 1 {
                cast_onto(&mut runner, P1, mists, None);
                runner.resolve_top();
            }
            cast_onto(&mut runner, P0, mox, None);
            let penalty = gate_penalty(&mut runner, P1, remand);
            let recorded = runner
                .state()
                .spells_cast_this_turn_by_player
                .get(&P1)
                .map_or(0, |spells| spells.len());
            assert_eq!(recorded, cast_before, "reach guard");
            assert_eq!(
                penalty,
                if cast_before == 1 {
                    0.0
                } else {
                    NO_GAIN_COUNTER_PENALTY
                },
                "{cast_before} cast before"
            );
        }
    }

    #[test]
    fn a_teammates_cast_trigger_is_no_payoff_for_the_ais_cast() {
        let mut scenario = lean_fight(
            engine::types::format::FormatConfig::two_headed_giant(),
            4,
            &[(P2, ManaColor::Blue, 2)],
        );
        scenario.add_creature_from_oracle(P3, "Young Pyromancer", 2, 1, YOUNG_PYROMANCER);
        let mox = zero_cost_artifact(&mut scenario, "Mox Poison", MOX_POISON);
        let remand = instant(&mut scenario, P2, "Remand", "{1}{U}", REMAND);
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, mox, None);
        assert_eq!(
            gate_penalty(&mut runner, P2, remand),
            NO_GAIN_COUNTER_PENALTY
        );
    }

    #[test]
    fn an_answered_threat_draws_no_penalty_when_the_ai_may_not_counter_later() {
        // Silence would stop the AI, P1, from answering once its Mana Leak fails.
        let mut scenario = free_for_all(3);
        scenario.add_basic_land(P2, ManaColor::White);
        let craterhoof = creature_card(&mut scenario, P0, CRATERHOOF);
        let leak = instant(&mut scenario, P1, "Mana Leak", "{1}{U}", MANA_LEAK);
        let silence = instant(&mut scenario, P2, "Silence", "{W}", SILENCE);
        let scatter = instant(
            &mut scenario,
            P1,
            "Essence Scatter",
            "{1}{U}",
            ESSENCE_SCATTER,
        );
        let mut runner = fight_runner(scenario);
        cast_onto(&mut runner, P0, craterhoof, None);
        cast_onto(&mut runner, P1, leak, Some(craterhoof));
        cast_onto(&mut runner, P2, silence, None);
        assert_eq!(gate_penalty(&mut runner, P1, scatter), 0.0);
    }

    /// Storm Seeker kills the AI, at 1 life, unless its hand is empty.
    #[test]
    fn a_wasted_counter_is_still_cast_when_emptying_the_hand_saves_the_game() {
        let mut scenario = lean_fight(
            engine::types::format::FormatConfig::free_for_all(),
            3,
            &[
                (P0, ManaColor::Green, 8),
                (P1, ManaColor::Blue, 2),
                (P2, ManaColor::Blue, 2),
            ],
        );
        scenario.with_life(P2, 1);
        let seeker = instant(&mut scenario, P0, "Storm Seeker", "{3}{G}", STORM_SEEKER);
        let alpha = scenario
            .add_creature_to_hand_from_oracle(P0, "Briarpack Alpha", 3, 3, BRIARPACK_ALPHA)
            .flash()
            .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{3}{G}"))
            .id();
        let rival = instant(&mut scenario, P1, "Counterspell", "{U}{U}", COUNTERSPELL);
        let scatter = instant(
            &mut scenario,
            P2,
            "Essence Scatter",
            "{1}{U}",
            ESSENCE_SCATTER,
        );
        let mut runner = fight_runner(scenario);
        runner.cast(seeker).target_player(P2).commit();
        cast_onto(&mut runner, P0, alpha, None);
        cast_onto(&mut runner, P1, rival, Some(alpha));
        // Not the penalty: a later improvement may remove it.
        let _ = gate_penalty(&mut runner, P2, scatter);
        assert_casts(&mut runner, P2, scatter);
    }
}
