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
use engine::game::players;
use engine::types::ability::{
    extract_target_filter_from_effect, Effect, EffectKind, EffectScope, PlayerFilter,
    PlayerRelation, QuantityRef, ResolvedAbility, TapStateChange, TargetChoiceTiming, TargetFilter,
    TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastingVariant, TargetSelectionProgress, TargetSelectionSlot, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::context::PolicyContext;
use super::effect_classify::{effect_polarity, invert, player_impact, EffectPolarity};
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
    /// Nothing to gain or lose for this candidate: the graveyard to be exiled is
    /// an opponent's and empty, or is on the AI's team and pays the AI for a card
    /// in it.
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

fn target_prompt<'a>(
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
    /// the chain announces exactly as many targets as the engine asks for, each
    /// from the kind of effect the engine stamped on the slot. An instruction
    /// that announces more than one target therefore leaves the chain unread.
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
        let declared_by: Vec<_> = (0..nodes.len())
            .filter(|&index| announces_target(nodes[index]))
            .collect();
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

    fn read(&self, ctx: &PolicyContext<'_>, target: &TargetRef) -> SlotReading {
        let legs = self.legs(ctx, target);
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
