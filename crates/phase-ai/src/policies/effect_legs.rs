//! What filling one target slot does to the object or player that fills it.
//!
//! A chain such as Path to Exile's names one target and then acts on several
//! recipients: the target, its controller, the caster. Adding all of that up
//! reads a reward for someone else as help for the target. [`slot_reading`]
//! instead follows each instruction to its own recipient (CR 608.2c) and answers
//! only when the engine's slot data names the instruction that declared the slot
//! (CR 601.2c) and every instruction with a known effect is accounted for.
//! Everything else is [`SlotReading::Unread`], and the caller keeps its general
//! heuristic.

use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::object_reads::Reader;
use engine::game::players;
use engine::types::ability::{
    extract_target_filter_from_effect, DoubleTarget, Effect, EffectKind, EffectScope, PlayerFilter,
    PlayerRelation, QuantityRef, ResolvedAbility, TapStateChange, TargetChoiceTiming, TargetFilter,
    TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::counter::positive_counter_entries;
use engine::types::game_state::{
    CastingVariant, TargetSelectionProgress, TargetSelectionSlot, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::context::PolicyContext;
use super::effect_classify::{
    counter_growth_polarity, effect_polarity, invert, player_impact, EffectPolarity,
};
use super::stack_awareness::can_be_destroyed;

/// What the pending spell or ability does to one candidate for one target slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlotReading {
    Helps,
    Hurts,
    /// CR 702.12b: Destroy aimed at an indestructible permanent. It stays, and its
    /// controller still gets the reward the spell gives them.
    Survives,
    /// CR 613.1b: the AI gains control of this object. The rider says what an
    /// object the AI already controls gets out of it.
    Takes(StealRider),
    /// The slot shows no clear gain or loss: no counters to double, counters
    /// of uncertain value on our side, or a graveyard exile with no net cost.
    /// CR 608.2h: counters are counted at resolution, after any responses.
    NoOp,
    /// Not provable from the slot. The caller keeps its existing reading.
    Unread,
}

/// What a steal does besides changing control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StealRider {
    /// It untaps the object, and everything else it does to the object helps.
    UntapsAndHelps,
    Other,
}

/// Reads the slot `target` would fill. `position` is the target's place in the
/// submission: 0 for `ChooseTarget`, the index for `SelectTargets`.
pub(crate) fn slot_reading(
    ctx: &PolicyContext<'_>,
    position: usize,
    target: &TargetRef,
) -> SlotReading {
    SlotChain::bind(ctx, position).map_or(SlotReading::Unread, |chain| chain.read(ctx, target))
}

/// Only an isolated counter multiplication lets the policy rule out a
/// target without also ruling out a useful rider.
pub(super) fn counter_multiplying_reading(
    ctx: &PolicyContext<'_>,
    target: &TargetRef,
) -> Option<SlotReading> {
    let chain = SlotChain::bind(ctx, 0)?;
    chain.counter_multiplier()?;
    Some(chain.read(ctx, target))
}

/// The legal targets of the slot at `position` of the submission.
pub(crate) fn slot_targets<'a>(ctx: &'a PolicyContext<'_>, position: usize) -> &'a [TargetRef] {
    match target_prompt(ctx) {
        Some((_, selection)) if position == 0 => &selection.current_legal_targets,
        Some((slots, selection)) => slots
            .get(selection.current_slot + position)
            .map_or(&[], |slot| slot.legal_targets.as_slice()),
        None => &[],
    }
}

pub(super) fn target_prompt<'a>(
    ctx: &'a PolicyContext<'_>,
) -> Option<(&'a [TargetSelectionSlot], &'a TargetSelectionProgress)> {
    match &ctx.decision.waiting_for {
        WaitingFor::TargetSelection {
            target_slots,
            selection,
            ..
        }
        | WaitingFor::TriggerTargetSelection {
            target_slots,
            selection,
            ..
        } => Some((target_slots, selection)),
        _ => None,
    }
}

/// Whether the slot being filled can be declined.
pub(super) fn current_slot_optional(ctx: &PolicyContext<'_>) -> bool {
    target_prompt(ctx)
        .and_then(|(slots, selection)| slots.get(selection.current_slot))
        .is_some_and(|slot| slot.optional)
}

/// Whether the chain is one instruction that doubles the counters on each of
/// its targets. CR 701.10e gives each permanent as many counters as that
/// permanent already has, so every slot can be read alone. Other instructions
/// that announce several targets are not admitted: they can divide a pool, give
/// the targets different roles, or be followed by a rider or a delayed return.
fn doubles_each_target_alone(nodes: &[&ResolvedAbility]) -> bool {
    let [node] = nodes else {
        return false;
    };
    node.multi_target.is_some()
        && matches!(
            node.effect,
            Effect::Double {
                target_kind: DoubleTarget::Counters { .. },
                ..
            }
        )
}

/// What the declaring instruction does to the object that fills its slot. A
/// doubling of counters has no sign of its own: it takes the sign of the
/// counters the candidate bears.
fn polarity_for_object(
    ctx: &PolicyContext<'_>,
    node: &ResolvedAbility,
    candidate: ObjectId,
) -> EffectPolarity {
    let Effect::Double {
        target_kind: DoubleTarget::Counters { counter_type },
        ..
    } = &node.effect
    else {
        return effect_polarity(&node.effect);
    };
    let Some(object) = ctx.state.objects.get(&candidate) else {
        return EffectPolarity::Contextual;
    };
    // CR 122.1: counters can interact with abilities on their bearer. Assume
    // an uncertain mix serves an opponent, but don't seek it for ourselves.
    let mut signs = positive_counter_entries(object.counters(Reader::Outside))
        .filter(|(kind, _)| counter_type.as_ref().is_none_or(|wanted| wanted == *kind))
        .map(|(kind, _)| counter_growth_polarity(object, kind));
    match signs.next() {
        None => EffectPolarity::Contextual,
        Some(sign) if sign != EffectPolarity::Contextual && signs.all(|other| other == sign) => {
            sign
        }
        Some(_) if players::is_opponent(ctx.state, ctx.ai_player, object.controller) => {
            EffectPolarity::Beneficial
        }
        Some(_) => EffectPolarity::Contextual,
    }
}

/// Who an instruction acts on, relative to the slot being filled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Recipient {
    /// Whatever fills this slot.
    Slot,
    /// Every player except the one that fills this slot.
    AllButSlot,
    /// The controller or owner of the object that fills this slot.
    ItsController,
    /// Someone or something this slot does not decide.
    Elsewhere,
    Unclear,
}

/// One instruction, from the one that declared the slot onwards.
struct Leg<'a> {
    node: &'a ResolvedAbility,
    recipient: Recipient,
    /// What the instruction does to the candidate. For [`Recipient::AllButSlot`],
    /// the opposite of what it does to the others.
    effect_on_target: EffectPolarity,
}

/// The pending chain with one slot bound to the instruction that declared it.
struct SlotChain<'a> {
    nodes: Vec<&'a ResolvedAbility>,
    slots: &'a [TargetSelectionSlot],
    slot: usize,
    /// For each slot, the index in `nodes` of the instruction that declared it.
    declared_by: Vec<usize>,
}

impl<'a> SlotChain<'a> {
    /// CR 601.2c: binds slots to instructions in order. The binding holds only if
    /// the declaring effects match the engine slots one to one, except for
    /// independent repetitions of a lone counter doubling.
    fn bind(ctx: &'a PolicyContext<'_>, position: usize) -> Option<Self> {
        let root: &ResolvedAbility = match &ctx.decision.waiting_for {
            WaitingFor::TargetSelection { pending_cast, .. }
                if pending_cast.casting_variant != CastingVariant::Mutate =>
            {
                &pending_cast.ability
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                &ctx.state.pending_trigger.as_deref()?.ability
            }
            _ => return None,
        };
        let (slots, selection) = target_prompt(ctx)?;
        match &ctx.candidate.action {
            GameAction::ChooseTarget { .. } => {}
            // A shorter list declined an optional slot, so a target's place in it
            // no longer names its slot.
            GameAction::SelectTargets { targets }
                if selection.current_slot + targets.len() == slots.len() => {}
            _ => return None,
        }
        let slot = selection.current_slot + position;

        let nodes: Vec<_> =
            std::iter::successors(Some(root), |node| node.sub_ability.as_deref()).collect();
        if nodes.iter().any(|node| node.else_ability.is_some()) {
            return None;
        }
        let mut declared_by: Vec<_> = (0..nodes.len())
            .filter(|&index| announces_target(nodes[index]))
            .collect();
        if declared_by == [0] && doubles_each_target_alone(&nodes) {
            declared_by.resize(slots.len(), 0);
        }
        let bound = declared_by.len() == slots.len()
            && declared_by
                .iter()
                .zip(slots)
                .all(|(&index, slot)| EffectKind::from(&nodes[index].effect) == slot.effect_kind);
        // What a moved counter or a copy does to a target depends on the other
        // object involved, which this reading does not look at.
        let relational = matches!(
            nodes[*declared_by.get(slot)?].effect,
            Effect::MoveCounters { .. } | Effect::BecomeCopy { .. }
        );
        (bound && !relational).then_some(Self {
            nodes,
            slots,
            slot,
            declared_by,
        })
    }

    /// CR 701.10e: a lone instruction adds counters according to the
    /// target's own count. A longer chain can matter even at zero.
    fn counter_multiplier(&self) -> Option<&Effect> {
        let [node] = self.nodes.as_slice() else {
            return None;
        };
        match &node.effect {
            effect @ Effect::Double {
                target_kind: DoubleTarget::Counters { .. },
                ..
            } => Some(effect),
            effect @ Effect::MultiplyCounter { multiplier, .. } if *multiplier > 1 => Some(effect),
            _ => None,
        }
    }

    fn read(&self, ctx: &PolicyContext<'_>, target: &TargetRef) -> SlotReading {
        let legs = self.legs(ctx, target);
        if let (TargetRef::Object(id), Some(effect)) = (target, self.counter_multiplier()) {
            let no_gain = if let Effect::MultiplyCounter { counter_type, .. } = effect {
                ctx.state.objects.get(id).is_some_and(|object| {
                    !positive_counter_entries(object.counters(Reader::Outside))
                        .any(|(present, _)| present == counter_type)
                })
            } else {
                legs[0].effect_on_target == EffectPolarity::Contextual
            };
            if no_gain {
                return SlotReading::NoOp;
            }
        }
        match target {
            TargetRef::Object(_) => steal(ctx, &legs)
                .or_else(|| {
                    self.destroy_leaves_it(ctx, &legs, target)
                        .then_some(SlotReading::Survives)
                })
                .unwrap_or_else(|| net_effect(&legs)),
            TargetRef::Player(player) => match net_effect(&legs) {
                SlotReading::Hurts
                    if is_player_graveyard_exile(&self.nodes[self.declaring_node()].effect)
                        && opponent_wants_card_in_graveyard(ctx, *player) =>
                {
                    SlotReading::Helps
                }
                SlotReading::Hurts if self.exile_costs_nothing(ctx, *player) => SlotReading::NoOp,
                reading => reading,
            },
        }
    }

    fn declaring_node(&self) -> usize {
        self.declared_by[self.slot]
    }

