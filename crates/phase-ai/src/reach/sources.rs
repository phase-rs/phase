//! Reach-source pricing: what one engine-issued cast or activation does to one
//! opponent's life total, what it does to the AI's, and what mana it commits.
//!
//! Every value here is an ESTIMATE used only to propose lines; the reducer
//! certifies a line before it is played (see the module docs in `reach`). The
//! estimate is still built from the engine's own authorities — target legality,
//! player protection, effect-recipient scopes, quantity resolution, effective
//! spell cost — so the proposals it makes are the ones the reducer will accept.

use std::collections::HashSet;
use std::iter::successors;

use engine::game::ability_utils::modal_spell_mode_ability_refs;
use engine::game::casting::{
    base_auto_cast_option, current_casting_variant_choice_options, default_cast_election,
    same_cast_option_but_instance, spell_objects_available_to_cast,
};
use engine::game::effects::deal_damage::CombatDamageForecast;
use engine::game::effects::matches_player_scope;
use engine::game::filter::player_matches_target_filter_in_state;
use engine::game::game_object::GameObject;
use engine::game::keywords::{
    has_alternative_cost_instance_choice, object_has_effective_keyword_kind,
};
use engine::game::mana_abilities::is_mana_ability;
use engine::game::quantity::try_resolve_quantity_in_source_context;
use engine::game::restrictions::ability_usage_key;
use engine::game::static_abilities::player_protection_from;
use engine::game::targeting::{extract_player_from_event, player_is_legal_target};
use engine::game::{extract_mana_leg, max_x_value};
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, CostCategory, Effect, PlayerFilter, QuantityExpr,
    QuantityRef, ResolvedAbility, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastingVariantChoiceOption, GameState, StackEntryKind};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::player::PlayerId;

use super::LineStep;
use crate::policies::effect_classify::target_player_sweep_amount;
use crate::search::MAX_ACTIVATIONS_PER_SOURCE_PER_TURN;

/// A life change of `fixed + per_x * X`, where X is the value announced for the
/// source's own `{X}` (CR 107.3a). Every other quantity is resolved against the
/// live state before the line search runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Linear {
    pub(super) fixed: u32,
    pub(super) per_x: u32,
}

impl Linear {
    pub(super) fn at(self, x: u32) -> u32 {
        self.fixed + self.per_x * x
    }

    pub(super) fn plus(self, other: Linear) -> Linear {
        Linear {
            fixed: self.fixed + other.fixed,
            per_x: self.per_x + other.per_x,
        }
    }

    fn is_zero(self) -> bool {
        self.fixed == 0 && self.per_x == 0
    }

    /// Larger of two single-recipient amounts. A per-X amount outranks any
    /// fixed one because the line search can always size X upward.
    fn max(self, other: Linear) -> Linear {
        if (other.per_x, other.fixed) > (self.per_x, self.fixed) {
            other
        } else {
            self
        }
    }
}

/// Life the AI gains when one source resolves (CR 119.3). `Unread` when the
/// source can give the AI life by a route this pricing does not read — an
/// unreadable amount, a recipient it does not resolve, lifelink damage
/// (CR 702.15b) — so the line search must not reject a line on the AI's life
/// total alone; the reducer decides the order things resolve in and whether
/// the AI survives each step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Gain {
    Read(Linear),
    Unread,
}

impl Default for Gain {
    fn default() -> Self {
        Gain::Read(Linear::default())
    }
}

impl Gain {
    pub(super) fn plus(self, other: Gain) -> Gain {
        match (self, other) {
            (Gain::Read(left), Gain::Read(right)) => Gain::Read(left.plus(right)),
            _ => Gain::Unread,
        }
    }
}

/// Life each side loses — and the life the AI gains — when one source
/// resolves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct LifeLoss {
    pub(super) opponent: Linear,
    pub(super) controller: Linear,
    pub(super) controller_gain: Gain,
}

/// When a source's first step can be started, which orders a line (CR 117.1a):
/// a noninstant spell needs an empty stack, so those go first; instant-speed
/// spells and activations can follow while earlier steps wait on the stack;
/// anything whose damage scales with X goes last so it absorbs the mana the
/// rest of the line leaves over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum StepOrder {
    SorcerySpeed,
    InstantSpeed,
    Activation,
    ScalesWithX,
}

/// The mana a source commits, read from the engine only once the damage could
/// matter: a cast's total cost goes through the engine's full cast
/// preparation, which is too costly to run for every burn spell at every
/// priority decision.
#[derive(Debug, Clone)]
pub(super) enum ManaCommitment {
    /// CR 601.2f: the engine's total cost to cast `object_id`, plus `extra` —
    /// a Spree mode's additional cost (CR 702.172a) or the mana leg of the
    /// follow-up activation of the permanent being cast (CR 602.2b).
    Cast {
        object_id: ObjectId,
        extra: ManaCost,
    },
    /// CR 602.2b: the mana leg of an activation cost.
    Activation(ManaCost),
}

/// One way to take life from the opponent, before its mana is priced.
#[derive(Debug, Clone)]
pub(super) struct ReachSource {
    /// Engine actions that realise the damage. The first is engine-issued in
    /// the state the source was read from; a second, when present, is the
    /// activation of the permanent the first one casts (CR 117.3c + CR 602.2).
    pub(super) steps: Vec<LineStep>,
    pub(super) loss: LifeLoss,
    pub(super) commitment: ManaCommitment,
    pub(super) order: StepOrder,
}

impl ReachSource {
    /// The baseline price of this source, or `None` when the engine says the
    /// spell can't be cast after all.
    ///
    /// **Default-first, add-only invariant**: the first, baseline pass
    /// preserves the price, source order and budget the reach search had
    /// before casts announced a keyword instance, and carries the option
    /// representing that earlier cast's actual auto-selected route
    /// (`base_auto_cast_option`, else the option of the default election).
    /// `Some(effective_spell_cost)` is not evidence that no instance menu needs
    /// answering, and a preparation default absent from the legal option set
    /// never deletes or strands the baseline source. Other instances' options
    /// ([`Self::alternatives`]) only extend reach in a second pass; they can
    /// never displace a baseline line.
    pub(super) fn priced(&self, state: &GameState, ai_player: PlayerId) -> Option<PricedSource> {
        let (mana, exclusive_object, casting_option) = match &self.commitment {
            ManaCommitment::Cast { object_id, extra } => {
                let election = default_cast_election(state, ai_player, *object_id)?;
                let route = has_alternative_cost_instance_choice(state, *object_id)
                    .then(|| {
                        // Without a single base auto route, fall back to the
                        // preparation default: it can only certify lines base
                        // left Stuck at the menu.
                        base_auto_cast_option(state, ai_player, *object_id).or_else(|| {
                            current_casting_variant_choice_options(state, ai_player, *object_id)
                                .into_iter()
                                .find(|option| {
                                    option.variant == election.variant
                                        && option.alternative_cost_keyword
                                            == election.alternative_cost_keyword
                                })
                        })
                    })
                    .flatten();
                (election.mana_cost.plus(extra), Some(*object_id), route)
            }
            ManaCommitment::Activation(mana) => (mana.clone(), None, None),
        };
        Some(self.with_option(mana, exclusive_object, casting_option))
    }

    /// The other casting options of a cast whose card has several instances of
    /// one alternative-cost keyword (CR 113.2c + CR 601.2b), each priced at its
    /// own engine-authored cost, at most [`MAX_ALTERNATIVES_PER_OBJECT`] of
    /// them. The baseline route is added too, beyond that cap, when the
    /// baseline priced it at another method's cost (see [`Self::priced`]).
    pub(super) fn alternatives(&self, state: &GameState, ai_player: PlayerId) -> Vec<PricedSource> {
        let ManaCommitment::Cast { object_id, extra } = &self.commitment else {
            return Vec::new();
        };
        if !has_alternative_cost_instance_choice(state, *object_id) {
            return Vec::new();
        }
        let baseline = self.priced(state, ai_player);
        let route = baseline
            .as_ref()
            .and_then(|source| source.steps.first().and_then(|s| s.casting_option.clone()));
        // CR 118.9a: the baseline is priced at the preparation default's cost,
        // which can be another method's (an unpayable Escape's) than the
        // route's. Then the route at its own price is an alternative too, added
        // outside the cap so it displaces none of the others.
        let repriced_route = baseline
            .as_ref()
            .zip(route.as_ref())
            .and_then(|(source, option)| {
                (source.mana != option.mana_cost.plus(extra)).then(|| option.clone())
            });
        let others = current_casting_variant_choice_options(state, ai_player, *object_id)
            .into_iter()
            .filter(|option| {
                route
                    .as_ref()
                    .is_none_or(|base| !same_cast_option_but_instance(base, option))
            })
            .take(MAX_ALTERNATIVES_PER_OBJECT);
        repriced_route
            .into_iter()
            .chain(others)
            .map(|option| {
                self.with_option(option.mana_cost.plus(extra), Some(*object_id), Some(option))
            })
            .collect()
    }

    fn with_option(
        &self,
        mana: ManaCost,
        exclusive_object: Option<ObjectId>,
        casting_option: Option<CastingVariantChoiceOption>,
    ) -> PricedSource {
        let mut steps = self.steps.clone();
        if let Some(first) = steps.first_mut() {
            first.casting_option = casting_option;
        }
        PricedSource {
            steps,
            loss: self.loss,
            mana,
            order: self.order,
            exclusive_object,
        }
    }
}

/// Most other casting options of one object a reach search prices beyond its
/// baseline option.
const MAX_ALTERNATIVES_PER_OBJECT: usize = 3;

/// A reach source with the mana it commits. `{X}` shards stay symbolic; the
/// solver sizes X (CR 107.3a).
#[derive(Debug, Clone)]
pub(super) struct PricedSource {
    pub(super) steps: Vec<LineStep>,
    pub(super) loss: LifeLoss,
    pub(super) mana: ManaCost,
    pub(super) order: StepOrder,
    /// The object a cast source casts: two sources casting the same object are
    /// alternative ways to cast it, never both in one line. `None` for an
    /// activation, which may be repeated.
    pub(super) exclusive_object: Option<ObjectId>,
}

impl PricedSource {
    pub(super) fn x_shards(&self) -> u32 {
        x_shard_count(&self.mana)
    }
}

/// Price every engine-issued cast and activation in `issued` that can take
/// life from `opponent`.
pub(super) fn reach_sources(
    damage: &mut CombatDamageForecast<'_>,
    ai_player: PlayerId,
    opponent: PlayerId,
    issued: &[GameAction],
) -> Vec<ReachSource> {
    let mut sources = Vec::new();
    let mut casts_seen = HashSet::new();
    for action in issued {
        match action {
            GameAction::CastSpell { object_id, .. } if casts_seen.insert(*object_id) => {
                sources.extend(cast_source(damage, ai_player, opponent, action, *object_id));
            }
            GameAction::ActivateAbility {
                source_id,
                ability_index,
                ..
            } => push_activation_sources(
                damage,
                ai_player,
                opponent,
                action,
                *source_id,
                *ability_index,
                &mut sources,
            ),
            _ => {}
        }
    }
    sources
}

/// The most mana the AI could spend on a line: the engine's X-affordability
/// authority priced for a bare `{X}` (CR 107.3a), which counts every untapped
/// source's real yield and the floating pool — never less than the plain
/// count of untapped mana sources. It is a board-wide sweep, so callers reach
/// it only once the damage alone could already be lethal.
pub(super) fn mana_capacity(state: &GameState, ai_player: PlayerId) -> u32 {
    let bare_x = ManaCost::Cost {
        shards: vec![ManaCostShard::X],
        generic: 0,
    };
    crate::zone_eval::available_mana(state, ai_player)
        .max(max_x_value(state, ai_player, &bare_x, None))
}

/// Whether the AI holds anything that could take life from `opponent` once
/// the stack settles: a priced source, a spell or ability it already has on
/// the stack (CR 405.1), every spell it has a route to cast from any zone
/// (hand, command zone, and graveyard or exile permissions such as flashback,
/// CR 702.34a), and the activated abilities of its permanents.
///
/// This is deliberately STRUCTURAL — it asks whether an instruction can reach
/// the opponent at all, never how much it would take. Before the stack
/// resolves no amount bounds the settled position: CR 608.2h reads a
/// quantity only when its effect is applied, so earlier stack work can change
/// it (a Krenko activation adding the Goblins a pending Goblin War Strike
/// counts); a resolving spell can reach a zone it is cast from again
/// (CR 608.2n + CR 702.34a); repetition and alternative branches decide how
/// many times an instruction runs; and the opponent's own stack work can cost
/// them life. Only the reducer's settlement reads those, so this gate decides
/// only whether that settlement is worth simulating.
pub(super) fn holds_reach(
    damage: &mut CombatDamageForecast<'_>,
    ai_player: PlayerId,
    opponent: PlayerId,
    priced: &[ReachSource],
) -> bool {
    let state = damage.original();
    if !priced.is_empty() {
        return true;
    }
    let ai_stack = || {
        state
            .stack
            .iter()
            .filter(move |entry| entry.controller == ai_player)
    };
    if ai_stack().any(|entry| {
        let trigger_event = match &entry.kind {
            StackEntryKind::TriggeredAbility { trigger_event, .. } => trigger_event.as_ref(),
            _ => None,
        };
        entry.ability().is_some_and(|ability| {
            resolved_reaches(damage, ai_player, opponent, ability, trigger_event)
        })
    }) {
        return true;
    }
    let castable = spell_objects_available_to_cast(state, ai_player).into_iter();
    let battlefield = state.battlefield.iter().copied().filter(|object_id| {
        state
            .objects
            .get(object_id)
            .is_some_and(|object| object.controller == ai_player)
    });
    let on_stack = ai_stack().map(|entry| entry.source_id);
    let mut seen: HashSet<ObjectId> = HashSet::new();
    castable
        .chain(battlefield)
        .chain(on_stack)
        .filter(|object_id| seen.insert(*object_id))
        .filter_map(|object_id| state.objects.get(&object_id))
        .any(|object| object_reaches(damage, ai_player, opponent, object))
}