    fn legs(&self, ctx: &PolicyContext<'_>, target: &TargetRef) -> Vec<Leg<'a>> {
        (self.declaring_node()..self.nodes.len())
            .map(|index| {
                let node = self.nodes[index];
                let recipient = if index == self.declaring_node() {
                    Recipient::Slot
                } else if self.declared_by.contains(&index) {
                    Recipient::Elsewhere
                } else {
                    self.recipient(index, target)
                };
                let polarity = match target {
                    TargetRef::Object(id) if index == self.declaring_node() => {
                        polarity_for_object(ctx, node, *id)
                    }
                    TargetRef::Object(_) => effect_polarity(&node.effect),
                    TargetRef::Player(_) => polarity_for_player(ctx, node),
                };
                Leg {
                    node,
                    recipient,
                    effect_on_target: match recipient {
                        Recipient::AllButSlot => invert(polarity),
                        _ => polarity,
                    },
                }
            })
            .collect()
    }

    /// CR 608.2c: who an instruction that announces no target of its own acts on.
    fn recipient(&self, index: usize, target: &TargetRef) -> Recipient {
        let node = self.nodes[index];
        let is_player = matches!(target, TargetRef::Player(_));
        let sole_antecedent = self.targets_announced_before(index) == 1;
        // "It" and "that player", when only one target can be meant.
        let parent_target = || {
            let binds = match target {
                TargetRef::Object(_) => true,
                // After a reveal the same reference names the revealed card.
                TargetRef::Player(_) => matches!(
                    node.effect,
                    Effect::Draw { .. }
                        | Effect::Discard { .. }
                        | Effect::GainLife { .. }
                        | Effect::LoseLife { .. }
                ),
            };
            if sole_antecedent && binds {
                Recipient::Slot
            } else {
                Recipient::Unclear
            }
        };

        // A card that starts in a library or hand is not the chosen object, but it
        // can be the chosen player's to lose.
        if !is_player
            && matches!(
                node.effect,
                Effect::ChangeZone {
                    origin: Some(Zone::Library | Zone::Hand),
                    ..
                }
            )
        {
            return Recipient::Elsewhere;
        }

        let filter = node.effect.target_filter();
        if let Some(scope) = &node.player_scope {
            let all_but_target = matches!(
                scope,
                PlayerFilter::AllExcept {
                    exclude,
                    relation: PlayerRelation::All,
                } if matches!(**exclude, PlayerFilter::TargetPlayer)
            );
            let each_of_them = matches!(
                filter,
                Some(TargetFilter::Controller | TargetFilter::ScopedPlayer)
            );
            return if is_player && sole_antecedent && all_but_target && each_of_them {
                Recipient::AllButSlot
            } else {
                Recipient::Unclear
            };
        }

        if let Effect::GenericEffect {
            static_abilities,
            target: None,
            ..
        } = &node.effect
        {
            return if static_abilities
                .iter()
                .all(|granted| granted.affected == Some(TargetFilter::ParentTarget))
            {
                parent_target()
            } else {
                Recipient::Unclear
            };
        }

        match filter {
            Some(TargetFilter::ParentTarget) => parent_target(),
            // The index counts chosen targets, so a declined slot before either
            // one would shift it.
            Some(TargetFilter::ParentTargetSlot { index }) => {
                let before = self.slots.iter().take(self.slot.max(*index));
                if before.into_iter().any(|slot| slot.optional) {
                    Recipient::Unclear
                } else if *index == self.slot {
                    Recipient::Slot
                } else {
                    Recipient::Elsewhere
                }
            }
            Some(TargetFilter::DeclaredPlayer { group }) => {
                if self.nodes[self.declaring_node()].declares_chosen_group == Some(*group) {
                    Recipient::Slot
                } else {
                    Recipient::Elsewhere
                }
            }
            Some(TargetFilter::Controller | TargetFilter::OriginalController) => {
                Recipient::Elsewhere
            }
            Some(TargetFilter::SelfRef) => {
                if *target == TargetRef::Object(node.source_id) {
                    Recipient::Unclear
                } else {
                    Recipient::Elsewhere
                }
            }
            Some(TargetFilter::ParentTargetController | TargetFilter::ParentTargetOwner)
                if !is_player =>
            {
                Recipient::ItsController
            }
            _ => Recipient::Unclear,
        }
    }

    fn targets_announced_before(&self, index: usize) -> usize {
        self.declared_by
            .iter()
            .filter(|&&node| node < index)
            .count()
    }

    /// CR 702.12b: the Destroy does nothing, and the controller's reward does not
    /// depend on it. With a second target the reward could be the other one's.
    fn destroy_leaves_it(
        &self,
        ctx: &PolicyContext<'_>,
        legs: &[Leg<'_>],
        target: &TargetRef,
    ) -> bool {
        let TargetRef::Object(id) = target else {
            return false;
        };
        let [declaring, rest @ ..] = legs else {
            return false;
        };
        let mut rewards = rest
            .iter()
            .filter(|leg| leg.recipient == Recipient::ItsController)
            .peekable();
        self.slots.len() == 1
            && matches!(declaring.node.effect, Effect::Destroy { .. })
            && ctx
                .state
                .objects
                .get(id)
                .is_some_and(|object| !can_be_destroyed(object))
            && !rest.iter().any(|leg| {
                leg.recipient == Recipient::Slot
                    && leg.effect_on_target != EffectPolarity::Contextual
            })
            && rewards.clone().any(|leg| {
                leg.effect_on_target == EffectPolarity::Beneficial && leg.node.condition.is_none()
            })
            && !rewards.any(|leg| leg.effect_on_target == EffectPolarity::Harmful)
    }

    /// Whether exiling `player`'s graveyard, the instruction that declared this
    /// slot, is no harm the AI should act on: an opponent's graveyard is empty, or
    /// one on the AI's team holds a card the AI is paid for.
    fn exile_costs_nothing(&self, ctx: &PolicyContext<'_>, player: PlayerId) -> bool {
        let declaring = self.declaring_node();
        if !is_player_graveyard_exile(&self.nodes[declaring].effect) {
            return false;
        }
        let graveyard = ctx.state.graveyard_of(player);
        if players::is_opponent(ctx.state, ctx.ai_player, player) {
            return graveyard.is_empty();
        }
        self.nodes[declaring + 1..].iter().any(|node| {
            let filter_ctx =
                FilterContext::from_source_with_controller(node.source_id, node.controller);
            node.repeat_for
                .iter()
                .chain(node.effect.count_expr())
                .any(|count| {
                    count.any_ref(&mut |quantity| match quantity {
                        QuantityRef::TrackedSetSize => !graveyard.is_empty(),
                        QuantityRef::FilteredTrackedSetSize { filter, .. } => graveyard
                            .iter()
                            .any(|&id| matches_target_filter(ctx.state, id, filter, &filter_ctx)),
                        _ => false,
                    })
                })
        })
    }
}

/// Whether the instruction asks for exactly the targets the engine's ordinary
/// slot path announces for it.
fn announces_target(node: &ResolvedAbility) -> bool {
    is_player_graveyard_exile(&node.effect)
        || (node.target_choice_timing == TargetChoiceTiming::Stack
            && extract_target_filter_from_effect(&node.effect).is_some())
}

/// "Exile target player's graveyard."
pub(super) fn is_player_graveyard_exile(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::ChangeZoneAll {
            origin: Some(Zone::Graveyard),
            destination: Zone::Exile,
            target: TargetFilter::Player,
            ..
        }
    )
}

/// Whether an opponent's spell or ability on the stack targets a card in the graveyard of
/// `player`, who is on the AI's team, to do anything but exile it (Reanimate). CR 608.2b:
/// once the card is exiled, that target is illegal.
pub(super) fn opponent_wants_card_in_graveyard(ctx: &PolicyContext<'_>, player: PlayerId) -> bool {
    !players::is_opponent(ctx.state, ctx.ai_player, player)
        && ctx
            .state
            .stack
            .iter()
            .filter(|entry| players::is_opponent(ctx.state, ctx.ai_player, entry.controller))
            .filter_map(|entry| entry.ability())
            .any(|ability| {
                ctx.state
                    .graveyard_of(player)
                    .iter()
                    .any(|&card| does_more_than_exile(ability, card))
            })
}

/// Whether the instruction that targets `card` does anything but exile it. "Choose target
/// card. Exile it" targets with one instruction and exiles with the next. A later exile
/// ("if that spell would be put into a graveyard, exile it instead") changes nothing.
/// Surgical Extraction, which goes on to search the hand and library, does more.
fn does_more_than_exile(ability: &ResolvedAbility, card: ObjectId) -> bool {
    if !ability.targets.contains(&TargetRef::Object(card)) {
        return ability
            .child_links()
            .any(|(_, child)| does_more_than_exile(child, card));
    }
    let acting = if matches!(ability.effect, Effect::TargetOnly { .. }) {
        ability.sub_ability.as_deref()
    } else {
        Some(ability)
    };
    acting.is_some_and(|node| {
        !matches!(
            node.effect,
            Effect::ChangeZone {
                destination: Zone::Exile,
                ..
            }
        )
    })
}

/// What an instruction does to the player it acts on. Showing a hand and losing a
/// graveyard have no polarity in general but are a harm to that player.
fn polarity_for_player(ctx: &PolicyContext<'_>, node: &ResolvedAbility) -> EffectPolarity {
    if matches!(node.effect, Effect::RevealHand { .. }) || is_player_graveyard_exile(&node.effect) {
        return EffectPolarity::Harmful;
    }
    let impact = player_impact(
        Some(ctx.state),
        Some(node.controller),
        Some(node.source_id),
        &node.effect,
    );
    if impact > 0.0 {
        EffectPolarity::Beneficial
    } else if impact < 0.0 {
        EffectPolarity::Harmful
    } else {
        EffectPolarity::Contextual
    }
}

/// CR 613.1b: whether the AI gains control of the object that fills the slot,
/// in whichever place the chain does it. `None` when nothing steals it.
fn steal(ctx: &PolicyContext<'_>, legs: &[Leg<'_>]) -> Option<SlotReading> {
    let (steals, others): (Vec<_>, Vec<_>) = legs
        .iter()
        .enumerate()
        .filter(|(_, leg)| leg.recipient != Recipient::Elsewhere)
        .partition(|(_, leg)| matches!(leg.node.effect, Effect::GainControl { .. }));
    let &(last_steal, _) = steals.last()?;

    let ai_gains = steals.iter().all(|(_, leg)| {
        leg.node.original_controller.unwrap_or(leg.node.controller) == ctx.ai_player
    });
    // The slot of a steal that declared it exists only for the steal. A later one
    // with a condition may not happen.
    let certain = steals.iter().any(|&(index, leg)| {
        leg.recipient == Recipient::Slot && (index == 0 || leg.node.condition.is_none())
    });
    // CR 701.19a: "regenerate target creature, you gain control of it if it
    // regenerates this way" (Debt of Loyalty) steals only if the shield is used,
    // which the instruction itself does not record.
    let awaits_shield = others.iter().any(|(index, leg)| {
        *index < last_steal && matches!(leg.node.effect, Effect::Regenerate { .. })
    });
    if !ai_gains || !certain || awaits_shield {
        return Some(SlotReading::Unread);
    }

    // An allow-list: a delayed trigger (CR 603.7) such as "sacrifice it at the
    // next end step", or a clause the engine cannot read, may cost the AI the
    // object, so either makes the rider `Other`.
    let untaps = others
        .iter()
        .any(|(_, leg)| leg.recipient == Recipient::Slot && untaps_one(&leg.node.effect));
    let all_help = others
        .iter()
        .all(|(_, leg)| leg.effect_on_target == EffectPolarity::Beneficial);
    Some(SlotReading::Takes(if untaps && all_help {
        StealRider::UntapsAndHelps
    } else {
        StealRider::Other
    }))
}

/// CR 701.26b: an untap of a single permanent.
pub(crate) fn untaps_one(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::SetTapState {
            scope: EffectScope::Single,
            state: TapStateChange::Untap,
            ..
        }
    )
}