/// Whether anything `object` can do — its spell, any mode of it, or one of its
/// activated abilities — can take life from `opponent`, whatever the amount.
pub(super) fn object_reaches(
    damage: &mut CombatDamageForecast<'_>,
    ai_player: PlayerId,
    opponent: PlayerId,
    object: &GameObject,
) -> bool {
    let mut reaches = |ability: &AbilityDefinition| {
        let mut nodes = Vec::new();
        definition_tree(ability, &mut nodes);
        chain_loss(
            damage,
            ai_player,
            opponent,
            object.id,
            None,
            nodes.into_iter(),
        )
        .reaches
    };
    modal_spell_mode_ability_refs(object).any(&mut reaches)
        || object.abilities.iter().any(|ability| {
            ability.kind == AbilityKind::Activated && !is_mana_ability(ability) && reaches(ability)
        })
}

/// CR 602.2b: an ability whose only cost is mana, with no activation limit,
/// can be activated again for as long as the mana lasts.
fn is_repeatable(ability: &AbilityDefinition) -> bool {
    ability.cost_categories() == [CostCategory::ManaOnly]
        && activation_mana(ability).mana_value() > 0
        && ability.activation_restrictions.is_empty()
}

/// Price an issued cast: a burn spell directly, or a permanent whose own
/// activated ability deals the damage once it resolves.
fn cast_source(
    damage: &mut CombatDamageForecast<'_>,
    ai_player: PlayerId,
    opponent: PlayerId,
    action: &GameAction,
    object_id: ObjectId,
) -> Option<ReachSource> {
    let state = damage.original();
    let object = state.objects.get(&object_id)?;
    if let Some(spell) = spell_reach(damage, ai_player, opponent, object) {
        let order = if spell.loss.opponent.per_x > 0 {
            StepOrder::ScalesWithX
        } else if is_instant_speed(state, object) {
            StepOrder::InstantSpeed
        } else {
            StepOrder::SorcerySpeed
        };
        return Some(ReachSource {
            steps: vec![LineStep {
                action: action.clone(),
                mode: spell.mode,
                x: None,
                casting_option: None,
            }],
            loss: spell.loss,
            commitment: ManaCommitment::Cast {
                object_id,
                extra: spell.mode_cost,
            },
            order,
        });
    }

    let follow_up = permanent_follow_up(damage, ai_player, opponent, object)?;
    let order = if is_instant_speed(state, object) {
        StepOrder::InstantSpeed
    } else {
        StepOrder::SorcerySpeed
    };
    Some(ReachSource {
        steps: vec![
            LineStep {
                action: action.clone(),
                mode: None,
                x: None,
                casting_option: None,
            },
            LineStep {
                action: GameAction::ActivateAbility {
                    source_id: object_id,
                    ability_index: follow_up.ability_index,
                    payment_mode: engine::types::game_state::CastPaymentMode::Auto,
                },
                mode: None,
                x: None,
                casting_option: None,
            },
        ],
        loss: follow_up.loss,
        commitment: ManaCommitment::Cast {
            object_id,
            extra: follow_up.mana,
        },
        order,
    })
}

/// Price an issued activation. A mana-only cost with no activation limit can
/// be paid again as long as mana lasts, so it is offered once per remaining
/// activation the search's loop guard would still admit this turn.
fn push_activation_sources(
    damage: &mut CombatDamageForecast<'_>,
    ai_player: PlayerId,
    opponent: PlayerId,
    action: &GameAction,
    source_id: ObjectId,
    ability_index: usize,
    sources: &mut Vec<ReachSource>,
) {
    let state = damage.original();
    let Some(object) = state.objects.get(&source_id) else {
        return;
    };
    let Some(ability) = object.abilities.get(ability_index) else {
        return;
    };
    if is_mana_ability(ability) {
        return;
    }
    let loss = ability_loss(damage, ai_player, opponent, object, ability);
    if loss.opponent.is_zero() {
        return;
    }
    let mana = activation_mana(ability);
    let order = if loss.opponent.per_x > 0 {
        StepOrder::ScalesWithX
    } else {
        StepOrder::Activation
    };
    let copies = if is_repeatable(ability) && order != StepOrder::ScalesWithX {
        // CR 602.5c: fold the per-acquisition budget; an unresolvable slot
        // reads a missing entry as count 0.
        let used = ability_usage_key(state, source_id, ability_index)
            .as_ref()
            .and_then(|key| state.activated_abilities_this_turn.get(key).copied())
            .unwrap_or(0);
        MAX_ACTIVATIONS_PER_SOURCE_PER_TURN
            .saturating_sub(used)
            .max(1)
    } else {
        1
    };
    for _ in 0..copies {
        sources.push(ReachSource {
            steps: vec![LineStep {
                action: action.clone(),
                mode: None,
                x: None,
                casting_option: None,
            }],
            loss,
            commitment: ManaCommitment::Activation(mana.clone()),
            order,
        });
    }
}

/// A spell's resolution reach and, for a modal spell, the mode that gets it.
struct SpellReach {
    loss: LifeLoss,
    mode: Option<usize>,
    /// CR 702.172a: a Spree mode's additional cost.
    mode_cost: ManaCost,
}

/// What resolving `object` as a spell takes from `opponent`. A modal spell is
/// priced by its single most damaging mode (CR 700.2a); one that must choose
/// more than one mode is left to ordinary scoring.
fn spell_reach(
    damage: &mut CombatDamageForecast<'_>,
    ai_player: PlayerId,
    opponent: PlayerId,
    object: &GameObject,
) -> Option<SpellReach> {
    let modes: Vec<&AbilityDefinition> = modal_spell_mode_ability_refs(object).collect();
    match &object.modal {
        None => {
            // CR 608.2c: a non-modal spell follows its one spell ability's
            // instructions in order.
            let [ability] = modes[..] else {
                return None;
            };
            let loss = ability_loss(damage, ai_player, opponent, object, ability);
            (!loss.opponent.is_zero()).then(|| SpellReach {
                loss,
                mode: None,
                mode_cost: ManaCost::zero(),
            })
        }
        Some(modal) if modal.min_choices <= 1 => modes
            .iter()
            .enumerate()
            .map(|(index, ability)| {
                (
                    index,
                    ability_loss(damage, ai_player, opponent, object, ability),
                )
            })
            .filter(|(_, loss)| !loss.opponent.is_zero())
            .max_by(|(left_index, left), (right_index, right)| {
                (left.opponent.per_x, left.opponent.fixed)
                    .cmp(&(right.opponent.per_x, right.opponent.fixed))
                    .then_with(|| right.controller.fixed.cmp(&left.controller.fixed))
                    .then_with(|| right_index.cmp(left_index))
            })
            .map(|(index, loss)| SpellReach {
                loss,
                mode: Some(index),
                mode_cost: modal
                    .mode_costs
                    .get(index)
                    .cloned()
                    .unwrap_or_else(ManaCost::zero),
            }),
        Some(_) => None,
    }
}

/// A permanent's activated damage ability usable as soon as the permanent
/// resolves.
struct FollowUp {
    ability_index: usize,
    loss: LifeLoss,
    mana: ManaCost,
}

/// The best activated ability of a permanent card that its controller can
/// activate right after casting it, with no resource but mana and the
/// permanent itself: mana, tapping it, sacrificing it, or loyalty. A creature
/// that must tap needs haste (CR 302.6).
fn permanent_follow_up(
    damage: &mut CombatDamageForecast<'_>,
    ai_player: PlayerId,
    opponent: PlayerId,
    object: &GameObject,
) -> Option<FollowUp> {
    let state = damage.original();
    // CR 110.4: only a permanent card stays around to activate afterwards.
    let core = &object.card_types.core_types;
    if core
        .iter()
        .any(|kind| matches!(kind, CoreType::Instant | CoreType::Sorcery | CoreType::Land))
    {
        return None;
    }
    let is_creature = core.contains(&CoreType::Creature);
    let hasty = object_has_effective_keyword_kind(state, object.id, KeywordKind::Haste);
    object
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, ability)| ability.kind == AbilityKind::Activated && !is_mana_ability(ability))
        .filter(|(_, ability)| {
            let categories = ability.cost_categories();
            categories.iter().all(|category| match category {
                CostCategory::ManaOnly | CostCategory::PaysLoyalty => true,
                CostCategory::TapsSelf => !is_creature || hasty,
                // CR 701.21a: the permanent itself is the only one sacrificed.
                CostCategory::SacrificesPermanent => ability
                    .cost
                    .as_ref()
                    .is_some_and(AbilityCost::sacrifices_only_source),
                _ => false,
            })
        })
        .map(|(ability_index, ability)| FollowUp {
            ability_index,
            loss: ability_loss(damage, ai_player, opponent, object, ability),
            mana: activation_mana(ability),
        })
        .filter(|follow_up| !follow_up.loss.opponent.is_zero())
        .max_by(|left, right| {
            (left.loss.opponent.per_x, left.loss.opponent.fixed)
                .cmp(&(right.loss.opponent.per_x, right.loss.opponent.fixed))
                .then_with(|| right.mana.mana_value().cmp(&left.mana.mana_value()))
        })
}

/// CR 602.2b: the mana an activation commits, from the engine's cost-leg
/// extractor.
fn activation_mana(ability: &AbilityDefinition) -> ManaCost {
    ability
        .cost
        .as_ref()
        .and_then(extract_mana_leg)
        .map(|(mana, _)| mana)
        .unwrap_or_else(ManaCost::zero)
}

/// CR 117.1a: an instant, or a spell with flash (CR 702.8a), can be cast
/// whenever its controller has priority.
fn is_instant_speed(state: &GameState, object: &GameObject) -> bool {
    object.card_types.core_types.contains(&CoreType::Instant)
        || object_has_effective_keyword_kind(state, object.id, KeywordKind::Flash)
}

/// A chain's life loss and AI life gain, and whether any of its instructions
/// can take life from the opponent at all — whatever the amount, and even when
/// the amount could not be read.
struct ChainLoss {
    loss: LifeLoss,
    reaches: bool,
}

/// Where the amounts of one chain instruction are read from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AmountContext {
    /// A printed definition priced before it is cast or activated: a bare X is
    /// worth one point per mana announced for it (CR 107.3a), and anything else
    /// must be readable from the source's present context.
    Printed,
    /// Work already on the stack (CR 405.1). CR 608.2h: its amounts are read
    /// only when its effect is applied, after everything above it resolves,
    /// so none is read here — the walk answers only whether it reaches.
    Pending,
}

/// One instruction of an effect chain, as the pricing walk reads it — shared
/// by a card's printed definition and a stack entry's resolved ability.
struct ChainNode<'a> {
    effect: &'a Effect,
    player_scope: Option<&'a PlayerFilter>,
    context: AmountContext,
    /// CR 608.2c: the instruction runs a number of times decided as it
    /// resolves ("for each red card exiled this way"), so one run's amount
    /// is not what it takes.
    repeats: bool,
}

/// Life each side loses when `ability` (and its unconditional sub-ability
/// chain) resolves with `opponent` chosen for its player target.
fn ability_loss(
    damage: &mut CombatDamageForecast<'_>,
    ai_player: PlayerId,
    opponent: PlayerId,
    source: &GameObject,
    ability: &AbilityDefinition,
) -> LifeLoss {
    let nodes = successors(Some(ability), |node| node.sub_ability.as_deref()).map(definition_node);
    chain_loss(damage, ai_player, opponent, source.id, None, nodes).loss
}

fn definition_node(node: &AbilityDefinition) -> ChainNode<'_> {
    ChainNode {
        effect: &node.effect,
        player_scope: node.player_scope.as_ref(),
        context: AmountContext::Printed,
        repeats: node.repeat_for.is_some() || node.repeat_until.is_some(),
    }
}