/// `Helps` or `Hurts` when every instruction that reaches the slot agrees and no
/// instruction with an unclear recipient could overturn it.
fn net_effect(legs: &[Leg<'_>]) -> SlotReading {
    let Some(declaring) = legs.first() else {
        return SlotReading::Unread;
    };
    // A card put onto the battlefield comes from another zone, where "whose is
    // it" is a different question.
    if matches!(
        declaring.node.effect,
        Effect::ChangeZone {
            destination: Zone::Battlefield,
            ..
        }
    ) {
        return SlotReading::Unread;
    }

    let mut known = legs
        .iter()
        .filter(|leg| matches!(leg.recipient, Recipient::Slot | Recipient::AllButSlot))
        .map(|leg| leg.effect_on_target)
        .filter(|polarity| *polarity != EffectPolarity::Contextual);
    let Some(polarity) = known.next() else {
        return SlotReading::Unread;
    };
    let opposite = invert(polarity);
    let contradicted = known.any(|other| other != polarity)
        || legs.iter().any(|leg| {
            leg.effect_on_target == opposite
                && match leg.recipient {
                    Recipient::Unclear => true,
                    // With no effect of its own on the target, the instruction that
                    // chose it may be there for the reward (Arcum Dagsson).
                    Recipient::ItsController => {
                        declaring.effect_on_target == EffectPolarity::Contextual
                    }
                    Recipient::Slot | Recipient::AllButSlot | Recipient::Elsewhere => false,
                }
        });
    match polarity {
        _ if contradicted => SlotReading::Unread,
        EffectPolarity::Beneficial => SlotReading::Helps,
        EffectPolarity::Harmful => SlotReading::Hurts,
        EffectPolarity::Contextual => SlotReading::Unread,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{create_config, AiConfig, AiDifficulty, Platform};
    use crate::policies::registry::{PolicyId, PolicyRegistry, PolicyVerdict};
    use engine::ai_support::{
        build_decision_context_for_semantic_owner, ActionMetadata, CandidateAction, TacticalClass,
    };
    use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
    use engine::types::counter::CounterType;
    use engine::types::format::FormatConfig;
    use engine::types::game_state::{CastPaymentMode, GameState};
    use engine::types::identifiers::ObjectId;
    use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
    use engine::types::phase::Phase;

    const P2: PlayerId = PlayerId(2);
    const P3: PlayerId = PlayerId(3);

    // Oracle text verbatim from MTGJSON.
    const PATH_TO_EXILE: &str = "Exile target creature. Its controller may search their library for a basic land card, put that card onto the battlefield tapped, then shuffle.";
    const ARCUM_DAGSSON: &str = "{T}: Target artifact creature's controller sacrifices it. That player may search their library for a noncreature artifact card, put it onto the battlefield, then shuffle.";
    const DEATH_BY_DRAGONS: &str =
        "Each player other than target player creates a 5/5 red Dragon creature token with flying.";
    const GITAXIAN_PROBE: &str = "({U/P} can be paid with either {U} or 2 life.)\nLook at target player's hand.\nDraw a card.";
    const LEYLINE_OF_SANCTITY: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nYou have hexproof. (You can't be the target of spells or abilities your opponents control.)";
    const SIGN_IN_BLOOD: &str = "Target player draws two cards and loses 2 life.";
    const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";
    const THREATEN: &str = "Untap target creature and gain control of it until end of turn. That creature gains haste until end of turn. (It can attack and {T} this turn.)";
    const EVILS_THRALL: &str = "Gain control of target creature until end of turn. If you control a Villain with greater mana value than that creature, gain control of that creature until the end of your next turn instead. Untap that creature. It gains haste until end of turn.";
    const COERCIVE_RECRUITER: &str = "Whenever this creature or another Pirate you control enters, gain control of target creature until end of turn. Untap that creature. Until end of turn, it gains haste and becomes a Pirate in addition to its other types.";
    const GHOST_QUARTER: &str = "{T}: Add {C}.\n{T}, Sacrifice this land: Destroy target land. Its controller may search their library for a basic land card, put it onto the battlefield, then shuffle.";
    const SLAVE_OF_BOLAS: &str = "Gain control of target creature. Untap that creature. It gains haste until end of turn. Sacrifice it at the beginning of the next end step.";
    const MOMOS_HEIST: &str = "Gain control of target artifact. Untap it. It gains haste. At the beginning of the next end step, sacrifice it.";
    const ANGRATH: &str = "[+1]: Each opponent discards a card and loses 2 life.\n[−3]: Gain control of target creature until end of turn. Untap it. It gains haste until end of turn. Sacrifice it at the beginning of the next end step if it has mana value 3 or less.\n[−8]: Each opponent loses life equal to the number of cards in their graveyard.";
    const TRAUMATIC_PRANK: &str = "Gain control of target creature until end of turn. Untap that creature. It perpetually gains haste, \"This creature can't block,\" and \"At the beginning of your upkeep, this creature deals 1 damage to you.\"";
    const JETS_BRAINWASHING: &str = "Kicker {3} (You may pay an additional {3} as you cast this spell.)\nTarget creature can't block this turn. If this spell was kicked, gain control of that creature until end of turn, untap it, and it gains haste until end of turn.\nCreate a Clue token. (It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")";
    const CONFISCATION_COUP: &str = "Choose target artifact or creature. You get {E}{E}{E}{E} (four energy counters), then you may pay an amount of {E} equal to that permanent's mana value. If you do, gain control of it.";
    const DEBT_OF_LOYALTY: &str =
        "Regenerate target creature. You gain control of that creature if it regenerates this way.";
    const CROWN_OF_EMPIRES: &str = "{3}, {T}: Tap target creature. Gain control of that creature instead if you control artifacts named Scepter of Empires and Throne of Empires.";
    const REPTILIAN_RECRUITER: &str = "Trample\nWhen this creature enters, choose target creature. If that creature's power is 2 or less or if you control another Lizard, gain control of that creature until end of turn, untap it, and it gains haste until end of turn.";
    const STOLEN_UNIFORM: &str = "Choose target creature you control and target Equipment. Gain control of that Equipment until end of turn. Attach it to the chosen creature. When you lose control of that Equipment this turn, if it's attached to a creature you control, unattach it.";
    const ZEALOUS_CONSCRIPTS: &str = "Haste\nWhen this creature enters, gain control of target permanent until end of turn. Untap that permanent. It gains haste until end of turn.";
    const KIKI_JIKI: &str = "Haste\n{T}: Create a token that's a copy of target nonlegendary creature you control, except it has haste. Sacrifice it at the beginning of the next end step.";
    const AGENT_OF_TREACHERY: &str = "When this creature enters, gain control of target permanent.\nAt the beginning of your end step, if you control three or more permanents you don't own, draw three cards.";
    const TORMODS_CRYPT: &str = "{T}, Sacrifice this artifact: Exile target player's graveyard.";
    const STONE_OF_ERECH: &str = "If a creature an opponent controls would die, exile it instead.\n{2}, {T}, Sacrifice Stone of Erech: Exile target player's graveyard. Draw a card.";
    const MALANTHROPE: &str = "Flying\nScavenge the Dead — When this creature enters, exile target player's graveyard. Put a +1/+1 counter on this creature for each creature card exiled this way.";
    const SINS_OF_THE_FATHER: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI — Each opponent sacrifices a nontoken creature of their choice.\nII — For each opponent, you create a 2/1 red Klingon Warrior creature token with haste.\nIII — Exile target player's graveyard. Each opponent loses life equal to the number of creature cards exiled this way.";
    const TITANIAS_COMMAND: &str = "Choose two —\n• Exile target player's graveyard. You gain 1 life for each card exiled this way.\n• Search your library for up to two land cards, put them onto the battlefield tapped, then shuffle.\n• Create two 2/2 green Bear creature tokens.\n• Put two +1/+1 counters on each creature you control.";
    const CONSUME_STRENGTH: &str = "Target creature gets +2/+2 until end of turn. Another target creature gets -2/-2 until end of turn.";
    const MALAMET_BATTLE_GLYPH: &str = "Choose target creature you control and target creature you don't control. If the creature you control entered this turn, put a +1/+1 counter on it. Then those creatures fight each other.";
    const BANISHING_STROKE: &str = "Put target artifact, creature, or enchantment on the bottom of its owner's library.\nMiracle {W} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)";
    const PLAN_FOR_ALL_OUTCOMES: &str = "When this enchantment enters, the owner of up to one other target nonland permanent puts it on their choice of the top or bottom of their library.\nWhenever you cast your first noncreature spell each turn, empower Jace 1. (Put a loyalty counter on a Jace token you control. If you don't control one, first create a blue Jace planeswalker token with \"[−1]: Surveil 1\" and \"[−3]: Draw a card.\")";
    const POLITICAL_TRICKERY: &str = "Exchange control of target land you control and target land an opponent controls. (This effect lasts indefinitely.)";
    const MINDSLAVER: &str = "{4}, {T}, Sacrifice Mindslaver: You control target player during that player's next turn. (You see all cards that player could see and make all decisions for them.)";
    const BEAST_WITHIN: &str =
        "Destroy target permanent. Its controller creates a 3/3 green Beast creature token.";
    const DARKSTEEL_CITADEL: &str = "Indestructible\n{T}: Add {C}.";
    const CLEANSING_WILDFIRE: &str = "Destroy target land. Its controller may search their library for a basic land card, put it onto the battlefield tapped, then shuffle.\nDraw a card.";
    const SAW_IN_HALF: &str = "Destroy target creature. If that creature dies this way, its controller creates two tokens that are copies of that creature, except their power is half that creature's power and their toughness is half that creature's toughness. Round up each time.";
    const SWORDS_TO_PLOWSHARES: &str =
        "Exile target creature. Its controller gains life equal to its power.";
    const SHOCK: &str = "Shock deals 2 damage to any target.";
    const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";

    const TAKES_AND_UNTAPS: SlotReading = SlotReading::Takes(StealRider::UntapsAndHelps);
    const TAKES_WITH_A_CATCH: SlotReading = SlotReading::Takes(StealRider::Other);

    fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
        ManaCost::Cost {
            generic,
            shards: shards.to_vec(),
        }
    }

    /// P0's main phase with three mana of each colour floating and cards to draw.
    fn board_in(format: FormatConfig, players: u8) -> GameScenario {
        let mut sc = GameScenario::new_with_format(format, players, 42);
        sc.at_phase(Phase::PreCombatMain);
        for seat in 0..players {
            sc.with_library_top(PlayerId(seat), &["Card A", "Card B", "Card C"]);
        }
        let pool = [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ]
        .into_iter()
        .flat_map(|color| {
            std::iter::repeat_with(move || ManaUnit::new(color, ObjectId(0), false, vec![])).take(3)
        })
        .collect();
        sc.with_mana_pool(P0, pool);
        sc
    }

    fn board(players: u8) -> GameScenario {
        board_in(FormatConfig::standard(), players)
    }

    fn instant(sc: &mut GameScenario, name: &str, text: &str, mana_cost: ManaCost) -> ObjectId {
        sc.add_spell_to_hand_from_oracle(P0, name, true, text)
            .with_mana_cost(mana_cost)
            .id()
    }

    fn sorcery(sc: &mut GameScenario, name: &str, text: &str, mana_cost: ManaCost) -> ObjectId {
        sc.add_spell_to_hand_from_oracle(P0, name, false, text)
            .with_mana_cost(mana_cost)
            .id()
    }

    fn citadel(sc: &mut GameScenario, player: PlayerId) -> ObjectId {
        sc.add_land_from_oracle(player, "Darksteel Citadel", DARKSTEEL_CITADEL)
            .as_artifact_land()
            .id()
    }

    fn announce(runner: &mut GameRunner, card: ObjectId) {
        let card_id = runner.state().objects[&card].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: card,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the cast announces");
    }

    fn activate(sc: GameScenario, source: ObjectId, ability_index: usize) -> GameState {
        let mut runner = sc.build();
        runner
            .act(GameAction::ActivateAbility {
                source_id: source,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the activation announces");
        to_target_prompt(runner)
    }

    fn cast(sc: GameScenario, card: ObjectId) -> GameState {
        cast_with(sc, card, |_| {})
    }

    /// Casts `card` after `setup` and passes priority until P0 is asked for a target.
    fn cast_with(
        sc: GameScenario,
        card: ObjectId,
        setup: impl FnOnce(&mut GameState),
    ) -> GameState {
        let mut runner = sc.build();
        setup(runner.state_mut());
        announce(&mut runner, card);
        to_target_prompt(runner)
    }

    fn tap(id: ObjectId) -> impl FnOnce(&mut GameState) {
        move |state| state.objects.get_mut(&id).unwrap().tapped = true
    }

    fn to_target_prompt(mut runner: GameRunner) -> GameState {
        for _ in 0..12 {
            let action = match &runner.state().waiting_for {
                WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                    return runner.state().clone()
                }
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                // Kicker: declined.
                WaitingFor::OptionalCostChoice { .. } => {
                    GameAction::DecideOptionalCost { index: 1 }
                }
                prompt => panic!("unexpected prompt {prompt:?}"),
            };
            runner.act(action).expect("play on to the prompt");
        }
        panic!("no target prompt: {:?}", runner.state().waiting_for);
    }

    fn object(id: ObjectId) -> TargetRef {
        TargetRef::Object(id)
    }

    fn player(id: PlayerId) -> TargetRef {
        TargetRef::Player(id)
    }

    /// Runs `read` on the context the search builds for an offered target.
    fn with_ctx<T>(
        state: &GameState,
        config: &AiConfig,
        target: &TargetRef,
        read: impl FnOnce(&PolicyContext<'_>) -> T,
    ) -> T {
        let decision = build_decision_context_for_semantic_owner(state, P0);
        let action = GameAction::ChooseTarget {
            target: Some(target.clone()),
        };
        let candidate = decision
            .candidates
            .iter()
            .find(|candidate| candidate.action == action)
            .unwrap_or_else(|| panic!("the engine does not offer {target:?}"));
        read(&PolicyContext {
            state,
            decision: &decision,
            candidate,
            ai_player: P0,
            config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        })
    }

    fn reading(state: &GameState, target: &TargetRef) -> SlotReading {
        with_ctx(state, &AiConfig::default(), target, |ctx| {
            slot_reading(ctx, 0, target)
        })
    }

    /// The registry's score from `policy` for an offered target, `None` for a
    /// Reject. A Reject, or the lack of one, must be the same at every difficulty.
    fn policy_score(state: &GameState, target: &TargetRef, policy: PolicyId) -> Option<f64> {
        let scores = [
            AiDifficulty::VeryEasy,
            AiDifficulty::Easy,
            AiDifficulty::Medium,
            AiDifficulty::Hard,
            AiDifficulty::VeryHard,
            AiDifficulty::CEDH,
        ]
        .map(|difficulty| {
            let config = create_config(difficulty, Platform::Native);
            with_ctx(state, &config, target, |ctx| {
                let verdicts = PolicyRegistry::default().verdicts(ctx);
                match verdicts.into_iter().find(|(id, _)| *id == policy) {
                    Some((_, PolicyVerdict::Score { delta, .. })) => Some(delta),
                    Some((_, PolicyVerdict::Reject { .. })) => None,
                    None => panic!("{policy:?} does not judge {target:?}"),
                }
            })
        });
        assert!(
            scores
                .iter()
                .all(|score| score.is_some() == scores[0].is_some()),
            "{target:?}: {scores:?}"
        );
        scores[0]
    }

    /// AntiSelfHarm's score for an offered target, `None` when it Rejects.
    fn score(state: &GameState, target: &TargetRef) -> Option<f64> {
        policy_score(state, target, PolicyId::AntiSelfHarm)
    }

    #[track_caller]
    fn assert_helped(score: Option<f64>) {
        assert!(score.is_some_and(|score| score > 0.0), "{score:?}");
    }

    #[track_caller]
    fn assert_charged(score: Option<f64>) {
        assert!(score.is_some_and(|score| score < 0.0), "{score:?}");
    }

    #[track_caller]
    fn assert_rejected(score: Option<f64>) {
        assert_eq!(score, None);
    }

    // --- T1: rewards for the target's controller ---

    #[test]
    fn path_to_exile_charges_for_the_ais_own_creature() {
        let mut sc = board(2);
        let own = sc.add_creature(P0, "Colossal Dreadmaw", 6, 6).id();
        let opposing = sc.add_creature(P1, "Rumbling Baloth", 4, 4).id();
        let path = instant(
            &mut sc,
            "Path to Exile",
            PATH_TO_EXILE,
            cost(0, &[ManaCostShard::White]),
        );
        let state = cast(sc, path);
        assert_charged(score(&state, &object(own)));
        assert_helped(score(&state, &object(opposing)));
        assert_eq!(reading(&state, &object(own)), SlotReading::Hurts);
    }

    #[test]
    fn ghost_quarter_charges_for_the_ais_own_land() {
        let mut sc = board(2);
        let own = sc.add_basic_land(P0, ManaColor::Green);
        let opposing = sc.add_basic_land(P1, ManaColor::Red);
        let quarter = sc
            .add_land_from_oracle(P0, "Ghost Quarter", GHOST_QUARTER)
            .id();
        let state = activate(sc, quarter, 1);
        assert_charged(score(&state, &object(own)));
        assert_helped(score(&state, &object(opposing)));
    }

    /// With nothing opposing to exile, trading a small creature for a land stays open.
    #[test]
    fn path_to_exile_is_not_refused_on_an_all_own_board() {
        let mut sc = board(2);
        let small = sc.add_creature(P0, "Llanowar Elves", 1, 1).id();
        sc.add_creature(P0, "Grizzly Bears", 2, 2);
        let path = instant(
            &mut sc,
            "Path to Exile",
            PATH_TO_EXILE,
            cost(0, &[ManaCostShard::White]),
        );
        let state = cast(sc, path);
        assert!(score(&state, &object(small)).is_some());
    }

    /// Arcum Dagsson's reward for the target's controller is the point of the card.
    #[test]
    fn arcum_dagsson_is_left_to_the_general_reading() {
        let mut sc = board(2);
        let own = sc
            .add_creature(P0, "Ornithopter", 0, 2)
            .as_artifact_creature()
            .id();
        sc.add_creature(P1, "Memnite", 1, 1).as_artifact_creature();
        let arcum = sc
            .add_creature_from_oracle(P0, "Arcum Dagsson", 2, 2, ARCUM_DAGSSON)
            .id();
        let state = activate(sc, arcum, 0);
        assert_eq!(reading(&state, &object(own)), SlotReading::Unread);
    }

    // --- T2 and T3: player slots ---

    #[test]
    fn death_by_dragons_rejects_the_caster() {
        let mut sc = board(3);
        let dragons = sorcery(
            &mut sc,
            "Death by Dragons",
            DEATH_BY_DRAGONS,
            cost(4, &[ManaCostShard::Red, ManaCostShard::Red]),
        );
        let mut state = cast(sc, dragons);
        assert_rejected(score(&state, &player(P0)));
        assert_helped(score(&state, &player(P1)));
        assert_helped(score(&state, &player(P2)));

        // "Each opponent other than target player" leaves the caster out anyway.
        let WaitingFor::TargetSelection { pending_cast, .. } = &mut state.waiting_for else {
            panic!("target prompt");
        };
        let token = pending_cast.ability.sub_ability.as_mut().unwrap();
        let Some(PlayerFilter::AllExcept { relation, .. }) = &mut token.player_scope else {
            panic!("{:?}", token.player_scope);
        };
        *relation = PlayerRelation::Opponent;
        assert_eq!(reading(&state, &player(P0)), SlotReading::Unread);
    }

    #[test]
    fn gitaxian_probe_rejects_the_ais_own_hand() {
        let mut sc = board(2);
        let probe = sorcery(
            &mut sc,
            "Gitaxian Probe",
            GITAXIAN_PROBE,
            cost(0, &[ManaCostShard::Blue]),
        );
        let state = cast(sc, probe);
        assert_rejected(score(&state, &player(P0)));
        assert_helped(score(&state, &player(P1)));
    }

    /// With every opponent hexproof the Probe is still a card to draw.
    #[test]
    fn gitaxian_probe_can_look_at_its_own_team_when_no_opponent_is_legal() {
        let mut sc = board_in(FormatConfig::two_headed_giant(), 4);
        for opponent in [P2, P3] {
            sc.add_enchantment_from_oracle(opponent, "Leyline of Sanctity", LEYLINE_OF_SANCTITY);
        }
        let probe = sorcery(
            &mut sc,
            "Gitaxian Probe",
            GITAXIAN_PROBE,
            cost(0, &[ManaCostShard::Blue]),
        );
        let state = cast(sc, probe);
        assert_eq!(
            engine::ai_support::current_target_selection_targets(&state),
            Some([player(P0), player(P1)].as_slice())
        );
        assert!(score(&state, &player(P0)).is_some());
    }

    /// Two cards for two life: the halves disagree, so the general reading weighs them.
    #[test]
    fn sign_in_blood_is_left_to_the_general_reading() {
        let mut sc = board(2);
        let sign = sorcery(
            &mut sc,
            "Sign in Blood",
            SIGN_IN_BLOOD,
            cost(0, &[ManaCostShard::Black, ManaCostShard::Black]),
        );
        let state = cast(sc, sign);
        assert_eq!(reading(&state, &player(P0)), SlotReading::Unread);
    }

    // --- T4 and T5: steals ---

    #[test]
    fn steals_are_read_wherever_the_card_prints_them() {
        for (name, text, expected) in [
            ("Act of Treason", ACT_OF_TREASON, TAKES_AND_UNTAPS),
            ("Threaten", THREATEN, TAKES_AND_UNTAPS),
            ("Evil's Thrall", EVILS_THRALL, TAKES_AND_UNTAPS),
            ("Slave of Bolas", SLAVE_OF_BOLAS, TAKES_WITH_A_CATCH),
            ("Momo's Heist", MOMOS_HEIST, TAKES_WITH_A_CATCH),
            ("Traumatic Prank", TRAUMATIC_PRANK, TAKES_WITH_A_CATCH),
            // The steal depends on something the slot cannot show.
            ("Jet's Brainwashing", JETS_BRAINWASHING, SlotReading::Unread),
            ("Confiscation Coup", CONFISCATION_COUP, SlotReading::Unread),
            ("Debt of Loyalty", DEBT_OF_LOYALTY, SlotReading::Unread),
        ] {
            let mut sc = board(2);
            sc.add_creature(P0, "Ornithopter", 0, 2)
                .as_artifact_creature();
            let opposing = sc
                .add_creature(P1, "Memnite", 1, 1)
                .as_artifact_creature()
                .id();
            let spell = sorcery(&mut sc, name, text, cost(2, &[ManaCostShard::Red]));
            let state = cast(sc, spell);
            assert_eq!(reading(&state, &object(opposing)), expected, "{name}");
        }
    }

    #[test]
    fn steals_from_abilities_are_read_the_same_way() {
        let opposing_pair = |sc: &mut GameScenario| {
            sc.add_creature(P0, "Grizzly Bears", 2, 2);
            sc.add_creature(P1, "Rumbling Baloth", 4, 4).id()
        };

        let mut sc = board(2);
        let opposing = opposing_pair(&mut sc);
        let angrath = sc
            .add_planeswalker_from_oracle(P0, "Angrath, the Flame-Chained", "Angrath", 4, ANGRATH)
            .id();
        let state = activate(sc, angrath, 1);
        assert_eq!(reading(&state, &object(opposing)), TAKES_WITH_A_CATCH);

        let mut sc = board(2);
        let opposing = opposing_pair(&mut sc);
        let crown = sc
            .add_artifact_from_oracle(P0, "Crown of Empires", CROWN_OF_EMPIRES)
            .id();
        let state = activate(sc, crown, 0);
        assert_eq!(reading(&state, &object(opposing)), SlotReading::Unread);

        let mut sc = board(2);
        let opposing = opposing_pair(&mut sc);
        let recruiter = sc
            .add_creature_to_hand_from_oracle(P0, "Reptilian Recruiter", 4, 2, REPTILIAN_RECRUITER)
            .with_mana_cost(cost(3, &[ManaCostShard::Red, ManaCostShard::Red]))
            .id();
        let state = cast(sc, recruiter);
        assert_eq!(reading(&state, &object(opposing)), SlotReading::Unread);
    }

    /// The steal names its slot by index, so the creature slot is not read as stolen.
    #[test]
    fn stolen_uniform_takes_the_equipment_slot_only() {
        let mut sc = board(2);
        let own = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
        sc.add_creature(P0, "Llanowar Elves", 1, 1);
        for (equipment, text) in [
            ("Bonesplitter", "Equipped creature gets +2/+0.\nEquip {1}"),
            ("Leonin Scimitar", "Equipped creature gets +1/+1.\nEquip {1} ({1}: Attach to target creature you control. Equip only as a sorcery.)"),
        ] {
            sc.add_artifact_from_oracle(P1, equipment, text)
                .with_subtypes(vec!["Equipment"]);
        }
        let uniform = instant(
            &mut sc,
            "Stolen Uniform",
            STOLEN_UNIFORM,
            cost(0, &[ManaCostShard::Blue]),
        );
        let state = cast(sc, uniform);
        assert_eq!(reading(&state, &object(own)), SlotReading::Unread);

        let mut runner = GameRunner::from_state(state);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(object(own)),
            })
            .unwrap();
        let state = to_target_prompt(runner);
        let equipment = slot_two_target(&state);
        assert_eq!(reading(&state, &equipment), TAKES_WITH_A_CATCH);
        assert_helped(score(&state, &equipment));
    }

    fn slot_two_target(state: &GameState) -> TargetRef {
        engine::ai_support::current_target_selection_targets(state).unwrap()[0].clone()
    }

    /// T4b. A tapped 6/6 is worth untapping with Act of Treason, for a small bonus,
    /// but not with Slave of Bolas, which has it sacrificed at end of turn.
    #[test]
    fn an_own_tapped_creature_is_stolen_only_when_it_comes_back() {
        for (name, text, mana_cost, comes_back) in [
            (
                "Act of Treason",
                ACT_OF_TREASON,
                cost(2, &[ManaCostShard::Red]),
                true,
            ),
            (
                "Slave of Bolas",
                SLAVE_OF_BOLAS,
                cost(3, &[ManaCostShard::BlueRed, ManaCostShard::Black]),
                false,
            ),
        ] {
            let mut sc = board(2);
            let own = sc.add_creature(P0, "Colossal Dreadmaw", 6, 6).id();
            let opposing = sc.add_creature(P1, "Llanowar Elves", 1, 1).id();
            let spell = sorcery(&mut sc, name, text, mana_cost);
            let state = cast_with(sc, spell, tap(own));
            let own_score = score(&state, &object(own));
            let opposing_score = score(&state, &object(opposing));
            assert_helped(opposing_score);
            if comes_back {
                assert_helped(own_score);
                assert!(own_score.unwrap() <= 1.9, "{own_score:?}");
                assert!(own_score < opposing_score);
            } else {
                assert_charged(own_score);
            }
        }
    }

    /// T4. The search hides the wrong price of these at base, so the verdict is checked.
    #[test]
    fn steal_triggers_price_the_opposing_creature_above_an_own_one() {
        for (name, text) in [
            ("Zealous Conscripts", ZEALOUS_CONSCRIPTS),
            ("Coercive Recruiter", COERCIVE_RECRUITER),
        ] {
            let mut sc = board(2);
            let own = sc.add_creature(P0, "Colossal Dreadmaw", 6, 6).id();
            let opposing = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
            let creature = sc
                .add_creature_to_hand_from_oracle(P0, name, 3, 3, text)
                .with_mana_cost(cost(4, &[ManaCostShard::Red]))
                .id();
            let state = cast(sc, creature);
            assert_helped(score(&state, &object(opposing)));
            assert!(
                score(&state, &object(own)).is_none_or(|own| own < 0.0),
                "{name}"
            );
        }
    }

    /// T5. Untapping an own creature with a tap ability is a real play.
    #[test]
    fn zealous_conscripts_may_untap_the_ais_own_kiki_jiki() {
        let mut sc = board(2);
        let kiki = sc
            .add_creature_from_oracle(P0, "Kiki-Jiki, Mirror Breaker", 2, 2, KIKI_JIKI)
            .as_legendary()
            .id();
        sc.add_creature(P1, "Grizzly Bears", 2, 2);
        let conscripts = sc
            .add_creature_to_hand_from_oracle(P0, "Zealous Conscripts", 3, 3, ZEALOUS_CONSCRIPTS)
            .with_mana_cost(cost(4, &[ManaCostShard::Red]))
            .id();
        let state = cast_with(sc, conscripts, tap(kiki));
        assert!(score(&state, &object(kiki)).is_some());
    }

    /// T5. A teammate's creature is no prize, and a steal for another seat is not the AI's.
    #[test]
    fn a_steal_is_for_the_ai_and_from_an_opponent() {
        let mut sc = board_in(FormatConfig::two_headed_giant(), 4);
        let teammates = sc.add_creature(P1, "Rumbling Baloth", 4, 4).id();
        let opposing = sc.add_creature(P2, "Grizzly Bears", 2, 2).id();
        let treason = sorcery(
            &mut sc,
            "Act of Treason",
            ACT_OF_TREASON,
            cost(2, &[ManaCostShard::Red]),
        );
        let mut state = cast_with(sc, treason, tap(teammates));
        assert_charged(score(&state, &object(teammates)));
        assert_helped(score(&state, &object(opposing)));

        let WaitingFor::TargetSelection { pending_cast, .. } = &mut state.waiting_for else {
            panic!("target prompt");
        };
        pending_cast.ability.original_controller = Some(P2);
        assert_eq!(reading(&state, &object(opposing)), SlotReading::Unread);
    }

    /// T4 guard. A steal without a rider keeps the price of the permanent it takes.
    #[test]
    fn agent_of_treachery_prices_each_permanent_by_its_worth() {
        let mut sc = board(2);
        let trinket = sc
            .add_creature(P1, "Tormod's Crypt", 0, 0)
            .as_artifact()
            .id();
        let land = sc.add_basic_land(P1, ManaColor::Red);
        let walker = sc
            .add_creature(P1, "Karn Liberated", 0, 0)
            .as_planeswalker_with_loyalty("Karn", 6)
            .with_mana_cost(cost(7, &[]))
            .id();
        let agent = sc
            .add_creature_to_hand_from_oracle(P0, "Agent of Treachery", 2, 3, AGENT_OF_TREACHERY)
            .with_mana_cost(cost(5, &[ManaCostShard::Blue, ManaCostShard::Blue]))
            .id();
        let state = cast(sc, agent);
        assert_eq!(score(&state, &object(walker)), Some(2.0 + 7.0 + 2.0));
        assert_eq!(score(&state, &object(trinket)), Some(2.0));
        assert_eq!(score(&state, &object(land)), Some(5.0));
    }

    // --- T8: exiling a graveyard ---

    fn fill_graveyard(sc: &mut GameScenario, seat: PlayerId, creatures: usize) {
        for _ in 0..creatures {
            sc.add_creature_to_graveyard(seat, "Grizzly Bears", 2, 2);
        }
    }

    #[test]
    fn tormods_crypt_never_exiles_the_ais_own_graveyard() {
        for own_creatures in [0, 3] {
            let mut sc = board(2);
            fill_graveyard(&mut sc, P0, own_creatures);
            let crypt = sc
                .add_artifact_from_oracle(P0, "Tormod's Crypt", TORMODS_CRYPT)
                .id();
            let state = activate(sc, crypt, 0);
            assert_rejected(score(&state, &player(P0)));
            assert_eq!(score(&state, &player(P1)), Some(0.0));
        }
    }

    #[test]
    fn stone_of_erechs_draw_does_not_make_the_exile_a_gift() {
        for opposing_creatures in [0, 3] {
            let mut sc = board(2);
            fill_graveyard(&mut sc, P0, 3);
            fill_graveyard(&mut sc, P1, opposing_creatures);
            let stone = sc
                .add_artifact_from_oracle(P0, "Stone of Erech", STONE_OF_ERECH)
                .id();
            let state = activate(sc, stone, 0);
            assert_rejected(score(&state, &player(P0)));
            let opposing = score(&state, &player(P1));
            if opposing_creatures == 0 {
                assert_eq!(opposing, Some(0.0));
            } else {
                assert_helped(opposing);
            }
        }
    }

    fn malanthrope_prompt(fill: impl FnOnce(&mut GameScenario)) -> GameState {
        let mut sc = board(2);
        fill(&mut sc);
        let malanthrope = sc
            .add_creature_to_hand_from_oracle(P0, "Malanthrope", 2, 2, MALANTHROPE)
            .with_mana_cost(cost(1, &[ManaCostShard::Green, ManaCostShard::Blue]))
            .id();
        cast(sc, malanthrope)
    }

    /// Exiling six of its own creature cards for six counters is a real play.
    #[test]
    fn malanthrope_may_eat_the_ais_own_graveyard_for_counters() {
        let state = malanthrope_prompt(|sc| fill_graveyard(sc, P0, 6));
        assert_eq!(score(&state, &player(P0)), Some(0.0));
        assert_eq!(score(&state, &player(P1)), Some(0.0));

        let state = malanthrope_prompt(|sc| {
            fill_graveyard(sc, P0, 1);
            fill_graveyard(sc, P1, 1);
        });
        assert_eq!(score(&state, &player(P0)), Some(0.0));
        assert_helped(score(&state, &player(P1)));
    }

    /// Without a creature card to count, exiling its own graveyard buys nothing.
    #[test]
    fn malanthrope_spares_an_own_graveyard_without_creature_cards() {
        let state = malanthrope_prompt(|sc| {
            sc.with_graveyard(P0, &["Card D", "Card E"]);
        });
        assert_rejected(score(&state, &player(P0)));
        assert_eq!(score(&state, &player(P1)), Some(0.0));
    }

    fn sins_of_the_father_chapter_three(fill: impl FnOnce(&mut GameScenario)) -> GameState {
        let mut sc = board(2);
        sc.at_phase(Phase::Draw);
        fill(&mut sc);
        let saga = sc
            .add_enchantment_from_oracle(P0, "Sins of the Father", "")
            .with_subtypes(vec!["Saga"])
            .from_oracle_text(SINS_OF_THE_FATHER)
            .id();
        sc.with_counter(saga, CounterType::Lore, 2);
        to_target_prompt(sc.build())
    }

    #[test]
    fn sins_of_the_father_spares_an_own_graveyard_without_creature_cards() {
        let state = sins_of_the_father_chapter_three(|sc| {
            sc.with_graveyard(P0, &["Card D", "Card E"]);
        });
        assert_rejected(score(&state, &player(P0)));

        let state = sins_of_the_father_chapter_three(|sc| fill_graveyard(sc, P0, 6));
        assert_eq!(score(&state, &player(P0)), Some(0.0));
    }

    fn titanias_command(modes: &[usize]) -> GameState {
        let mut sc = board(2);
        fill_graveyard(&mut sc, P0, 3);
        fill_graveyard(&mut sc, P1, 3);
        let command = sorcery(
            &mut sc,
            "Titania's Command",
            TITANIAS_COMMAND,
            cost(4, &[ManaCostShard::Green, ManaCostShard::Green]),
        );
        let mut runner = sc.build();
        announce(&mut runner, command);
        runner
            .act(GameAction::SelectModes {
                indices: modes.to_vec(),
            })
            .expect("choose the modes");
        to_target_prompt(runner)
    }

    /// The second mode is read only when its recipient is clear.
    #[test]
    fn titanias_command_is_read_by_its_chosen_modes() {
        let with_bears = titanias_command(&[0, 2]);
        assert_eq!(reading(&with_bears, &player(P0)), SlotReading::NoOp);
        assert_eq!(reading(&with_bears, &player(P1)), SlotReading::Hurts);
        for other_mode in [1, 3] {
            let state = titanias_command(&[0, other_mode]);
            for seat in [P0, P1] {
                assert_eq!(reading(&state, &player(seat)), SlotReading::Unread);
            }
        }
    }

    mod counter_doubling {
        use super::*;
        use crate::policies::context::{PolicySweep, SearchDepth};
        use engine::game::combat::AttackTarget;
        use engine::types::keywords::KeywordKind;
        use SlotReading::{Helps, Hurts, NoOp, Unread};

        use crate::config::create_config_for_players;
        use engine::game::engine::apply;
        use rand::{rngs::SmallRng, SeedableRng};

        const EMPTY: &str = "anti_self_harm_target_does_nothing";
        const HARMS_OWN: &str = "anti_self_harm_doubling_harms_own_permanent";
        const HELPS_OPPONENT: &str = "anti_self_harm_doubling_helps_opponent";

        fn outcome(state: &GameState, id: ObjectId) -> Result<f64, &'static str> {
            match target_verdict(state, id) {
                PolicyVerdict::Score { delta, .. } => Ok(delta),
                PolicyVerdict::Reject { reason } => Err(reason.kind),
            }
        }

        fn assert_adverse(state: &GameState, id: ObjectId) {
            let result = outcome(state, id);
            assert!(
                result.is_ok_and(|delta| delta.is_finite() && delta < 0.0),
                "{result:?}"
            );
        }

        fn assert_only_decline(state: &GameState) {
            let values = scores(state);
            assert!(values.len() > 1);
            for (action, score) in values {
                assert_eq!(
                    score.is_finite(),
                    matches!(action, GameAction::ChooseTarget { target: None }),
                    "{action:?}: {score}"
                );
            }
        }

        fn assert_no_doubling_reject(state: &GameState) {
            let decision = build_decision_context_for_semantic_owner(state, P0);
            for candidate in decision.candidates {
                if let GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(id)),
                } = candidate.action
                {
                    assert!(!matches!(
                        outcome(state, id),
                        Err(EMPTY | HARMS_OWN | HELPS_OPPONENT)
                    ));
                }
            }
        }

        #[track_caller]
        fn prompt(state: &GameState, kind: &str, count: usize, index: usize, optional: bool) {
            assert_eq!(state.waiting_for.variant_name(), kind);
            let (slots, selection) = match &state.waiting_for {
                WaitingFor::TargetSelection {
                    player: P0,
                    target_slots,
                    selection,
                    ..
                }
                | WaitingFor::TriggerTargetSelection {
                    player: P0,
                    target_slots,
                    selection,
                    ..
                } => (target_slots, selection),
                _ => panic!("expected P0 to choose targets"),
            };
            assert_eq!(slots.len(), count);
            assert_eq!(selection.current_slot, index);
            assert_eq!(slots[index].optional, optional);
            let decision = build_decision_context_for_semantic_owner(state, P0);
            assert_eq!(
                decision
                    .candidates
                    .iter()
                    .any(|c| matches!(c.action, GameAction::ChooseTarget { target: None })),
                optional
            );
        }

        fn choose(state: GameState, id: ObjectId) -> GameState {
            let mut runner = GameRunner::from_state(state);
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(object(id)),
                })
                .unwrap();
            to_target_prompt(runner)
        }

        fn target_verdict(state: &GameState, id: ObjectId) -> PolicyVerdict {
            with_ctx(state, &AiConfig::default(), &object(id), |ctx| {
                PolicyRegistry::default()
                    .verdicts(ctx)
                    .into_iter()
                    .find(|(id, _)| *id == PolicyId::AntiSelfHarm)
                    .unwrap()
                    .1
            })
        }

        /// Score every offered choice in one sweep, including declining.
        fn scores(state: &GameState) -> Vec<(GameAction, f64)> {
            let decision = build_decision_context_for_semantic_owner(state, P0);
            let mut sweep = PolicySweep::new(state, &decision);
            let registry = PolicyRegistry::default();
            let config = AiConfig::default();
            let context = crate::context::AiContext::empty(&config.weights);
            decision
                .candidates
                .iter()
                .map(|candidate| {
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
                    (
                        candidate.action.clone(),
                        registry.fold_scores(&ctx, None, &mut sweep).rest,
                    )
                })
                .collect()
        }

        fn first(state: &GameState, expected: Option<ObjectId>) -> bool {
            let values = scores(state);
            let choice = GameAction::ChooseTarget {
                target: expected.map(object),
            };
            let best = values
                .iter()
                .find(|(action, _)| *action == choice)
                .unwrap()
                .1;
            values
                .iter()
                .all(|(action, value)| *action == choice || *value < best)
        }

        fn forest(sc: &mut GameScenario, player: PlayerId) -> ObjectId {
            sc.add_land_from_oracle(player, "Forest", "({T}: Add {G}.)")
                .id()
        }

        fn artifact(
            sc: &mut GameScenario,
            name: &str,
            text: &str,
            kind: &str,
            count: u32,
        ) -> ObjectId {
            let id = sc.add_artifact_from_oracle(P0, name, text).id();
            sc.with_counter(id, CounterType::Generic(kind.into()), count);
            id
        }

        fn skate(sc: GameScenario, count: usize) -> GameState {
            skate_after(sc, count, |_| {})
        }

        fn skate_after(
            mut sc: GameScenario,
            count: usize,
            before: impl FnOnce(&mut GameRunner),
        ) -> GameState {
            let card = sc.add_creature_to_hand_from_oracle(P0, "Deepglow Skate", 3, 3, "When this creature enters, double the number of each kind of counter on any number of target permanents.")
                .with_mana_cost(cost(4, &[ManaCostShard::Blue])).id();
            let mut runner = sc.build();
            before(&mut runner);
            announce(&mut runner, card);
            let state = to_target_prompt(runner);
            prompt(&state, "TriggerTargetSelection", count, 0, true);
            state
        }

        struct Board {
            chalice: ObjectId,
            jace: ObjectId,
            forest: ObjectId,
            island: ObjectId,
            bigger: ObjectId,
            smaller: ObjectId,
        }

        fn skate_board(sc: &mut GameScenario) -> Board {
            Board {
                chalice: artifact(sc, "Everflowing Chalice", "Multikicker {2} (You may pay an additional {2} any number of times as you cast this spell.)\nThis artifact enters with a charge counter on it for each time it was kicked.\n{T}: Add {C} for each charge counter on this artifact.", "charge", 1),
                jace: sc.add_planeswalker_from_oracle(P0, "Jace Beleren", "Jace", 3, "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.").id(),
                forest: forest(sc, P0),
                island: sc.add_land_from_oracle(P0, "Island", "({T}: Add {U}.)").id(),
                bigger: sc.add_creature(P1, "Grizzly Bears", 2, 2).with_plus_counters(2).id(),
                smaller: sc.add_creature(P1, "Hill Giant", 3, 3).with_minus_counters(2).id(),
            }
        }

        #[test]
        fn skate_reads_each_permanent_in_each_slot() {
            let mut sc = board(2);
            let b = skate_board(&mut sc);
            let state = skate(sc, 7);
            let read = |s: &GameState| {
                [b.chalice, b.jace, b.forest, b.bigger, b.smaller].map(|id| reading(s, &object(id)))
            };
            let initial = read(&state);
            let next = choose(state, b.island);
            prompt(&next, "TriggerTargetSelection", 7, 1, true);
            assert_eq!(
                [initial, read(&next)],
                [[Helps, Helps, NoOp, Helps, Hurts]; 2]
            );
        }

        #[test]
        fn skate_prefers_useful_targets_then_declines() {
            let mut sc = board(2);
            let b = skate_board(&mut sc);
            let own = sc
                .add_creature(P0, "Hill Giant", 3, 3)
                .with_minus_counters(1)
                .id();
            let mut state = skate(sc, 8);
            let good = [b.chalice, b.jace, b.smaller];
            let options = scores(&state);
            let bad = [b.forest, b.island, b.bigger, own].map(|id| outcome(&state, id));
            assert_eq!(
                bad,
                [Err(EMPTY), Err(EMPTY), Err(HELPS_OPPONENT), Err(HARMS_OWN)]
            );
            assert_eq!(options.len(), 9);
            for (choice, score) in options {
                let useful = match choice {
                    GameAction::ChooseTarget { target: None } => true,
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(id)),
                    } => good.contains(&id),
                    other => panic!("unexpected choice {other:?}"),
                };
                assert_eq!(score.is_finite(), useful, "{choice:?}");
            }
            for (i, id) in good.into_iter().enumerate() {
                state = choose(state, id);
                prompt(&state, "TriggerTargetSelection", 8, i + 1, true);
            }
            assert!(first(&state, None));
        }

        #[test]
        fn declining_beats_harming_our_creature_without_opposing_targets() {
            let mut sc = board(2);
            let own = sc
                .add_creature(P0, "Hill Giant", 3, 3)
                .with_minus_counters(1)
                .id();
            let state = skate(sc, 2);
            assert_eq!(outcome(&state, own), Err(HARMS_OWN));
        }

        #[test]
        fn skate_can_harm_a_borrowed_creature() {
            let mut sc = board(2);
            let borrowed = sc
                .add_creature(P1, "Hill Giant", 3, 3)
                .with_minus_counters(1)
                .id();
            let take = act_of_treason(&mut sc);
            let state = skate_after(sc, 2, |runner| {
                runner.cast(take).target_object(borrowed).resolve();
                assert_eq!(runner.state().objects[&borrowed].controller, P0);
                assert_eq!(runner.state().objects[&borrowed].owner, P1);
            });
            assert_eq!(reading(&state, &object(borrowed)), Hurts);
            assert!(outcome(&state, borrowed).is_ok_and(f64::is_finite));
        }

        fn peacemaker(sc: &mut GameScenario, player: PlayerId) -> ObjectId {
            sc.add_creature_from_oracle(player, "Patrolling Peacemaker", 0, 0, "This creature enters with two +1/+1 counters on it.\nWhenever an opponent commits a crime, proliferate. (They commit a crime if they target an opponent, anything an opponent controls, and/or cards in an opponent's graveyard. To proliferate, you choose any number of permanents and/or players, then give each another counter of each kind already there.)").with_plus_counters(2).id()
        }

        #[test]
        fn skate_stops_after_the_useful_targets() {
            let mut sc = board(2);
            sc.with_life(P0, 3);
            let own = peacemaker(&mut sc, P0);
            for _ in 0..6 {
                sc.add_creature(P1, "Gigantosaurus", 10, 10);
            }
            let slots = 8;
            let mut state = skate(sc, slots);
            let cfg = create_config_for_players(AiDifficulty::Hard, Platform::Native, 2)
                .into_measurement(42);
            let mut rng = SmallRng::seed_from_u64(0);
            let mut picks = Vec::new();
            for _ in 0..=slots {
                if !matches!(state.waiting_for, WaitingFor::TriggerTargetSelection { .. }) {
                    break;
                }
                let pick = crate::choose_action(&state, P0, &cfg, &mut rng).expect("answer Skate");
                let GameAction::ChooseTarget { ref target } = pick else {
                    panic!("unexpected answer {pick:?}");
                };
                picks.push(target.clone());
                apply(&mut state, P0, pick).unwrap();
            }
            assert!(!matches!(
                state.waiting_for,
                WaitingFor::TriggerTargetSelection { .. }
            ));
            assert_eq!(picks, [Some(object(own)), None]);
        }

        #[test]
        fn bear_spares_itself_but_not_a_land() {
            for count in [0, 1] {
                let mut sc = board(2);
                let bear = sc.add_creature_from_oracle(P1, "Phantasmal Bear", 2, 2, "When this creature becomes the target of a spell or ability, sacrifice it.").with_plus_counters(count).id();
                let land = forest(&mut sc, P1);
                let state = skate(sc, 3);
                if count == 0 {
                    assert_eq!(outcome(&state, bear), Ok(0.0));
                } else {
                    assert_adverse(&state, bear);
                }
                assert_eq!(outcome(&state, land), Err(EMPTY));
            }
        }

        fn loki(sc: &mut GameScenario) {
            sc.add_creature_from_oracle(P0, "Loki, God of Mischief", 2, 1, "Whenever a player or permanent becomes the target of an ability you control, draw a card. This ability triggers only once each turn.");
        }

        #[test]
        fn loki_spares_only_the_first_counterless_target() {
            let mut sc = board(2);
            loki(&mut sc);
            let first = forest(&mut sc, P1);
            let second = forest(&mut sc, P1);
            let state = skate(sc, 4);
            assert_eq!(outcome(&state, first), Ok(0.0));
            let next = choose(state, first);
            prompt(&next, "TriggerTargetSelection", 4, 1, true);
            assert_eq!(outcome(&next, second), Err(EMPTY));
        }

        #[test]
        fn loki_also_counts_a_useful_first_target() {
            let mut sc = board(2);
            loki(&mut sc);
            let useful = sc
                .add_creature(P0, "Grizzly Bears", 2, 2)
                .with_plus_counters(1)
                .id();
            let land = forest(&mut sc, P1);
            let state = skate(sc, 4);
            assert_eq!(reading(&state, &object(useful)), Helps);
            assert_eq!(outcome(&state, land), Ok(0.0));
            let next = choose(state, useful);
            prompt(&next, "TriggerTargetSelection", 4, 1, true);
            assert_eq!(outcome(&next, land), Err(EMPTY));
        }

        const HOROBI: &str = "Flying\nWhenever a creature becomes the target of a spell or ability, destroy that creature.";

        #[test]
        fn horobi_spares_each_creature_in_the_same_announcement() {
            let mut sc = board(2);
            sc.add_creature_from_oracle(P0, "Horobi, Death's Wail", 4, 4, HOROBI);
            let first = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
            let second = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
            let state = skate(sc, 4);
            assert_eq!(outcome(&state, first), Ok(0.0));
            let next = choose(state, first);
            prompt(&next, "TriggerTargetSelection", 4, 1, true);
            assert_eq!(outcome(&next, second), Ok(0.0));
        }

        #[test]
        fn horobi_spares_creatures_only_while_on_the_battlefield() {
            let mut sc = board(2);
            sc.add_creature_from_oracle(P0, "Horobi, Death's Wail", 4, 4, HOROBI);
            let creature = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
            let land = forest(&mut sc, P1);
            let state = skate(sc, 4);
            assert_eq!(outcome(&state, creature), Ok(0.0));
            assert_eq!(outcome(&state, land), Err(EMPTY));

            let mut sc = board(2);
            sc.add_creature_to_graveyard(P0, "Horobi, Death's Wail", 4, 4)
                .from_oracle_text(HOROBI);
            let creature = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
            assert_eq!(outcome(&skate(sc, 2), creature), Err(EMPTY));
        }

        #[test]
        fn a_spell_only_trigger_does_not_spare_an_ability_target() {
            let mut sc = board(2);
            let priest = sc.add_creature_from_oracle(P0, "Venerated Rotpriest", 1, 2, "Toxic 1 (Players dealt combat damage by this creature also get a poison counter.)\nWhenever a creature you control becomes the target of a spell, target opponent gets a poison counter.").id();
            let state = skate(sc, 2);
            assert_eq!(outcome(&state, priest), Err(EMPTY));
            assert_only_decline(&state);
        }

        #[test]
        fn willbreaker_needs_our_ability_and_an_opposing_creature() {
            for controller in [P0, P1] {
                let mut sc = board(2);
                sc.add_creature_from_oracle(controller, "Willbreaker", 2, 3, "Whenever a creature an opponent controls becomes the target of a spell or ability you control, gain control of that creature for as long as you control this creature.");
                let own = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
                let opp = sc.add_creature(P1, "Hill Giant", 3, 3).id();
                let state = skate(sc, 4);
                if controller == P0 {
                    assert_eq!(outcome(&state, opp), Ok(0.0));
                } else {
                    assert_only_decline(&state);
                }
                assert_eq!(outcome(&state, own), Err(EMPTY));
            }
        }

        #[test]
        fn valiant_spares_the_hero_only_before_it_triggers() {
            let hero = |sc: &mut GameScenario| {
                sc.add_creature_from_oracle(P0, "Heartfire Hero", 1, 1, "Valiant — Whenever this creature becomes the target of a spell or ability you control for the first time each turn, put a +1/+1 counter on it.\nWhen this creature dies, it deals damage equal to its power to each opponent.").id()
            };
            let mut sc = board(2);
            let fresh = hero(&mut sc);
            assert_eq!(outcome(&skate(sc, 2), fresh), Ok(0.0));

            let mut sc = board(2);
            let spent = hero(&mut sc);
            let scar = instant(
                &mut sc,
                "Scar",
                "Put a -1/-1 counter on target creature.",
                cost(0, &[ManaCostShard::BlackRed]),
            );
            let state = skate_after(sc, 2, |runner| {
                runner.cast(scar).target_object(spent).resolve();
            });
            assert_eq!(reading(&state, &object(spent)), NoOp);
            assert_eq!(outcome(&state, spent), Err(EMPTY));
        }

        fn raven(sc: &mut GameScenario, player: PlayerId) {
            sc.add_creature_from_oracle(player, "Raven of Fell Omens", 1, 2, "Flying\nWhenever you commit a crime, each opponent loses 1 life and you gain 1 life. This ability triggers only once each turn. (Targeting opponents, anything they control, and/or cards in their graveyards is a crime.)");
        }

        #[test]
        fn only_the_first_opposing_pick_can_commit_a_crime() {
            let mut sc = board(2);
            raven(&mut sc, P0);
            let own = forest(&mut sc, P0);
            let a = forest(&mut sc, P1);
            let b = forest(&mut sc, P1);
            let state = skate(sc, 5);
            assert_eq!(outcome(&state, a), Ok(0.0));
            assert_eq!(outcome(&state, own), Err(EMPTY));
            let next = choose(state, a);
            prompt(&next, "TriggerTargetSelection", 5, 1, true);
            assert_eq!(outcome(&next, b), Err(EMPTY));
        }

        #[test]
        fn a_spent_crime_trigger_cannot_spare_a_target() {
            let mut sc = board(2);
            raven(&mut sc, P0);
            let land = forest(&mut sc, P1);
            let shock = instant(&mut sc, "Shock", SHOCK, cost(0, &[ManaCostShard::Red]));
            let state = skate_after(sc, 3, |runner| {
                runner
                    .cast(shock)
                    .target_player(P1)
                    .resolve()
                    .assert_life_delta(P0, 1);
            });
            assert_eq!(outcome(&state, land), Err(EMPTY));
        }

        #[test]
        fn an_opponents_crime_payoff_does_not_spare_a_target() {
            let mut sc = board(2);
            raven(&mut sc, P1);
            let land = forest(&mut sc, P1);
            assert_eq!(outcome(&skate(sc, 3), land), Err(EMPTY));
        }

        #[test]
        fn no_credit_for_triggering_an_opponents_peacemaker() {
            let mut sc = board(2);
            peacemaker(&mut sc, P1);
            let land = forest(&mut sc, P1);
            assert_eq!(outcome(&skate(sc, 3), land), Err(EMPTY));
        }

        #[test]
        fn peacemaker_watches_only_opposing_crimes() {
            let mut sc = board(2);
            peacemaker(&mut sc, P0);
            let land = forest(&mut sc, P1);
            assert_eq!(outcome(&skate(sc, 3), land), Err(EMPTY));
        }

        #[test]
        fn miner_watches_crimes_only_from_the_graveyard() {
            const MINER: &str = "This creature can't block.\nWhenever you commit a crime, you may pay {B}. If you do, return this card from your graveyard to the battlefield. (Targeting opponents, anything they control, and/or cards in their graveyards is a crime.)";
            let mut sc = board(2);
            sc.add_creature_to_graveyard(P0, "Forsaken Miner", 2, 2)
                .from_oracle_text(MINER);
            let land = forest(&mut sc, P1);
            assert_eq!(outcome(&skate(sc, 2), land), Ok(0.0));
            let mut sc = board(2);
            sc.add_creature_from_oracle(P0, "Forsaken Miner", 2, 2, MINER);
            let land = forest(&mut sc, P1);
            assert_eq!(outcome(&skate(sc, 3), land), Err(EMPTY));
        }

        #[test]
        fn crime_prefers_a_harmless_opposing_target_when_available() {
            let mut sc = board(2);
            raven(&mut sc, P0);
            let opp = sc
                .add_creature(P1, "Grizzly Bears", 2, 2)
                .with_plus_counters(1)
                .id();
            assert_adverse(&skate(sc, 3), opp);

            let mut sc = board(2);
            raven(&mut sc, P0);
            let opp = sc
                .add_creature(P1, "Grizzly Bears", 2, 2)
                .with_plus_counters(1)
                .id();
            let land = forest(&mut sc, P1);
            let state = skate(sc, 4);
            assert_eq!(outcome(&state, land), Ok(0.0));
            assert_eq!(outcome(&state, opp), Err(HELPS_OPPONENT));
        }

        #[test]
        fn a_player_target_trigger_does_not_spare_its_own_permanent() {
            let mut sc = board(2);
            let amulet = sc.add_artifact_from_oracle(P1, "Amulet of Safekeeping", "Whenever you become the target of a spell or ability an opponent controls, counter that spell or ability unless its controller pays {1}.\nCreature tokens get -1/-0.").id();
            let land = forest(&mut sc, P1);
            let state = skate(sc, 3);
            for id in [amulet, land] {
                assert_eq!(reading(&state, &object(id)), NoOp);
                let result = target_verdict(&state, id);
                assert!(
                    matches!(&result, PolicyVerdict::Reject { reason } if reason.kind == "anti_self_harm_target_does_nothing"),
                    "{id:?}: {result:?}"
                );
            }
        }

        #[test]
        fn doubling_needs_agreeing_signs_and_a_safe_use_for_named_counters() {
            let mut sc = board(2);
            let mixed = sc
                .add_creature(P0, "Hill Giant", 3, 3)
                .with_plus_counters(1)
                .id();
            sc.with_counter(mixed, CounterType::Stun, 1);
            let mut creature = |player, kind| {
                let id = sc.add_creature(player, "Grizzly Bears", 2, 2).id();
                sc.with_counter(id, kind, 1);
                id
            };
            let flying = creature(P0, CounterType::Keyword(KeywordKind::Flying));
            let shield = creature(P0, CounterType::Shield);
            let stun = creature(P1, CounterType::Stun);
            let sensor = artifact(&mut sc, "Long-Range Sensor", "Whenever you attack a player, put a charge counter on this artifact.\n{1}, Remove two charge counters from this artifact: Discover 4. Activate only as a sorcery. (Exile cards from the top of your library until you exile a nonland card with mana value 4 or less. Cast it without paying its mana cost or put it into your hand. Put the rest on the bottom in a random order.)", "charge", 2);
            let void = artifact(&mut sc, "Chalice of the Void", "This artifact enters with X charge counters on it.\nWhenever a player casts a spell with mana value equal to the number of charge counters on this artifact, counter that spell.", "charge", 1);
            let ring = artifact(&mut sc, "The One Ring", "Indestructible\nWhen The One Ring enters, if you cast it, you gain protection from everything until your next turn.\nAt the beginning of your upkeep, you lose 1 life for each burden counter on The One Ring.\n{T}: Put a burden counter on The One Ring, then draw a card for each burden counter on The One Ring.", "burden", 1);
            let darkhold = artifact(&mut sc, "The Darkhold", "{T}: Put a sin counter on The Darkhold. Draw a card for each sin counter on it, then you lose 1 life for each card in your hand.\n{6}{B}{B}, {T}: Each player's life total becomes the lowest life total among all players. Activate only as a sorcery.", "sin", 1);
            let wish = artifact(&mut sc, "Wishclaw Talisman", "This artifact enters with three wish counters on it.\n{1}, {T}, Remove a wish counter from this artifact: Search your library for a card, put it into your hand, then shuffle. An opponent gains control of this artifact. Activate only during your turn.", "wish", 3);
            let generator = artifact(&mut sc, "Empowered Autogenerator", "This artifact enters tapped.\n{T}: Put a charge counter on this artifact. Add X mana of any one color, where X is the number of charge counters on this artifact.", "charge", 1);
            let land = forest(&mut sc, P0);
            let state = skate(sc, 12);
            assert_eq!(
                [mixed, flying, void, ring, darkhold, wish].map(|id| reading(&state, &object(id))),
                [NoOp; 6]
            );
            assert_eq!(
                [shield, stun, sensor, generator, land].map(|id| reading(&state, &object(id))),
                [Helps, Hurts, Helps, Helps, NoOp]
            );
        }

        fn evendo(sc: &mut GameScenario, player: PlayerId) -> ObjectId {
            let id = sc.add_land(player, "Evendo, Waking Haven")
                .with_subtypes(vec!["Planet"])
                .from_oracle_text_with_keywords(&["Station"], "This land enters tapped.\n{T}: Add {G}.\nStation (Tap another creature you control: Put charge counters equal to its power on this Planet. Station only as a sorcery.)\n12+ | {G}, {T}: Add {G} for each creature you control.")
                .id();
            sc.with_counter(id, CounterType::Generic("charge".into()), 11);
            id
        }

        #[test]
        fn uncertain_counters_are_assumed_to_help_only_opponents() {
            let mut sc = board(2);
            let planet = evendo(&mut sc, P1);
            let own = evendo(&mut sc, P0);
            let mixed = sc
                .add_creature(P1, "Hill Giant", 3, 3)
                .with_plus_counters(1)
                .id();
            sc.with_counter(mixed, CounterType::Stun, 1);
            let state = skate(sc, 4);
            assert_eq!(
                [planet, mixed, own].map(|id| (reading(&state, &object(id)), outcome(&state, id))),
                [
                    (Helps, Err(HELPS_OPPONENT)),
                    (Helps, Err(HELPS_OPPONENT)),
                    (NoOp, Err(EMPTY))
                ]
            );
        }

        fn attack(mut runner: GameRunner, attacker: ObjectId) -> GameState {
            for _ in 0..20 {
                if matches!(
                    runner.state().waiting_for,
                    WaitingFor::DeclareAttackers { .. }
                ) {
                    runner
                        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
                        .unwrap();
                    let state = to_target_prompt(runner);
                    prompt(&state, "TriggerTargetSelection", 1, 0, false);
                    return state;
                }
                runner.act(GameAction::PassPriority).unwrap();
            }
            panic!("never reached attack declaration");
        }

        #[test]
        fn saddled_attack_only_rewards_existing_plus_counters() {
            let mut sc = board(2);
            let mount = sc.add_creature(P0, "Ornery Tumblewagg", 2, 2)
                .from_oracle_text_with_keywords(&["Saddle"], "At the beginning of combat on your turn, put a +1/+1 counter on target creature.\nWhenever this creature attacks while saddled, double the number of +1/+1 counters on target creature.\nSaddle 2 (Tap any number of other creatures you control with total power 2 or more: This Mount becomes saddled until end of turn. Saddle only as a sorcery.)").id();
            let rider = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
            let stunned = sc.add_creature(P0, "Hill Giant", 3, 3).id();
            sc.with_counter(stunned, CounterType::Stun, 1);
            let target = sc.add_creature(P0, "Hill Giant", 3, 3).id();
            let mut runner = sc.build();
            for creature_ids in [vec![], vec![rider]] {
                runner
                    .act(GameAction::SaddleMount {
                        mount_id: mount,
                        creature_ids,
                    })
                    .unwrap();
            }
            runner.advance_until_stack_empty();
            assert!(runner.state().objects[&mount].is_saddled);
            let combat = to_target_prompt(runner);
            prompt(&combat, "TriggerTargetSelection", 1, 0, false);
            let mut runner = GameRunner::from_state(combat);
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(object(target)),
                })
                .unwrap();
            let state = attack(runner, mount);
            for id in [mount, rider, stunned, target] {
                assert!(outcome(&state, id).is_ok_and(f64::is_finite));
            }
            assert_eq!(
                (
                    [target, rider, stunned].map(|id| reading(&state, &object(id))),
                    first(&state, Some(target)),
                    outcome(&state, rider)
                ),
                ([Helps, NoOp, NoOp], true, Ok(0.0))
            );
        }

        fn relic(sc: &mut GameScenario) -> ObjectId {
            sc.add_artifact_from_oracle(
                P0,
                "Darksteel Relic",
                "Indestructible (Effects that say \"destroy\" don't destroy this artifact.)",
            )
            .id()
        }

        fn zimone(sc: &mut GameScenario) -> ObjectId {
            sc.add_creature_from_oracle(P0, "Zimone, Paradox Sculptor", 1, 4, "At the beginning of combat on your turn, put a +1/+1 counter on each of up to two target creatures you control.\n{G}{U}, {T}: Double the number of each kind of counter on up to two target creatures and/or artifacts you control.").id()
        }

        #[test]
        fn hojo_spares_only_the_first_creature_targeted_by_zimone() {
            let mut sc = board(2);
            let source = zimone(&mut sc);
            let hojo = sc.add_creature_from_oracle(P0, "Professor Hojo", 2, 2, "The first activated ability you activate during your turn that targets a creature you control costs {2} less to activate.\nWhenever one or more creatures you control become the target of an activated ability, draw a card. This ability triggers only once each turn.").id();
            let state = activate(sc, source, 0);
            prompt(&state, "TargetSelection", 2, 0, true);
            assert_eq!(outcome(&state, hojo), Ok(0.0));
            let next = choose(state, hojo);
            prompt(&next, "TargetSelection", 2, 1, true);
            assert_eq!(outcome(&next, source), Err(EMPTY));
        }

        #[test]
        fn zimone_reads_both_optional_slots() {
            let mut sc = board(2);
            let source = zimone(&mut sc);
            let own = sc
                .add_creature(P0, "Grizzly Bears", 2, 2)
                .with_plus_counters(1)
                .id();
            let empty = relic(&mut sc);
            let state = activate(sc, source, 0);
            prompt(&state, "TargetSelection", 2, 0, true);
            let read = |s: &GameState| {
                (
                    reading(s, &object(own)),
                    reading(s, &object(empty)),
                    outcome(s, empty),
                )
            };
            let initial = read(&state);
            let next = choose(state, source);
            prompt(&next, "TargetSelection", 2, 1, true);
            assert_eq!([initial, read(&next)], [(Helps, NoOp, Err(EMPTY)); 2]);
        }

        #[test]
        fn optional_pumps_keep_the_general_reading() {
            let mut sc = board(2);
            let own = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
            sc.add_creature(P1, "Hill Giant", 3, 3);
            let card = instant(
                &mut sc,
                "Dauntless Onslaught",
                "Up to two target creatures each get +2/+2 until end of turn.",
                cost(2, &[ManaCostShard::White]),
            );
            let state = cast(sc, card);
            prompt(&state, "TargetSelection", 2, 0, true);
            assert_no_doubling_reject(&state);
            assert_eq!(reading(&state, &object(own)), Unread);
        }

        #[test]
        fn an_attack_rider_helps_even_without_counters() {
            let mut sc = board(2);
            let palm = sc.add_creature_from_oracle(P0, "Bright-Palm, Soul Awakener", 4, 3, "Backup 1 (When this creature enters, put a +1/+1 counter on target creature. If that's another creature, it gains the following ability until end of turn.)\nWhenever this creature attacks, double the number of +1/+1 counters on target creature. That creature can't be blocked by creatures with power 2 or less this turn.").id();
            let own = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
            let state = attack(sc.build(), palm);
            assert_no_doubling_reject(&state);
            assert_eq!(reading(&state, &object(own)), Helps);
        }

        #[test]
        fn multiplication_at_the_end_of_a_chain_is_not_a_no_op() {
            let mut sc = board(2);
            let empty = relic(&mut sc);
            let opposing = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
            let ooze = sc.add_creature_to_hand_from_oracle(P0, "Kinetic Ooze", 0, 0, "This creature enters with X +1/+1 counters on it.\nWhen this creature enters, destroy up to one target artifact or enchantment with mana value X or less. If X is 5 or more, you draw a card. If X is 10 or more, double the number of +1/+1 counters on any number of other target creatures.")
                .with_mana_cost(cost(0, &[ManaCostShard::X, ManaCostShard::Green])).id();
            let mut runner = sc.build();
            announce(&mut runner, ooze);
            runner.act(GameAction::ChooseX { value: 10 }).unwrap();
            let state = to_target_prompt(runner);
            prompt(&state, "TriggerTargetSelection", 2, 0, true);
            assert_no_doubling_reject(&state);
            let next = choose(state, empty);
            prompt(&next, "TriggerTargetSelection", 2, 1, true);
            assert_eq!(reading(&next, &object(opposing)), Helps);
            assert!(outcome(&next, opposing).is_ok());
            assert_no_doubling_reject(&next);
        }

        #[test]
        fn vorel_prefers_own_counters_in_a_mandatory_slot() {
            let mut sc = board(2);
            let source = sc.add_creature_from_oracle(P0, "Vorel of the Hull Clade", 1, 4, "{G}{U}, {T}: Double the number of each kind of counter on target artifact, creature, or land.").id();
            let own = sc
                .add_creature(P0, "Grizzly Bears", 2, 2)
                .with_plus_counters(1)
                .id();
            let opp = sc
                .add_creature(P1, "Grizzly Bears", 2, 2)
                .with_plus_counters(1)
                .id();
            let land = forest(&mut sc, P0);
            let planet = evendo(&mut sc, P0);
            let opposing = evendo(&mut sc, P1);
            let state = activate(sc, source, 0);
            prompt(&state, "TargetSelection", 1, 0, false);
            for id in [source, own, opp, land, planet, opposing] {
                assert!(outcome(&state, id).is_ok_and(f64::is_finite));
            }
            assert_eq!(reading(&state, &object(opposing)), Helps);
            assert_adverse(&state, opposing);
            assert_eq!(reading(&state, &object(planet)), NoOp);
            assert_eq!(outcome(&state, planet), Ok(0.0));
            assert_eq!(
                (
                    [own, opp, land].map(|id| reading(&state, &object(id))),
                    first(&state, Some(own)),
                    outcome(&state, land)
                ),
                ([Helps, Helps, NoOp], true, Ok(0.0))
            );
        }
    }

    // --- T9: several slots ---

    #[test]
    fn consume_strength_is_read_by_slot() {
        let mut sc = board(2);
        let own = sc.add_creature(P0, "Rumbling Baloth", 4, 4).id();
        let opposing = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let consume = instant(
            &mut sc,
            "Consume Strength",
            CONSUME_STRENGTH,
            cost(1, &[ManaCostShard::Black, ManaCostShard::Green]),
        );
        let state = cast(sc, consume);
        assert_eq!(reading(&state, &object(opposing)), SlotReading::Helps);

        // The same two slots answered in one submission.
        let submit = |targets: Vec<TargetRef>| {
            let decision = build_decision_context_for_semantic_owner(&state, P0);
            let candidate = CandidateAction {
                action: GameAction::SelectTargets {
                    targets: targets.clone(),
                },
                metadata: ActionMetadata::for_actor(Some(P0), TacticalClass::Target),
            };
            let config = AiConfig::default();
            let ctx = PolicyContext {
                state: &state,
                decision: &decision,
                candidate: &candidate,
                ai_player: P0,
                config: &config,
                context: &crate::context::AiContext::empty(&config.weights),
                cast_facts: None,
                search_depth: crate::policies::context::SearchDepth::Root,
            };
            targets
                .iter()
                .enumerate()
                .map(|(position, target)| slot_reading(&ctx, position, target))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            submit(vec![object(own), object(opposing)]),
            [SlotReading::Helps, SlotReading::Hurts]
        );
        assert_eq!(submit(vec![object(own)]), [SlotReading::Unread]);
    }

    /// Both creatures fight, which no single slot shows.
    #[test]
    fn malamet_battle_glyph_is_left_to_the_general_reading() {
        let mut sc = board(2);
        let own = sc.add_creature(P0, "Rumbling Baloth", 4, 4).id();
        sc.add_creature(P0, "Grizzly Bears", 2, 2);
        let opposing = sc.add_creature(P1, "Centaur Courser", 3, 3).id();
        sc.add_creature(P1, "Llanowar Elves", 1, 1);
        let glyph = sorcery(
            &mut sc,
            "Malamet Battle Glyph",
            MALAMET_BATTLE_GLYPH,
            cost(0, &[ManaCostShard::Green]),
        );
        let state = cast(sc, glyph);
        assert_eq!(reading(&state, &object(own)), SlotReading::Unread);

        let mut runner = GameRunner::from_state(state);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(object(own)),
            })
            .unwrap();
        let state = to_target_prompt(runner);
        assert_eq!(reading(&state, &object(opposing)), SlotReading::Unread);
    }

    // --- T11: removal piled onto removal ---

    #[test]
    fn path_to_exile_counts_as_removal_beside_a_pending_shock() {
        let score_after_shock = |name: &str, text: &str, shard: ManaCostShard| {
            let mut sc = board(2);
            sc.add_creature(P0, "Llanowar Elves", 1, 1);
            let opposing = sc.add_creature(P1, "Centaur Courser", 3, 3).id();
            let shock = instant(&mut sc, "Shock", SHOCK, cost(0, &[ManaCostShard::Red]));
            let second = instant(&mut sc, name, text, cost(0, &[shard]));
            let mut runner = sc.build();
            announce(&mut runner, shock);
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(object(opposing)),
                })
                .expect("Shock the 3/3");
            assert_eq!(runner.state().stack.len(), 1);
            announce(&mut runner, second);
            let state = to_target_prompt(runner);
            policy_score(&state, &object(opposing), PolicyId::StackAwareness)
        };
        let penalty = AiConfig::default()
            .policy_penalties
            .redundant_damage_penalty;
        assert_eq!(
            score_after_shock("Path to Exile", PATH_TO_EXILE, ManaCostShard::White),
            Some(penalty * 0.5)
        );
        assert_eq!(
            score_after_shock("Giant Growth", GIANT_GROWTH, ManaCostShard::Green),
            Some(0.0)
        );
    }

    // --- Removal ranked by how well its target evades ---

    #[test]
    fn path_to_exile_counts_as_removal_of_an_opposing_flyer() {
        let mut sc = board(2);
        let drake = sc.add_creature(P1, "Wind Drake", 2, 2).flying().id();
        let bears = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let path = instant(
            &mut sc,
            "Path to Exile",
            PATH_TO_EXILE,
            cost(0, &[ManaCostShard::White]),
        );
        let state = cast(sc, path);
        let evasion = |id| policy_score(&state, &object(id), PolicyId::EvasionRemovalPriority);
        assert_helped(evasion(bears));
        assert!(evasion(drake) > evasion(bears));
    }

    // --- T12: effects without a sign of their own ---

    #[test]
    fn unsigned_effects_are_left_to_the_general_reading() {
        let mut sc = board(2);
        let own = sc.add_creature(P0, "Llanowar Elves", 1, 1).id();
        sc.add_creature(P0, "Rumbling Baloth", 4, 4);
        let stroke = instant(
            &mut sc,
            "Banishing Stroke",
            BANISHING_STROKE,
            cost(5, &[ManaCostShard::White]),
        );
        let state = cast(sc, stroke);
        assert_eq!(reading(&state, &object(own)), SlotReading::Unread);

        let mut sc = board(2);
        let own = sc.add_creature(P0, "Rumbling Baloth", 4, 4).id();
        let plan = sc
            .add_enchantment_to_hand_from_oracle(P0, "Plan for All Outcomes", PLAN_FOR_ALL_OUTCOMES)
            .with_mana_cost(cost(3, &[ManaCostShard::Blue]))
            .id();
        let state = cast(sc, plan);
        assert_eq!(reading(&state, &object(own)), SlotReading::Unread);

        let mut sc = board(2);
        let own = sc.add_basic_land(P0, ManaColor::Green);
        sc.add_basic_land(P0, ManaColor::Blue);
        sc.add_basic_land(P1, ManaColor::Red);
        let trickery = sorcery(
            &mut sc,
            "Political Trickery",
            POLITICAL_TRICKERY,
            cost(2, &[ManaCostShard::Blue]),
        );
        let state = cast(sc, trickery);
        assert_eq!(reading(&state, &object(own)), SlotReading::Unread);

        let mut sc = board(2);
        let slaver = sc
            .add_artifact_from_oracle(P0, "Mindslaver", MINDSLAVER)
            .id();
        let state = activate(sc, slaver, 0);
        assert_eq!(reading(&state, &player(P0)), SlotReading::Unread);
        assert_rejected(score(&state, &player(P0)));
    }

    // --- T13: destroying what cannot be destroyed ---

    #[test]
    fn beast_within_may_farm_an_own_indestructible_land() {
        let mut sc = board(2);
        let own = citadel(&mut sc, P0);
        let opposing = sc.add_creature(P1, "Rumbling Baloth", 4, 4).id();
        let beast = instant(
            &mut sc,
            "Beast Within",
            BEAST_WITHIN,
            cost(2, &[ManaCostShard::Green]),
        );
        let state = cast(sc, beast);
        assert_helped(score(&state, &object(own)));
        assert!(score(&state, &object(opposing)) > score(&state, &object(own)));
    }

    #[test]
    fn cleansing_wildfire_spares_the_ais_ordinary_land() {
        let mut sc = board(2);
        let own_citadel = citadel(&mut sc, P0);
        let own_land = sc.add_basic_land(P0, ManaColor::Green);
        let opposing_citadel = citadel(&mut sc, P1);
        let opposing_land = sc.add_basic_land(P1, ManaColor::Red);
        let wildfire = sorcery(
            &mut sc,
            "Cleansing Wildfire",
            CLEANSING_WILDFIRE,
            cost(1, &[ManaCostShard::Red]),
        );
        let state = cast(sc, wildfire);
        let own_citadel = score(&state, &object(own_citadel));
        assert_helped(own_citadel);
        assert_charged(score(&state, &object(own_land)));
        assert_charged(score(&state, &object(opposing_citadel)));
        assert!(score(&state, &object(opposing_land)) > own_citadel);
    }

    /// Saw in Half pays only for a creature that died.
    #[test]
    fn saw_in_half_gives_nothing_for_an_indestructible_creature() {
        let mut sc = board(2);
        let own = sc
            .add_creature(P0, "Darksteel Myr", 0, 1)
            .as_artifact_creature()
            .indestructible()
            .id();
        sc.add_creature(P1, "Grizzly Bears", 2, 2);
        let saw = instant(
            &mut sc,
            "Saw in Half",
            SAW_IN_HALF,
            cost(2, &[ManaCostShard::Black]),
        );
        let state = cast(sc, saw);
        assert_eq!(reading(&state, &object(own)), SlotReading::Hurts);
    }

    // --- T14: a creature the AI has only borrowed ---

    /// P0 takes P1's 6/6 with `take`, then casts `removal` with an own creature
    /// and an opposing 1/1 in play too. Returns the state, the 6/6 and the own creature.
    fn removal_after_taking(
        take: impl FnOnce(&mut GameScenario) -> ObjectId,
        removal: (&str, &str),
    ) -> (GameState, ObjectId, ObjectId) {
        let mut sc = board(2);
        let taken = sc.add_creature(P1, "Colossal Dreadmaw", 6, 6).id();
        sc.add_creature(P1, "Llanowar Elves", 1, 1);
        let own = sc.add_creature(P0, "Rumbling Baloth", 4, 4).id();
        let take = take(&mut sc);
        let removal = instant(
            &mut sc,
            removal.0,
            removal.1,
            cost(0, &[ManaCostShard::White]),
        );
        let mut runner = sc.build();
        announce(&mut runner, take);
        let mut runner = GameRunner::from_state(to_target_prompt(runner));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(object(taken)),
            })
            .expect("take the 6/6");
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&taken].controller, P0);
        assert_eq!(runner.state().objects[&taken].owner, P1);
        announce(&mut runner, removal);
        (to_target_prompt(runner), taken, own)
    }

    fn act_of_treason(sc: &mut GameScenario) -> ObjectId {
        sorcery(
            sc,
            "Act of Treason",
            ACT_OF_TREASON,
            cost(2, &[ManaCostShard::Red]),
        )
    }

    #[test]
    fn a_borrowed_creature_may_be_exiled_before_it_goes_back() {
        let swords = ("Swords to Plowshares", SWORDS_TO_PLOWSHARES);
        let (state, borrowed, own) = removal_after_taking(act_of_treason, swords);
        assert!(score(&state, &object(borrowed)).is_some());
        assert_rejected(score(&state, &object(own)));

        let path = ("Path to Exile", PATH_TO_EXILE);
        let (state, borrowed, _) = removal_after_taking(act_of_treason, path);
        assert!(score(&state, &object(borrowed)).is_some());
    }

    #[test]
    fn a_creature_taken_for_good_is_the_ais_own() {
        let agent = |sc: &mut GameScenario| {
            sc.add_creature_to_hand_from_oracle(P0, "Agent of Treachery", 2, 3, AGENT_OF_TREACHERY)
                .with_mana_cost(cost(5, &[ManaCostShard::Blue, ManaCostShard::Blue]))
                .id()
        };
        let (state, taken, _) =
            removal_after_taking(agent, ("Swords to Plowshares", SWORDS_TO_PLOWSHARES));
        assert_rejected(score(&state, &object(taken)));
    }
}