/// Every instruction of a printed definition — its sub-ability chain and every
/// alternative (`else`) branch along it (CR 608.2c), in written order.
fn definition_tree<'a>(node: &'a AbilityDefinition, out: &mut Vec<ChainNode<'a>>) {
    out.push(definition_node(node));
    if let Some(sub) = node.sub_ability.as_deref() {
        definition_tree(sub, out);
    }
    if let Some(other) = node.else_ability.as_deref() {
        definition_tree(other, out);
    }
}

/// Every instruction of a stack entry's resolved ability, including every
/// alternative branch along its chain (CR 608.2c).
fn resolved_tree<'a>(node: &'a ResolvedAbility, out: &mut Vec<ChainNode<'a>>) {
    out.push(ChainNode {
        effect: &node.effect,
        player_scope: node.player_scope.as_ref(),
        context: AmountContext::Pending,
        repeats: node.repeat_for.is_some() || node.repeat_until.is_some(),
    });
    if let Some(sub) = node.sub_ability.as_deref() {
        resolved_tree(sub, out);
    }
    if let Some(other) = node.else_ability.as_deref() {
        resolved_tree(other, out);
    }
}

/// Whether a spell or ability already on the stack can take life from
/// `opponent` when it resolves (CR 608.2).
pub(super) fn resolved_reaches(
    damage: &mut CombatDamageForecast<'_>,
    ai_player: PlayerId,
    opponent: PlayerId,
    ability: &ResolvedAbility,
    trigger_event: Option<&GameEvent>,
) -> bool {
    let mut nodes = Vec::new();
    resolved_tree(ability, &mut nodes);
    chain_loss(
        damage,
        ai_player,
        opponent,
        ability.source_id,
        trigger_event,
        nodes.into_iter(),
    )
    .reaches
}

/// Life each side loses, and the AI gains, when a chain of instructions from
/// `source_id` resolves with `opponent` chosen for its player target.
///
/// One targeted amount is counted — the largest — since a single target slot
/// is all the line driver aims at the opponent; non-targeted recipients
/// ("each player", "each opponent") add on top. An amount this walk cannot
/// read — pending work, a repeated instruction, damage dealt by an object
/// other than the source, a context it cannot resolve — is not counted, but
/// the instruction still marks the chain as reaching the opponent.
fn chain_loss<'a>(
    damage: &mut CombatDamageForecast<'_>,
    ai_player: PlayerId,
    opponent: PlayerId,
    source_id: ObjectId,
    trigger_event: Option<&GameEvent>,
    nodes: impl Iterator<Item = ChainNode<'a>>,
) -> ChainLoss {
    let state = damage.original();
    // CR 120.3a + CR 120.3b: each recipient can take a different damage result.
    // An exhausted probe cannot establish opponent life loss. Retain possible
    // self-damage when pricing a line whose controller must survive.
    // CR 702.16e: protection prevents damage from a source with the stated quality.
    let damage_reaches_opponent = |damage: &mut CombatDamageForecast<'_>| {
        !player_protection_from(state, opponent, Some(source_id))
            && damage.results_in_counters(source_id, &TargetRef::Player(opponent), None)
                == Some(false)
    };
    // CR 702.15b: damage from a lifelink source gains its controller life.
    let lifelink = object_has_effective_keyword_kind(state, source_id, KeywordKind::Lifelink);
    let targetable = |filter: &TargetFilter| {
        player_matches_target_filter_in_state(
            state,
            filter,
            opponent,
            Some(ai_player),
            Some(source_id),
        ) && player_is_legal_target(state, opponent, source_id, ai_player)
    };
    let in_scope = |scope: &PlayerFilter, player: PlayerId| match scope {
        // CR 120.3 + CR 603.2c: mirrors `deal_damage.rs`'s `OpponentOtherThanTriggering`
        // authority — excludes the triggering opponent carried by a pending trigger
        // entry, falling back to `matches_player_scope` when no trigger event is in scope.
        PlayerFilter::OpponentOtherThanTriggering => {
            if let Some(event) = trigger_event {
                matches_player_scope(state, player, &PlayerFilter::Opponent, ai_player, source_id)
                    && extract_player_from_event(event, state).is_none_or(|tp| tp != player)
            } else {
                matches_player_scope(state, player, scope, ai_player, source_id)
            }
        }
        _ => matches_player_scope(state, player, scope, ai_player, source_id),
    };
    let read = |amount: &QuantityExpr, node: &ChainNode<'_>| match node.context {
        AmountContext::Printed if !node.repeats => {
            linear_amount(state, ai_player, source_id, amount)
        }
        AmountContext::Printed | AmountContext::Pending => None,
    };
    let mut targeted = Linear::default();
    let mut loss = LifeLoss::default();
    let mut reaches = false;
    let mut declared_target = None;

    for node in nodes {
        match node.effect {
            // CR 115.1: the slot that a later `PlayerFilter::TargetPlayer` reads.
            Effect::TargetOnly { target } => declared_target = Some(target),
            // CR 120.3a: damage dealt to a player costs that player that much
            // life. A `damage_source` override makes some other object the
            // source (CR 120.3), whose characteristics are not priced here.
            Effect::DealDamage {
                amount,
                target,
                damage_source: None,
                ..
            } if damage_reaches_opponent(damage) && targetable(target) => {
                reaches = true;
                if lifelink {
                    loss.controller_gain = Gain::Unread;
                }
                if let Some(amount) = read(amount, &node) {
                    targeted = targeted.max(amount);
                }
            }
            // CR 120.7: another object is the source of this damage (Soul's
            // Fire: "target creature you control deals damage …"), so its
            // amount and its source's characteristics are not this walk's to
            // read.
            Effect::DealDamage {
                target,
                damage_source: Some(_),
                ..
            } if targetable(target) => {
                reaches = true;
                loss.controller_gain = Gain::Unread;
            }
            // CR 608.2f + CR 120.3a: one event for the target and the creatures on that side
            // (Flame Wave: "4 damage to target player or planeswalker and each creature that
            // player or that planeswalker's controller controls"). Its player is the target, so
            // this is a targeted amount and never lands on the AI.
            Effect::DamageAll { amount, .. }
                if target_player_sweep_amount(node.effect).is_some() =>
            {
                if damage_reaches_opponent(damage) && declared_target.is_some_and(targetable) {
                    reaches = true;
                    if lifelink {
                        loss.controller_gain = Gain::Unread;
                    }
                    if let Some(amount) = read(amount, &node) {
                        targeted = targeted.max(amount);
                    }
                }
            }
            Effect::DamageAll {
                player_filter: Some(player_filter),
                damage_source: Some(_),
                ..
            }
            | Effect::DamageEachPlayer {
                player_filter,
                damage_source: Some(_),
                ..
            } => {
                if in_scope(player_filter, opponent) {
                    reaches = true;
                    loss.controller_gain = Gain::Unread;
                }
            }
            Effect::DamageEachPlayer {
                amount,
                player_filter,
                damage_source: None,
            }
            | Effect::DamageAll {
                amount,
                player_filter: Some(player_filter),
                damage_source: None,
                ..
            } => {
                let hits_opponent =
                    in_scope(player_filter, opponent) && damage_reaches_opponent(damage);
                let hits_controller = in_scope(player_filter, ai_player);
                reaches |= hits_opponent;
                if lifelink && (hits_opponent || hits_controller) {
                    loss.controller_gain = Gain::Unread;
                }
                if let Some(amount) = read(amount, &node) {
                    if hits_opponent {
                        loss.opponent = loss.opponent.plus(amount);
                    }
                    if hits_controller
                        && damage.results_in_counters(
                            source_id,
                            &TargetRef::Player(ai_player),
                            None,
                        ) != Some(true)
                    {
                        loss.controller = loss.controller.plus(amount);
                    }
                }
            }
            // CR 119.3: life loss — not damage, so protection and infect do
            // not stop it.
            Effect::LoseLife {
                amount,
                target: Some(target),
            } if targetable(target) => {
                reaches = true;
                if let Some(amount) = read(amount, &node) {
                    targeted = targeted.max(amount);
                }
            }
            Effect::LoseLife {
                amount,
                target: None,
            } => {
                // "Each opponent loses N life" iterates its player scope, each
                // player losing in turn; without a scope or target, the
                // controller loses it.
                let (hits_opponent, hits_controller) = match node.player_scope {
                    Some(scope) => (in_scope(scope, opponent), in_scope(scope, ai_player)),
                    None => (false, true),
                };
                reaches |= hits_opponent;
                if let Some(amount) = read(amount, &node) {
                    if hits_opponent {
                        loss.opponent = loss.opponent.plus(amount);
                    }
                    if hits_controller {
                        loss.controller = loss.controller.plus(amount);
                    }
                }
            }
            // CR 119.3: life gained. The AI is the recipient when the
            // instruction names its controller — inside a player scope, the
            // player it is iterating. A targeted recipient is aimed at the
            // opponent by the driver; any other recipient is not resolved
            // here, so the gain is left unread.
            Effect::GainLife { amount, player } => {
                let to_ai = match (player, node.player_scope) {
                    (TargetFilter::Controller, None) => Some(true),
                    (TargetFilter::Controller, Some(scope)) => Some(in_scope(scope, ai_player)),
                    _ => None,
                };
                let gain = match to_ai {
                    Some(false) => Gain::default(),
                    Some(true) => read(amount, &node).map_or(Gain::Unread, Gain::Read),
                    None => Gain::Unread,
                };
                loss.controller_gain = loss.controller_gain.plus(gain);
            }
            effect if changes_life_unpriced(effect) => {
                reaches = true;
                loss.controller_gain = Gain::Unread;
            }
            _ => {}
        }
    }
    loss.opponent = loss.opponent.plus(targeted);
    ChainLoss { loss, reaches }
}

/// Instructions that can change a player's life total — or put more spells on
/// the stack that might — through a route the pricing walk does not model:
/// per-source damage (CR 120.1), already-replaced damage, life totals set,
/// exchanged or redistributed (CR 119.5, CR 701.12), a player losing outright
/// (CR 104.3e), and copies or casts of further spells (CR 707.10, CR 601.2).
/// Pending work containing any of them is not priced.
fn changes_life_unpriced(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::EachDealsDamageEqualToPower { .. }
            | Effect::EachSourceDealsDamage { .. }
            | Effect::ApplyPostReplacementDamage { .. }
            | Effect::ResumeDamageBatch { .. }
            | Effect::SetLifeTotal { .. }
            | Effect::ExchangeLifeWithStat { .. }
            | Effect::ExchangeLifeTotals { .. }
            | Effect::RedistributeLifeTotals
            | Effect::LoseTheGame { .. }
            | Effect::CopySpell { .. }
            | Effect::EpicCopy { .. }
            | Effect::CastCopyOfCard { .. }
            | Effect::CastFromZone { .. }
            | Effect::FreeCastFromZones { .. }
            | Effect::MiracleCast { .. }
            | Effect::MadnessCast { .. }
    )
}

/// Resolve a damage or life-loss amount: a bare `X` prices per announced point
/// (CR 107.3a); anything else must be resolvable from the source's present
/// context, otherwise the effect is not priced at all.
fn linear_amount(
    state: &GameState,
    ai_player: PlayerId,
    source_id: ObjectId,
    amount: &QuantityExpr,
) -> Option<Linear> {
    if amount.contains_x() {
        return matches!(
            amount,
            QuantityExpr::Ref {
                qty: QuantityRef::Variable { .. }
            }
        )
        .then_some(Linear { fixed: 0, per_x: 1 });
    }
    try_resolve_quantity_in_source_context(state, amount, ai_player, source_id).map(|value| {
        Linear {
            fixed: value.max(0) as u32,
            per_x: 0,
        }
    })
}

fn x_shard_count(cost: &ManaCost) -> u32 {
    match cost {
        ManaCost::Cost { shards, .. } => shards
            .iter()
            .filter(|shard| matches!(shard, ManaCostShard::X))
            .count() as u32,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::game::combat::AttackTarget;
    use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
    use engine::types::format::FormatConfig;
    use engine::types::game_state::WaitingFor;
    use engine::types::keywords::Keyword;
    use engine::types::mana::{ManaType, ManaUnit};
    use engine::types::phase::Phase;

    const P2: PlayerId = PlayerId(2);

    const INGRIS_ORACLE: &str = "Flying\n\
Whenever a creature you control attacks, that creature deals 1 damage to each opponent.\n\
{4}: Create a 2/2 colorless Wizard Soldier creature token named Cadet. Then creatures you control gain haste until end of turn.";

    const SEHTS_TIGER_ORACLE: &str = "Flash (You may cast this spell any time you could cast an instant.)\n\
When this creature enters, you gain protection from the color of your choice until end of turn. (You can't be targeted, dealt damage, or enchanted by anything of the chosen color.)";

    const GUTTERSNIPE_ORACLE: &str =
        "Whenever you cast an instant or sorcery spell, this creature deals 2 damage to each opponent.";

    const OPT_ORACLE: &str = "Scry 1.\nDraw a card.";

    const FLAME_WAVE: &str = "Flame Wave deals 4 damage to target player or planeswalker and each creature that player or that planeswalker's controller controls.";

    const LEYLINE_OF_SANCTITY: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\n\
You have hexproof. (You can't be the target of spells or abilities your opponents control.)";

    const KEDISS_ORACLE: &str = "Whenever a commander you control deals combat damage to an opponent, it deals that much damage to each other opponent.\n\
Partner (You can have two commanders if both have partner.)";

    fn mana_units(types: &[ManaType]) -> Vec<ManaUnit> {
        types
            .iter()
            .map(|&mt| ManaUnit::new(mt, ObjectId(0), false, vec![]))
            .collect()
    }

    fn drive_to_declare_attackers(runner: &mut GameRunner) {
        for _ in 0..64 {
            match runner.state().waiting_for {
                WaitingFor::DeclareAttackers { .. } => return,
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority to DeclareAttackers");
                }
                ref other => panic!("expected Priority or DeclareAttackers, got {other:?}"),
            }
        }
        panic!("did not reach DeclareAttackers");
    }

    fn pass_priority_until(runner: &mut GameRunner, target_player: PlayerId) {
        for _ in 0..16 {
            match runner.state().waiting_for {
                WaitingFor::Priority { player } if player == target_player => return,
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority to target player");
                }
                ref other => panic!("expected Priority for P{}, got {other:?}", target_player.0),
            }
        }
        panic!("did not reach priority for P{}", target_player.0);
    }

    /// CR 120.7 + CR 702.16e: With opponent P1 protected from Red via printed
    /// **Seht's Tiger**:
    /// - A pending **Ingris Stingerquill** (`{B}{R}{R}`) non-self `DamageEachPlayer`
    ///   trigger (`damage_source: Some(TriggeringSource)`) still reports reach
    ///   (`holds_reach == true`) and leaves `controller_gain` `Unread` because the
    ///   attacking creature, not red Ingris, is the damage source.
    /// - Paired control: a pending **Guttersnipe** (`{2}{R}`) self-sourced
    ///   `DamageEachPlayer` trigger (`damage_source: None`) under the exact same
    ///   Seht's Tiger protection from Red reports `holds_reach == false` and
    ///   `Gain::Read(0)`.
    #[test]
    fn ingris_non_self_damage_each_player_ignores_sehts_tiger_host_protection_vs_guttersnipe() {
        // (1) Ingris Stingerquill pending trigger against Seht's Tiger (Red).
        {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let ingris = scenario
                .add_creature(P0, "Ingris Stingerquill", 1, 4)
                .as_legendary()
                .with_subtypes(vec!["Elder", "Sphinx"])
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Black, ManaCostShard::Red, ManaCostShard::Red],
                    generic: 0,
                })
                .from_oracle_text_with_keywords(&["Flying"], INGRIS_ORACLE)
                .id();
            let bears = scenario
                .add_creature(P0, "Grizzly Bears", 2, 2)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Green],
                    generic: 1,
                })
                .id();
            let seht = scenario
                .add_creature_to_hand(P1, "Seht's Tiger", 3, 3)
                .with_subtypes(vec!["Cat"])
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::White, ManaCostShard::White],
                    generic: 2,
                })
                .from_oracle_text_with_keywords(&["Flash"], SEHTS_TIGER_ORACLE)
                .id();
            scenario.with_mana_pool(
                P1,
                mana_units(&[
                    ManaType::Colorless,
                    ManaType::Colorless,
                    ManaType::White,
                    ManaType::White,
                ]),
            );

            let mut runner = scenario.build();
            pass_priority_until(&mut runner, P1);
            runner.cast(seht).choose_option("Red").resolve();
            assert!(
                player_protection_from(runner.state(), P1, Some(ingris)),
                "reach-guard: Seht's Tiger protection from Red blocks red/black Ingris itself"
            );

            drive_to_declare_attackers(&mut runner);
            runner
                .declare_attackers(&[(bears, AttackTarget::Player(P1))])
                .expect("declare Grizzly Bears");
            assert_eq!(
                runner.state().stack.len(),
                1,
                "reach-guard: Ingris's attack trigger is pending on the stack"
            );

            assert!(
                holds_reach(&mut CombatDamageForecast::new(runner.state()), P0, P1, &[]),
                "non-self Ingris DamageEachPlayer must remain reachable despite P1's protection from Red"
            );
            let pending = runner.state().stack[0]
                .ability()
                .expect("Ingris trigger carries resolved ability");
            let mut nodes = Vec::new();
            resolved_tree(pending, &mut nodes);
            let result = chain_loss(
                &mut CombatDamageForecast::new(runner.state()),
                P0,
                P1,
                pending.source_id,
                None,
                nodes.into_iter(),
            );
            assert!(result.reaches);
            assert_eq!(
                result.loss.controller_gain,
                Gain::Unread,
                "non-self DamageEachPlayer must leave controller_gain unread because attacker lifelink is unknown"
            );
        }

        // (2) Paired control: Guttersnipe ({2}{R}, damage_source: None) under Seht's Tiger (Red).
        {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let guttersnipe = scenario
                .add_creature(P0, "Guttersnipe", 2, 2)
                .with_subtypes(vec!["Goblin", "Shaman"])
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Red],
                    generic: 2,
                })
                .from_oracle_text(GUTTERSNIPE_ORACLE)
                .id();
            let opt = scenario
                .add_spell_to_hand(P0, "Opt", true)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Blue],
                    generic: 0,
                })
                .from_oracle_text(OPT_ORACLE)
                .id();
            scenario.add_card_to_library_top(P0, "Island");
            let seht = scenario
                .add_creature_to_hand(P1, "Seht's Tiger", 3, 3)
                .with_subtypes(vec!["Cat"])
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::White, ManaCostShard::White],
                    generic: 2,
                })
                .from_oracle_text_with_keywords(&["Flash"], SEHTS_TIGER_ORACLE)
                .id();
            scenario.with_mana_pool(P0, mana_units(&[ManaType::Blue]));
            scenario.with_mana_pool(
                P1,
                mana_units(&[
                    ManaType::Colorless,
                    ManaType::Colorless,
                    ManaType::White,
                    ManaType::White,
                ]),
            );

            let mut runner = scenario.build();
            pass_priority_until(&mut runner, P1);
            runner.cast(seht).choose_option("Red").resolve();
            assert!(
                player_protection_from(runner.state(), P1, Some(guttersnipe)),
                "reach-guard: Seht's Tiger protection from Red blocks red Guttersnipe"
            );

            pass_priority_until(&mut runner, P0);
            runner.cast(opt).commit();
            let trigger_entry = runner
                .state()
                .stack
                .iter()
                .find(|entry| entry.source_id == guttersnipe)
                .expect("reach-guard: Guttersnipe trigger is pending on the stack");
            let pending = trigger_entry
                .ability()
                .expect("Guttersnipe trigger carries resolved ability");

            assert!(
                !holds_reach(&mut CombatDamageForecast::new(runner.state()), P0, P1, &[]),
                "control: self-sourced Guttersnipe DamageEachPlayer is blocked by protection from Red"
            );
            let mut nodes = Vec::new();
            resolved_tree(pending, &mut nodes);
            let result = chain_loss(
                &mut CombatDamageForecast::new(runner.state()),
                P0,
                P1,
                pending.source_id,
                None,
                nodes.into_iter(),
            );
            assert!(!result.reaches);
            assert_eq!(result.loss.controller_gain, Gain::Read(Linear::default()));
        }
    }

    /// CR 120.3 + CR 603.2c (Kediss, Emberclaw Familiar): a pending Kediss trigger
    /// uses `PlayerFilter::OpponentOtherThanTriggering`. Threading the pending stack
    /// entry's `trigger_event` into `chain_loss` ensures:
    /// 1. In a 3-player game where P0's commander dealt combat damage to P1,
    ///    `holds_reach(P0, P2)` is `true` while `holds_reach(P0, P1)` is `false`.
    /// 2. In a 2-player duel where P0's commander dealt combat damage to P1,
    ///    `holds_reach(P0, P1)` is `false` (empty recipient set).
    #[test]
    fn kediss_pending_trigger_respects_opponent_other_than_triggering_scope() {
        let drive_to_kediss_stack_trigger = |num_players: u8, seed: u64| -> GameRunner {
            let mut scenario =
                GameScenario::new_with_format(FormatConfig::commander(), num_players, seed);
            scenario.at_phase(Phase::PreCombatMain);

            let _kediss = scenario
                .add_creature(P0, "Kediss, Emberclaw Familiar", 1, 1)
                .as_legendary()
                .with_subtypes(vec!["Elemental", "Lizard"])
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Red],
                    generic: 1,
                })
                .from_oracle_text_with_keywords(&["Partner"], KEDISS_ORACLE)
                .id();
            let commander = scenario
                .add_creature(P0, "Grizzly Bears", 2, 2)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Green],
                    generic: 1,
                })
                .id();

            let mut runner = scenario.build();
            runner
                .state_mut()
                .objects
                .get_mut(&commander)
                .expect("commander exists")
                .is_commander = true;

            drive_to_declare_attackers(&mut runner);
            runner
                .declare_attackers(&[(commander, AttackTarget::Player(P1))])
                .expect("declare commander attacking P1");

            // Advance through unblocked combat damage and stop as soon as Kediss's
            // trigger sits on the stack.
            for _ in 0..32 {
                if !runner.state().stack.is_empty() {
                    return runner;
                }
                match runner.state().waiting_for.clone() {
                    WaitingFor::Priority { .. } => {
                        runner.act(GameAction::PassPriority).expect("pass priority");
                    }
                    WaitingFor::DeclareBlockers { .. } => {
                        runner
                            .act(GameAction::DeclareBlockers {
                                assignments: vec![],
                            })
                            .expect("declare no blockers");
                    }
                    other => panic!("unexpected prompt before Kediss trigger: {other:?}"),
                }
            }
            panic!("Kediss trigger never reached the stack");
        };

        // (1) 3-player game: commander hit P1 -> Kediss reaches P2, NOT P1.
        let three_player = drive_to_kediss_stack_trigger(3, 71);
        assert_eq!(three_player.state().stack.len(), 1);
        assert!(
            holds_reach(
                &mut CombatDamageForecast::new(three_player.state()),
                P0,
                P2,
                &[]
            ),
            "Kediss pending trigger from combat damage to P1 must reach other opponent P2"
        );
        assert!(
            !holds_reach(&mut CombatDamageForecast::new(three_player.state()), P0, P1, &[]),
            "Kediss pending trigger from combat damage to P1 must NOT claim reach on triggering opponent P1"
        );

        // (2) 2-player duel: commander hit P1 -> no other opponent exists, so reach is false.
        let two_player = drive_to_kediss_stack_trigger(2, 72);
        assert_eq!(two_player.state().stack.len(), 1);
        assert!(
            !holds_reach(
                &mut CombatDamageForecast::new(two_player.state()),
                P0,
                P1,
                &[]
            ),
            "Kediss pending trigger in 2-player duel has empty OpponentOtherThanTriggering scope"
        );
    }

    /// CR 120.3a: Flame Wave takes 4 life from a player it can target, and none from one with hexproof (CR 702.11c)
    /// or if it has infect (CR 120.3b). With lifelink, what the AI gains is left unread (CR 702.15b).
    #[test]
    fn flame_wave_reaches_the_player_it_can_target() {
        let sources = |keyword: Option<Keyword>, opponent_has_hexproof: bool| {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            if opponent_has_hexproof {
                scenario.add_enchantment_from_oracle(
                    P1,
                    "Leyline of Sanctity",
                    LEYLINE_OF_SANCTITY,
                );
            }
            let mut spell =
                scenario.add_spell_to_hand_from_oracle(P0, "Flame Wave", false, FLAME_WAVE);
            spell.with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red; 4],
                generic: 3,
            });
            if let Some(keyword) = keyword {
                spell.with_keyword(keyword);
            }
            let spell = spell.id();
            scenario.with_mana_pool(P0, mana_units(&[ManaType::Red; 7]));
            let runner = scenario.build();
            let state = runner.state();
            let cast = GameAction::CastSpell {
                object_id: spell,
                card_id: state.objects[&spell].card_id,
                targets: Vec::new(),
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            };
            reach_sources(&mut CombatDamageForecast::new(state), P0, P1, &[cast])
        };
        let four = LifeLoss {
            opponent: Linear { fixed: 4, per_x: 0 },
            ..LifeLoss::default()
        };

        let [plain] = &sources(None, false)[..] else {
            panic!("expected one source");
        };
        assert_eq!(plain.loss, four);
        let [lifelink] = &sources(Some(Keyword::Lifelink), false)[..] else {
            panic!("expected one source with lifelink");
        };
        assert_eq!(
            lifelink.loss,
            LifeLoss {
                controller_gain: Gain::Unread,
                ..four
            }
        );
        assert!(sources(None, true).is_empty(), "P1 has hexproof");
        assert!(sources(Some(Keyword::Infect), false).is_empty(), "infect");
    }
}
