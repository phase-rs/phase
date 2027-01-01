#[cfg(test)]
use engine::ai_support::is_pact_payment_ability;
use engine::ai_support::{
    certify_pact_plan, current_target_selection_targets, find_copy_targets, is_pact_payment_cast,
};
use engine::game::casting::pending_cast_cost_with_targets;
use engine::game::combat;
use engine::game::cost_payability::AbilityCostPayability;
use engine::game::effects::draw::can_draw_at_least_one;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::game_object::GameObject;
use engine::game::keywords;
use engine::game::life_safety::{preview_candidate_life_safety, CandidateLifeSafety};
use engine::game::mana_abilities;
use engine::game::object_reads::Reader;
use engine::game::quantity::resolve_quantity;
use engine::game::replacement::{replace_event, ReplacementResult};
#[cfg(test)]
use engine::game::scenario::GameScenario;
#[cfg(test)]
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::targeting::find_legal_targets;
use engine::game::turn_control;
#[cfg(test)]
use engine::types::ability::AbilityCondition;
#[cfg(test)]
use engine::types::ability::DelayedTriggerPlayerBinding;
use engine::types::ability::{
    become_copy_recipient_slot_filter, extract_target_filter_from_effect, AbilityCost,
    AbilityDefinition, AbilityKind, ContinuousModification, DelayedTriggerCondition, Duration,
    Effect, EffectScope, QuantityExpr, ReplacementMode, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
#[cfg(test)]
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, WardCost};
use engine::types::phase::Phase;
use engine::types::proposed_event::ProposedEvent;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

use crate::ability_chain::{collect_scoped_nodes, AbilityScope};
use crate::card_value::intrinsic_value;
use crate::cast_facts::{collect_definition_effects, collect_definition_effects_with, ModeWalk};
use crate::damage_reflection::opponent_creature_reflection_penalty;
use crate::eval::{evaluate_creature, threat_level};
use engine::game::players;

use super::activation::turn_only;
use super::context::PolicyContext;
use super::copy_value::{
    copy_effect_strips_legendary, copy_target_penalties, score_legend_rule_keep,
};
use super::effect_classify::{
    aggregate_player_impact, aura_polarity, effect_polarity, effect_targets_object,
    exact_pending_player_impact, extract_target_filter, filter_admits_creature,
    is_spell_beneficial, lethal_to_creature, targeted_object_impact, targeted_player_impact,
    targets_creatures, EffectPolarity, PLAYER_IMPACT_PREFERENCE_BAND,
};
use super::effect_legs::{
    is_player_graveyard_exile, opponent_wants_card_in_graveyard, slot_reading, slot_targets,
    untaps_one, SlotReading, StealRider,
};
use super::registry::{
    DecisionKind, PolicyId, PolicyReason, PolicySweep, PolicyVerdict, TacticalPolicy, CRITICAL_MAX,
};
use super::removal_lethality;
use super::self_cost::{count_death_triggers_on_board, sacrifice_fires_extra_trigger};
use super::strategy_helpers::{can_pay_ward_cost, ward_cost_against_ai};
use super::x_reference::unconditional_node;
use crate::features::DeckFeatures;
use crate::tactical_gate::cast_may_pay_off_elsewhere;
#[cfg(test)]
use engine::types::game_state::CastPaymentMode;
use engine::types::game_state::GameState;
use engine::types::player::PlayerId;

pub struct AntiSelfHarmPolicy;

// `turn_only` can scale early-game verdicts by 1.3; cap the raw verdict so
// registry-scaled anti-self-harm penalties stay within the critical band.
const ANTI_SELF_HARM_RAW_CRITICAL_CEILING: f64 = CRITICAL_MAX / 1.3;

impl AntiSelfHarmPolicy {
    #[cfg(test)]
    pub fn score(&self, ctx: &PolicyContext<'_>) -> f64 {
        self.score_given(ctx, burn_whiff(ctx))
    }

    fn score_given(&self, ctx: &PolicyContext<'_>, whiff: Option<BurnWhiff>) -> f64 {
        match &ctx.candidate.action {
            GameAction::CastSpell { .. } | GameAction::ActivateAbility { .. } => {
                score_pre_cast(ctx, whiff)
            }
            GameAction::ChooseTarget { target } => target
                .as_ref()
                .map_or(-0.25, |target| score_target_ref(ctx, 0, target)),
            GameAction::SelectTargets { targets } => targets
                .iter()
                .enumerate()
                .map(|(position, target)| score_target_ref(ctx, position, target))
                .sum(),
            GameAction::SelectModes { .. } => score_selected_modes(ctx),
            // Penalise accepting an optional effect whose life cost would kill or nearly kill us.
            GameAction::DecideOptionalEffect { accept: true } => score_optional_effect_accept(ctx),
            GameAction::ChooseLegend { keep } => score_legend_rule_keep(ctx.state, *keep),
            _ => 0.0,
        }
    }
}

impl TacticalPolicy for AntiSelfHarmPolicy {
    fn id(&self) -> PolicyId {
        PolicyId::AntiSelfHarm
    }

    fn decision_kinds(&self) -> &'static [DecisionKind] {
        &[
            DecisionKind::CastSpell,
            DecisionKind::ActivateAbility,
            DecisionKind::ManaPayment,
            DecisionKind::SelectTarget,
        ]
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
        if let CandidateLifeSafety::Unsafe {
            before,
            after,
            committed,
        } = preview_candidate_life_safety(ctx.state, ctx.candidate)
        {
            return PolicyVerdict::reject(
                PolicyReason::new("anti_self_harm_lethal_life_commitment")
                    .with_fact("before", i64::from(before))
                    .with_fact("after", i64::from(after))
                    .with_fact("committed", i64::from(committed)),
            );
        }
        if let Some(reason) = reject_reason(ctx).or_else(|| extra_target_unpayable(ctx, sweep)) {
            return PolicyVerdict::reject(reason);
        }
        let whiff = burn_whiff(ctx);
        if whiff == Some(BurnWhiff::Refuse) {
            return PolicyVerdict::reject(PolicyReason::new("burn_kills_nothing"));
        }

        PolicyVerdict::score(
            self.score_given(ctx, whiff).clamp(
                -ANTI_SELF_HARM_RAW_CRITICAL_CEILING,
                ANTI_SELF_HARM_RAW_CRITICAL_CEILING,
            ),
            PolicyReason::new("anti_self_harm_score"),
        )
    }
}

fn reject_reason(ctx: &PolicyContext<'_>) -> Option<PolicyReason> {
    match &ctx.candidate.action {
        GameAction::CastSpell { .. }
            if is_pact_payment_cast(ctx.state, &ctx.candidate.action)
                && certify_pact_plan(ctx.state, ctx.candidate).is_none() =>
        {
            Some(PolicyReason::new("anti_self_harm_next_upkeep_mana_loss"))
        }
        GameAction::CastSpell { .. } if cast_has_unpayable_self_etb_may_cost(ctx) => {
            Some(PolicyReason::new("anti_self_harm_unpayable_etb_may_cost"))
        }
        GameAction::CastSpell { .. }
            if beneficial_creature_spell_has_no_friendly_recipient(ctx) =>
        {
            Some(PolicyReason::new(
                "anti_self_harm_beneficial_creature_spell_no_friendly_recipient",
            ))
        }
        GameAction::CastSpell { .. } | GameAction::ActivateAbility { .. }
            if grants_extra_turn_then_self_loss(ctx) =>
        {
            Some(PolicyReason::new("anti_self_harm_extra_turn_self_loss"))
        }
        GameAction::ActivateAbility { source_id, .. }
            if graveyard_exile_finds_nothing(ctx, *source_id) =>
        {
            Some(PolicyReason::new("graveyard_exile_finds_nothing"))
        }
        GameAction::ActivateAbility { .. } => harmful_activation_reaches_only_own_board(ctx),
        GameAction::DecideOptionalEffect { accept: true }
            if optional_effect_life_cost_is_lethal(ctx) =>
        {
            Some(PolicyReason::new("anti_self_harm_lethal_life_cost"))
        }
        GameAction::ChooseTarget { target } => target
            .as_ref()
            .and_then(|target| target_reject_reason(ctx, 0, target, slot_reading(ctx, 0, target))),
        GameAction::SelectTargets { targets } => {
            targets.iter().enumerate().find_map(|(position, target)| {
                target_reject_reason(ctx, position, target, slot_reading(ctx, position, target))
            })
        }
        _ => None,
    }
}

/// An activation that only exiles a player's graveyard (Tormod's Crypt), when no opponent
/// has one and none is after a card in a graveyard on the AI's team. Sacrificing
/// `source_id` can itself trigger a payoff (Nihil Spellbomb).
fn graveyard_exile_finds_nothing(ctx: &PolicyContext<'_>, source_id: ObjectId) -> bool {
    let effects = ctx.effects();
    !effects.is_empty()
        && effects.into_iter().all(is_player_graveyard_exile)
        && players::opponents(ctx.state, ctx.ai_player)
            .into_iter()
            .all(|opponent| ctx.state.graveyard_of(opponent).is_empty())
        && !ctx
            .state
            .players
            .iter()
            .any(|player| opponent_wants_card_in_graveyard(ctx, player.id))
        && !sacrifice_fires_extra_trigger(ctx.state, ctx.ai_player, &[source_id], &[])
}

/// What burn that kills none of its legal targets deserves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BurnWhiff {
    /// The damage does nothing: the card is spent for no effect.
    Refuse,
    /// Something else may still make the damage or the cast count.
    Discourage,
}

/// Judges the burn being cast or activated, once per candidate: the damage forecast behind
/// it is the expensive part. `None` when it isn't burn or may kill something.
fn burn_whiff(ctx: &PolicyContext<'_>) -> Option<BurnWhiff> {
    if !matches!(
        ctx.candidate.action,
        GameAction::CastSpell { .. } | GameAction::ActivateAbility { .. }
    ) {
        return None;
    }
    let effects = ctx.effects();
    let is_creature_burn = |effect: &Effect| {
        matches!(effect, Effect::DealDamage { .. })
            && removal_lethality::harms_only_creatures_here(ctx, effect)
    };
    if !effects.iter().any(|effect| is_creature_burn(effect))
        || removal_lethality::may_have_useful_creature_damage(ctx)
    {
        return None;
    }
    let GameAction::CastSpell { object_id, .. } = ctx.candidate.action else {
        return Some(BurnWhiff::Discourage);
    };
    // CR 120.6: damage stays marked for the turn, so combat, another spell on the stack
    // or a second burn spell in hand can finish what this one starts.
    let stands_alone = ctx.state.stack.is_empty()
        && ctx
            .state
            .combat
            .as_ref()
            .is_none_or(|combat| combat.blocker_to_attacker.is_empty())
        && !holds_other_burn(ctx, object_id);
    // "And 2 damage to that creature's controller" (Chandra's Outrage) is never a waste.
    let only_creatures_are_hit = effects.iter().all(|effect| {
        is_creature_burn(effect)
            || matches!(
                effect,
                Effect::DealDamage {
                    target: TargetFilter::ParentTarget,
                    ..
                }
            )
    });
    let refuse = stands_alone
        && only_creatures_are_hit
        && removal_lethality::cast_damage_is_settled(ctx)
        && !cast_may_pay_off_elsewhere(ctx.state, object_id);
    Some(if refuse {
        BurnWhiff::Refuse
    } else {
        BurnWhiff::Discourage
    })
}

/// Whether the AI holds an instant or sorcery other than `spell` that deals damage.
fn holds_other_burn(ctx: &PolicyContext<'_>, spell: ObjectId) -> bool {
    ctx.state.players[ctx.ai_player.0 as usize]
        .hand
        .iter()
        .filter(|&&id| id != spell)
        .filter_map(|id| ctx.state.objects.get(id))
        .filter(|card| {
            card.card_types
                .core_types
                .iter()
                .any(|core| matches!(core, CoreType::Instant | CoreType::Sorcery))
        })
        .flat_map(|card| card.abilities.iter())
        .any(|ability| ability_tree_any(ability, |e| matches!(e, Effect::DealDamage { .. })))
}

/// CR 601.2f + CR 601.2h: a further target of a spell that costs more for each one
/// (Fireball, strive), when the AI cannot pay the raised total. The cast could only
/// be reversed (CR 734.1).
fn extra_target_unpayable(
    ctx: &PolicyContext<'_>,
    sweep: &mut PolicySweep<'_>,
) -> Option<PolicyReason> {
    let GameAction::ChooseTarget {
        target: Some(target),
    } = &ctx.candidate.action
    else {
        return None;
    };
    let WaitingFor::TargetSelection {
        player,
        pending_cast,
        target_slots,
        selection,
        ..
    } = &ctx.decision.waiting_for
    else {
        return None;
    };
    let chosen = selection.selected_slots.get(..selection.current_slot)?;
    if !chosen.iter().any(Option::is_some)
        || ctx
            .state
            .objects
            .get(&pending_cast.object_id)?
            .strive_cost
            .is_none()
    {
        return None;
    }
    let mut slots = chosen.to_vec();
    slots.push(Some(target.clone()));
    slots.resize(target_slots.len(), None);
    let cost = pending_cast_cost_with_targets(ctx.state, *player, pending_cast, &slots)?;
    (!sweep.can_pay_announced(*player, pending_cast.object_id, cost))
        .then(|| PolicyReason::new("extra_target_unpayable"))
}

/// Whether a beneficial effect's target can be a creature on the battlefield.
///
/// A `ChangeZone` onto the battlefield draws its target from the library,
/// graveyard, hand or exile — never from our own battlefield — so the
/// "beneficial creature-targeting spell with no creature of ours to target"
/// whiff checks cannot apply to it. Without this exclusion its permissive
/// `TargetFilter::Any` reads as "targets a creature" via `targets_creatures`.
/// That covers a whole class, not one card: every printed fetchland's
/// search-and-put chain, and reanimation-shaped puts alike.
///
/// CR 608.2c + CR 111.1: a created-token placement (`PutCounter { LastCreated }`
/// whose nearest preceding publisher in the same chain is a `Token`) is the second
/// member of that category. Its recipient is the token this same resolution
/// creates, so it does not need a creature of ours; this reads the walk without
/// those placements.
fn has_beneficial_battlefield_creature_effect(ctx: &PolicyContext<'_>) -> bool {
    ctx.effects_without_created_token_placements()
        .into_iter()
        .any(|effect| {
            !matches!(
                effect,
                Effect::ChangeZone {
                    destination: Zone::Battlefield,
                    ..
                }
            ) && matches!(effect_polarity(effect), EffectPolarity::Beneficial)
                && targets_creatures(effect)
        })
}

/// Reject a pure creature-benefit spell when the AI has no creature that can
/// receive any of its upside. A soft no-target penalty still lets softmax spend
/// a card to enhance an opponent's creature, which is never a useful line when
/// the spell supplies no separate damage, removal, or AI-directed resource.
fn beneficial_creature_spell_has_no_friendly_recipient(ctx: &PolicyContext<'_>) -> bool {
    let effects = ctx.effects();
    if !has_beneficial_battlefield_creature_effect(ctx) {
        return false;
    }

    if beneficial_spell_reaches_an_own_creature(ctx) {
        return false;
    }

    effects.iter().all(|effect| {
        matches!(effect_polarity(effect), EffectPolarity::Beneficial)
            || matches!(
                effect,
                Effect::TargetOnly { .. } | Effect::ChooseOneOf { .. }
            )
    }) && !effects
        .iter()
        .any(|effect| untargeted_effect_confirms_ai_payoff(ctx, effect))
}

fn cast_has_unpayable_self_etb_may_cost(ctx: &PolicyContext<'_>) -> bool {
    let GameAction::CastSpell { .. } = &ctx.candidate.action else {
        return false;
    };
    let Some(source) = ctx.source_object() else {
        return false;
    };

    source
        .replacement_definitions
        .iter_unchecked()
        .any(|replacement| {
            if replacement.event != ReplacementEvent::Moved {
                return false;
            }
            let ReplacementMode::MayCost { cost, decline } = &replacement.mode else {
                return false;
            };
            // CR 601.2a: the cost is paid as the cast spell enters from the
            // stack, so it is priced as a spell being cast: a graveyard spell
            // can't pay it from the graveyard it was cast from.
            decline
                .as_deref()
                .is_some_and(decline_moves_self_to_graveyard)
                && !cost.is_payable_for_spell(ctx.state, ctx.ai_player, source.id)
        })
}

fn decline_moves_self_to_graveyard(decline: &AbilityDefinition) -> bool {
    ability_tree_any(decline, |effect| {
        matches!(
            effect,
            Effect::ChangeZone {
                destination: Zone::Graveyard,
                target: TargetFilter::SelfRef,
                ..
            }
        )
    })
}

fn grants_extra_turn_then_self_loss(ctx: &PolicyContext<'_>) -> bool {
    action_ability_definitions(ctx).into_iter().any(|ability| {
        ability_tree_any(ability, effect_grants_ai_extra_turn)
            && ability_tree_any(ability, effect_loses_game_for_controller)
    })
}

fn action_ability_definitions<'a>(ctx: &'a PolicyContext<'_>) -> Vec<&'a AbilityDefinition> {
    match &ctx.candidate.action {
        GameAction::CastSpell { .. } => ctx
            .source_object()
            .into_iter()
            .flat_map(|object| object.abilities.iter())
            .filter(|ability| ability.kind == AbilityKind::Spell)
            .collect(),
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            ..
        } => ctx
            .state
            .objects
            .get(source_id)
            .and_then(|object| object.abilities.get(*ability_index))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

fn ability_tree_any(
    ability: &AbilityDefinition,
    mut predicate: impl FnMut(&Effect) -> bool,
) -> bool {
    ability_tree_any_impl(ability, &mut predicate)
}

fn ability_tree_any_impl(
    ability: &AbilityDefinition,
    predicate: &mut impl FnMut(&Effect) -> bool,
) -> bool {
    predicate(&ability.effect)
        || ability
            .sub_ability
            .as_deref()
            .is_some_and(|sub| ability_tree_any_impl(sub, predicate))
        || ability
            .else_ability
            .as_deref()
            .is_some_and(|sub| ability_tree_any_impl(sub, predicate))
        || ability
            .mode_abilities
            .iter()
            .any(|mode| ability_tree_any_impl(mode, predicate))
}

fn effect_grants_ai_extra_turn(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::ExtraTurn {
            target: TargetFilter::Controller,
            count: _,
        }
    )
}

fn effect_loses_game_for_controller(effect: &Effect) -> bool {
    match effect {
        Effect::LoseTheGame { target } => target
            .as_ref()
            .is_none_or(|target| matches!(target, TargetFilter::Controller)),
        Effect::CreateDelayedTrigger {
            condition, effect, ..
        } => {
            matches!(
                condition,
                DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::End,
                    ..
                } | DelayedTriggerCondition::AtNextPhase { phase: Phase::End }
                    | DelayedTriggerCondition::AtBeginningOfGrantedTurn {
                        phase: Phase::End,
                        ..
                    }
            ) && ability_tree_any(effect, effect_loses_game_for_controller)
        }
        _ => false,
    }
}

/// The face of its source that a self-entry puts onto the battlefield (CR 712.11a),
/// or that a self-transform turns up (CR 701.27a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryFace {
    /// The face the source shows now: its front face off the battlefield
    /// (CR 712.11), its current face on it (CR 707.8a + CR 712.11 for a token copy).
    Current,
    /// Put onto the battlefield "transformed": back face up.
    Back,
    /// CR 701.27a + CR 701.27c: the battlefield source itself, turned over by the
    /// ability so its other face is up: the same permanent, under that face's name.
    Transformed,
    /// CR 400.7 + CR 712.11a: the battlefield source, exiled by the ability and
    /// returned to the battlefield transformed: a new object, back face up, under
    /// its owner's control (the parse drops "under its owner's control").
    ReturnedTransformed,
}

/// CR 704.5j: the name of the legendary permanent `source` enters as with `face` up,
/// or `None` when that face is not legendary or does not exist (CR 712.11a: a card
/// without a back face put onto the battlefield transformed stays where it is).
/// `back_face` holds the face not showing: the back face while front face up, the
/// front face once transformed (`printed_cards::swap_object_faces`).
fn legendary_entrant_name(source: &GameObject, face: EntryFace) -> Option<&str> {
    let (name, card_types) = match face {
        EntryFace::Current => (source.name.as_str(), &source.card_types),
        EntryFace::Back | EntryFace::Transformed | EntryFace::ReturnedTransformed => source
            .back_face
            .as_ref()
            .map(|back| (back.name.as_str(), &back.card_types))?,
    };
    card_types
        .supertypes
        .contains(&Supertype::Legendary)
        .then_some(name)
}

/// The face a card moving itself onto the battlefield enters with (CR 712.11a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReturnFace {
    /// Front face up (CR 712.11).
    FrontUp,
    /// Put onto the battlefield "transformed": back face up.
    BackUp,
}

/// How a legend-rule entrant reaches the battlefield, as far as
/// [`card_move_still_enters`] reads it.
///
/// CR 614.6 + CR 614.12: a card moving itself onto the battlefield is the entry the
/// engine's replacement pipeline can send elsewhere; a cast (CR 608.3a: the spell's
/// permanent, with its cast provenance), a token copy, a transform in place and an
/// exile-then-return are not read here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntrantArrival {
    /// The source card itself moves from its current zone to the battlefield.
    CardMove(ReturnFace),
    /// Any other entrant: counted as it enters.
    Unprobed,
}

/// CR 704.5j: the legendary permanent a candidate adds, by name, and how it arrives.
#[derive(Debug, Clone, Copy)]
struct LegendEntrant<'a> {
    name: &'a str,
    arrival: EntrantArrival,
}

/// The arrival of the entrant `effect` puts onto the battlefield with `face` up: a
/// `ChangeZone` reported as [`EntryFace::Current`] or [`EntryFace::Back`] is the
/// off-battlefield self-return arm of [`own_permanent_entry`], the card's own move.
fn entrant_arrival(effect: &Effect, face: EntryFace) -> EntrantArrival {
    if !matches!(effect, Effect::ChangeZone { .. }) {
        return EntrantArrival::Unprobed;
    }
    match face {
        EntryFace::Current => EntrantArrival::CardMove(ReturnFace::FrontUp),
        EntryFace::Back => EntrantArrival::CardMove(ReturnFace::BackUp),
        EntryFace::Transformed | EntryFace::ReturnedTransformed => EntrantArrival::Unprobed,
    }
}

/// CR 614.6 + CR 614.12: whether `source` still enters the battlefield when its own
/// ability moves it there with `face` up. The engine's replacement pipeline reads the
/// entry as the permanent would exist on the battlefield (a transformed entry's back
/// face) and applies every replacement that applies, on a copy of the state, as
/// `combat_ai::zone_after_death` does. A replaced entry that ends anywhere else never
/// happens (Containment Priest: "If a nontoken creature would enter and it wasn't
/// cast, exile it instead."). An entry the pipeline would leave to a player's choice
/// (CR 616.1) is still counted.
fn card_move_still_enters(state: &GameState, source: &GameObject, face: ReturnFace) -> bool {
    let mut entry =
        ProposedEvent::zone_change(source.id, source.zone, Zone::Battlefield, Some(source.id));
    if let ProposedEvent::ZoneChange {
        enter_transformed, ..
    } = &mut entry
    {
        *enter_transformed = matches!(face, ReturnFace::BackUp);
    }
    match replace_event(&mut state.clone(), entry, &mut Vec::new()) {
        ReplacementResult::Execute(ProposedEvent::ZoneChange { to, .. }) => to == Zone::Battlefield,
        ReplacementResult::Prevented => false,
        ReplacementResult::Execute(_) | ReplacementResult::NeedsChoice(_) => true,
    }
}

/// CR 704.5j: the name of the legendary permanent this candidate puts onto the
/// battlefield, or `None` when the candidate adds no legendary permanent built
/// from its source. The name and supertype are read from the face that enters
/// (CR 712.11a).
///
/// - A cast of a legendary card is an entrant: a permanent spell resolves into a
///   permanent on the battlefield (CR 608.3a).
/// - An activation is an entrant only when the exact activated ability (printed,
///   or runtime-granted from the graveyard, in the engine's activation index
///   space) moves its source onto the battlefield or makes a legendary token copy
///   of it — see [`own_permanent_entry`]. The walk is root-only because the engine
///   offers the activation before any mode is chosen: modes are chosen as part of
///   activating the ability (CR 700.2a), at the engine's later `AbilityModeChoice`
///   prompt, which `score_selected_modes` scores.
/// - An activation that transforms its own battlefield source (CR 701.27a) makes
///   the source show its other face. That face is the entrant when the transform
///   is unconditional (CR 608.2c).
/// - An activation that exiles its battlefield source and returns it transformed
///   puts a new object onto the battlefield back face up (CR 400.7 + CR 712.11a),
///   under its owner's control. Its back face is the AI's entrant when the return
///   is unconditional (CR 608.2c), returns the source, and the AI owns the source,
///   and the source is not a token (CR 111.8).
fn legend_rule_entrant<'a>(
    ctx: &PolicyContext<'a>,
    activated: Option<(&AbilityDefinition, &[&Effect])>,
) -> Option<LegendEntrant<'a>> {
    let source = ctx.source_object()?;
    match &ctx.candidate.action {
        GameAction::CastSpell { .. } => {
            legendary_entrant_name(source, EntryFace::Current).map(|name| LegendEntrant {
                name,
                arrival: EntrantArrival::Unprobed,
            })
        }
        GameAction::ActivateAbility { .. } => {
            let (ability, effects) = activated?;
            effects
                .iter()
                .copied()
                .find_map(|effect| {
                    let face = match own_permanent_entry(effect, source)? {
                        // CR 608.2c: "Then if …, transform ~" or an "Otherwise" leg may not
                        // happen, so a self-transform is judged only in the unconditional
                        // chain, on a node with no condition of its own.
                        EntryFace::Transformed => {
                            unconditional_node(ability, effect).map(|_| EntryFace::Transformed)
                        }
                        EntryFace::ReturnedTransformed => {
                            let node = unconditional_node(ability, effect)?;
                            (source.owner == ctx.ai_player && returns_its_source(ability, node))
                                .then_some(EntryFace::ReturnedTransformed)
                        }
                        face @ (EntryFace::Current | EntryFace::Back) => Some(face),
                    }?;
                    Some((face, entrant_arrival(effect, face)))
                })
                .and_then(|(face, arrival)| {
                    legendary_entrant_name(source, face).map(|name| LegendEntrant { name, arrival })
                })
        }
        GameAction::PassPriority
        | GameAction::ChooseMeldPair { .. }
        | GameAction::ChooseEntryAttackTarget { .. }
        | GameAction::PlayLand { .. }
        | GameAction::Foretell { .. }
        | GameAction::DeclareAttackers { .. }
        | GameAction::DeclareBlockers { .. }
        | GameAction::ChooseUntap { .. }
        | GameAction::ChooseExert { .. }
        | GameAction::ChooseEnlist { .. }
        | GameAction::ChooseClashOpponent { .. }
        | GameAction::ChooseZoneOpponentChooser { .. }
        | GameAction::ChoosePileOpponent { .. }
        | GameAction::ChooseAnnouncingOpponent { .. }
        | GameAction::ChooseGiftRecipient { .. }
        | GameAction::ChooseAssistPlayer { .. }
        | GameAction::CommitAssistPayment { .. }
        | GameAction::MulliganDecision { .. }
        | GameAction::ReorderHand { .. }
        | GameAction::TapLandForMana { .. }
        | GameAction::ActivateManaSource { .. }
        | GameAction::BackToManaPayment
        | GameAction::UntapLandForMana { .. }
        | GameAction::SpendPoolMana { .. }
        | GameAction::UnspendPoolMana { .. }
        | GameAction::ArrangeLibraryTop { .. }
        | GameAction::SelectCards { .. }
        | GameAction::ChooseRemoveCounterCostDistribution { .. }
        | GameAction::SelectCoinFlips { .. }
        | GameAction::SelectDieRolls { .. }
        | GameAction::ChooseOutsideGameCards { .. }
        | GameAction::SelectTargets { .. }
        | GameAction::ChooseTarget { .. }
        | GameAction::ChooseReplacement { .. }
        | GameAction::ChooseReplacementAndRemember { .. }
        | GameAction::SetReplacementAutoChoice { .. }
        | GameAction::ChooseEntryController { .. }
        | GameAction::OrderTriggers { .. }
        | GameAction::OrderCostReductions { .. }
        | GameAction::CancelCast
        | GameAction::Equip { .. }
        | GameAction::CrewVehicle { .. }
        | GameAction::ActivateStation { .. }
        | GameAction::SaddleMount { .. }
        | GameAction::Transform { .. }
        | GameAction::PlayFaceDown { .. }
        | GameAction::TurnFaceUp { .. }
        | GameAction::SubmitSideboard { .. }
        | GameAction::ChoosePlayDraw { .. }
        | GameAction::ChooseStartingPlayer { .. }
        | GameAction::ChooseDrawStepPlayer { .. }
        | GameAction::ChooseOption { .. }
        | GameAction::SubmitBid { .. }
        | GameAction::SubmitVoteCandidate { .. }
        | GameAction::SubmitSpellbookDraft { .. }
        | GameAction::SubmitPilePartition { .. }
        | GameAction::ChoosePile { .. }
        | GameAction::ChooseBranch { .. }
        | GameAction::SubmitLifeRedistribution { .. }
        | GameAction::ChooseDamageSource { .. }
        | GameAction::SelectModes { .. }
        | GameAction::DecideOptionalCost { .. }
        | GameAction::ChooseAdventureFace { .. }
        | GameAction::ChooseModalFace { .. }
        | GameAction::ChooseAlternativeCast { .. }
        | GameAction::ChooseCastingVariant { .. }
        | GameAction::KeepAllCopyTargets
        | GameAction::ChoosePermanentTypeSlot { .. }
        | GameAction::ActivateNinjutsu { .. }
        | GameAction::CastSpellAsSneak { .. }
        | GameAction::CastSpellAsWebSlinging { .. }
        | GameAction::CastSpellForFree { .. }
        | GameAction::CastSpellAsMiracle { .. }
        | GameAction::CastSpellAsMadness { .. }
        | GameAction::DecideOptionalEffect { .. }
        | GameAction::ChooseResolutionOptionalPaymentBranch { .. }
        | GameAction::RespondToSpliceOffer { .. }
        | GameAction::DecideOptionalEffectAndRemember { .. }
        | GameAction::PayUnlessCost { .. }
        | GameAction::SayPhrase { .. }
        | GameAction::ChooseUnlessCostBranch { .. }
        | GameAction::ChooseActivationCostBranch { .. }
        | GameAction::PayCombatTax { .. }
        | GameAction::ChooseRingBearer { .. }
        | GameAction::ChoosePair { .. }
        | GameAction::ChooseDungeon { .. }
        | GameAction::ChooseDungeonRoom { .. }
        | GameAction::UnlockRoomDoor { .. }
        | GameAction::RollPlanarDie
        | GameAction::ChooseRoomDoor { .. }
        | GameAction::TapForConvoke { .. }
        | GameAction::HarmonizeTap { .. }
        | GameAction::ChooseSecretAgendaNames { .. }
        | GameAction::DeclareCompanion { .. }
        | GameAction::CompanionToHand
        | GameAction::DiscoverChoice { .. }
        | GameAction::GraveyardPaidCastChoice { .. }
        | GameAction::CascadeChoice { .. }
        | GameAction::RippleChoice { .. }
        | GameAction::FreeCastWindowChoice { .. }
        | GameAction::ChooseTopOrBottom { .. }
        | GameAction::ChooseMutateMergeSide { .. }
        | GameAction::CipherEncode { .. }
        | GameAction::ChooseLegend { .. }
        | GameAction::ChooseBattleProtector { .. }
        | GameAction::SetAutoPass { .. }
        | GameAction::CancelAutoPass
        | GameAction::SetPhaseStops { .. }
        | GameAction::SetPriorityPassingMode { .. }
        | GameAction::SetPriorityYield { .. }
        | GameAction::SetMayTriggerAutoChoice { .. }
        | GameAction::UnAction { .. }
        | GameAction::SetTriggerOrderTemplate { .. }
        | GameAction::AssignCombatDamage { .. }
        | GameAction::AssignBlockerDamage { .. }
        | GameAction::DistributeAmong { .. }
        | GameAction::ChooseCounterMoveDistribution { .. }
        | GameAction::ChooseCountersToRemove { .. }
        | GameAction::SubmitPayAmount { .. }
        | GameAction::RetargetSpell { .. }
        | GameAction::LearnDecision { .. }
        | GameAction::SelectCategoryPermanents { .. }
        | GameAction::ChooseKeptCreatures { .. }
        | GameAction::ChooseKeptPermanents { .. }
        | GameAction::ChooseX { .. }
        | GameAction::SubmitPhyrexianChoices { .. }
        | GameAction::ChooseManaColor { .. }
        | GameAction::PayManaAbilityMana { .. }
        | GameAction::CastPreparedCopy { .. }
        | GameAction::ChooseSpecializeColor { .. }
        | GameAction::CastParadigmCopy { .. }
        | GameAction::PassParadigmOffer
        | GameAction::Debug(..)
        | GameAction::GrantDebugPermission { .. }
        | GameAction::RevokeDebugPermission { .. }
        | GameAction::Concede { .. }
        | GameAction::DeclareShortcut { .. }
        | GameAction::RespondToShortcut { .. }
        | GameAction::DeclineShortcut
        | GameAction::PrecastCopyShortcut { .. }
        | GameAction::EndContinuousEffect { .. }
        | GameAction::BeginResolveAll { .. }
        | GameAction::RespondResolveAllConsent { .. }
        | GameAction::RevokeResolveAllConsent { .. }
        | GameAction::SetLoopRecordingKey { .. } => None,
    }
}

/// CR 111.8: a token that has left the battlefield can't come back onto it, so a
/// token source its ability exiles stays in exile and nothing enters. Reads the
/// fields the engine's movement freeze keys on (`zones::token_cannot_change_zones`:
/// a token, unless a Horde-deck token, which moves by design).
fn token_cannot_return(source: &GameObject) -> bool {
    source.is_token && !source.is_horde_deck_token
}

/// CR 608.2c: whether the return-transformed `node`, a node of `ability`'s
/// unconditional chain, returns the ability's source. A `SelfRef` return names the
/// source. A `ParentTarget` return ("then return him") names what its parent node
/// acted on, so it is the source when that parent, also in the unconditional
/// chain with no condition of its own, exiles the source.
fn returns_its_source(ability: &AbilityDefinition, node: &AbilityDefinition) -> bool {
    if !matches!(
        &*node.effect,
        Effect::ChangeZone {
            target: TargetFilter::ParentTarget,
            ..
        }
    ) {
        return true;
    }
    collect_scoped_nodes(ability, AbilityScope::Unconditional)
        .into_iter()
        .find(|parent| {
            parent
                .sub_ability
                .as_deref()
                .is_some_and(|sub| std::ptr::eq(sub, node))
        })
        .is_some_and(|parent| {
            parent.condition.is_none()
                && matches!(
                    &*parent.effect,
                    Effect::ChangeZone {
                        destination: Zone::Exile,
                        target: TargetFilter::SelfRef,
                        ..
                    }
                )
        })
}

/// The face of `source` that `effect`, in an ability of `source`, puts onto the
/// battlefield under the ability's controller as a permanent built from `source`
/// (the card itself, or a token copy of it), or the face it turns its battlefield
/// source to (a self-transform), or `None` when it does neither. A battlefield
/// source's return transformed is reported as [`EntryFace::ReturnedTransformed`];
/// [`legend_rule_entrant`] decides whether it returns the source, under the AI.
fn own_permanent_entry(effect: &Effect, source: &GameObject) -> Option<EntryFace> {
    match effect {
        // CR 400.7 + CR 712.11a: a battlefield source exiled and returned
        // transformed ("Exile ~, then return it/him to the battlefield transformed")
        // is a new object that enters back face up, so its back face's name can
        // match a legend the AI already controls. A `ParentTarget` return is the
        // source only when its parent exiled the source (`returns_its_source`).
        // A token source can't return (CR 111.8; `token_cannot_return`).
        Effect::ChangeZone {
            destination: Zone::Battlefield,
            target: TargetFilter::SelfRef | TargetFilter::ParentTarget,
            enters_under: None,
            enter_transformed: true,
            ..
        } if source.zone == Zone::Battlefield && !token_cannot_return(source) => {
            Some(EntryFace::ReturnedTransformed)
        }
        // CR 702.84a: Unearth / graveyard self-return puts the card onto the
        // battlefield, under the ability's controller (CR 110.2a). This arm judges
        // only a source off the battlefield. A battlefield source's untransformed
        // return is a new object (CR 400.7) that enters front face up by default
        // (CR 712.11). When the source shows its front face, the source itself,
        // which has left, is its only same-name partner. A source showing its back
        // face returns under its front face's name, and that return is not judged
        // here. A self-transform, which is the same permanent rather than a new one
        // (CR 701.27c), is judged by its own arm below. CR 712.11a: a transformed
        // return enters back face up, so the back face's name and supertype are
        // compared.
        Effect::ChangeZone {
            destination: Zone::Battlefield,
            target: TargetFilter::SelfRef,
            enters_under: None,
            enter_transformed,
            ..
        } => (source.zone != Zone::Battlefield).then_some(if *enter_transformed {
            EntryFace::Back
        } else {
            EntryFace::Current
        }),
        // CR 702.141a + CR 707.2: Encore creates token copies of the card from the
        // graveyard; each copies its name and supertypes. CR 707.8a + CR 712.11: a
        // token copy of a double-faced card enters front face up.
        Effect::Encore => (source.zone != Zone::Battlefield).then_some(EntryFace::Current),
        // CR 702.128a / CR 702.129a + CR 707.2: an Embalm / Eternalize token copy
        // keeps the name and Legendary supertype, unless the copy is made "except
        // it isn't legendary" (CR 707.9b).
        Effect::CopyTokenOf {
            target: TargetFilter::SelfRef,
            ..
        } => (!copy_effect_strips_legendary(effect)).then_some(EntryFace::Current),
        // CR 701.27a + CR 701.27c: "Transform ~" turns the battlefield source over, so
        // its other face is up. It stays the same permanent, and the scan reads it under
        // the face it shows now, so the legend rule compares the other face's name with
        // the other legendary permanents its controller controls (CR 704.5j). A
        // transform of another object (`ParentTarget`, a chosen target) or a mass
        // transform is not the source's own.
        Effect::Transform {
            target: TargetFilter::SelfRef,
            scope: EffectScope::Single,
        } => (source.zone == Zone::Battlefield).then_some(EntryFace::Transformed),
        Effect::ChangeZone { .. }
        | Effect::CopyTokenOf { .. }
        | Effect::Transform { .. }
        | Effect::StartYourEngines { .. }
        | Effect::ChangeSpeed { .. }
        | Effect::DealDamage { .. }
        | Effect::ApplyPostReplacementDamage { .. }
        | Effect::ResumeDamageBatch { .. }
        | Effect::EachDealsDamageEqualToPower { .. }
        | Effect::EachSourceDealsDamage { .. }
        | Effect::Draw { .. }
        | Effect::Pump { .. }
        | Effect::PairWith { .. }
        | Effect::Destroy { .. }
        | Effect::Regenerate { .. }
        | Effect::RemoveAllDamage { .. }
        | Effect::Counter { .. }
        | Effect::CounterAll { .. }
        | Effect::Token { .. }
        | Effect::GainLife { .. }
        | Effect::LoseLife { .. }
        | Effect::SetTapState { .. }
        | Effect::RemoveCounter { .. }
        | Effect::Sacrifice { .. }
        | Effect::DiscardCard { .. }
        | Effect::Mill { .. }
        | Effect::Scry { .. }
        | Effect::PumpAll { .. }
        | Effect::DamageAll { .. }
        | Effect::DamageEachPlayer { .. }
        | Effect::DestroyAll { .. }
        | Effect::ChangeZoneAll { .. }
        | Effect::Dig { .. }
        | Effect::GainControl { .. }
        | Effect::GainControlAll { .. }
        | Effect::ControlNextTurn { .. }
        | Effect::Attach { .. }
        | Effect::UnattachAll { .. }
        | Effect::Surveil { .. }
        | Effect::Fight { .. }
        | Effect::Bounce { .. }
        | Effect::BounceAll { .. }
        | Effect::Explore
        | Effect::ExploreAll { .. }
        | Effect::Investigate
        | Effect::Tribute { .. }
        | Effect::TimeTravel
        | Effect::BecomeMonarch { .. }
        | Effect::NoOp
        | Effect::Proliferate
        | Effect::ProliferateTarget { .. }
        | Effect::Populate
        | Effect::Clash
        | Effect::ExileTopCardContest { .. }
        | Effect::Behold { .. }
        | Effect::EndTheTurn
        | Effect::EndCombatPhase
        | Effect::Vote { .. }
        | Effect::SeparateIntoPiles { .. }
        | Effect::SwitchPT { .. }
        | Effect::CopySpell { .. }
        | Effect::EpicCopy { .. }
        | Effect::CastCopyOfCard { .. }
        | Effect::CreateTokenCopyFromPool { .. }
        | Effect::Myriad
        | Effect::CombineHost { .. }
        | Effect::ChooseAugmentAndCombineWithHost { .. }
        | Effect::Meld { .. }
        | Effect::ExileHaunting { .. }
        | Effect::HideawayConceal { .. }
        | Effect::CopyTokenBlockingAttacker { .. }
        | Effect::BecomeCopy { .. }
        | Effect::ChoosePermanent { .. }
        | Effect::GainActivatedAbilitiesOfTarget { .. }
        | Effect::ChooseCard { .. }
        | Effect::PutCounter { .. }
        | Effect::ChooseCounterKind { .. }
        | Effect::PutChosenCounter { .. }
        | Effect::PutCounterAll { .. }
        | Effect::MultiplyCounter { .. }
        | Effect::ChooseCounterAdjustment { .. }
        | Effect::DoublePT { .. }
        | Effect::DoublePTAll { .. }
        | Effect::MoveCounters { .. }
        | Effect::ReproduceEventCounters { .. }
        | Effect::Animate { .. }
        | Effect::ReturnAsAura { .. }
        | Effect::RegisterBending { .. }
        | Effect::GenericEffect { .. }
        | Effect::Cleanup { .. }
        | Effect::Mana { .. }
        | Effect::Discard { .. }
        | Effect::Shuffle { .. }
        | Effect::FlipPermanent { .. }
        | Effect::SearchLibrary { .. }
        | Effect::SearchOutsideGame { .. }
        | Effect::OpenBoosterPack { .. }
        | Effect::RevealHand { .. }
        | Effect::RevealFromHand { .. }
        | Effect::Reveal { .. }
        | Effect::RevealChosenNumbers { .. }
        | Effect::RevealTop { .. }
        | Effect::ExileTop { .. }
        | Effect::ExileFaceDownPile { .. }
        | Effect::TargetOnly { .. }
        | Effect::Choose { .. }
        | Effect::OpponentGuess { .. }
        | Effect::SwapChosenLabels { .. }
        | Effect::ChooseDamageSource { .. }
        | Effect::Suspect { .. }
        | Effect::Unsuspect { .. }
        | Effect::Connive { .. }
        | Effect::PhaseOut { .. }
        | Effect::PhaseIn { .. }
        | Effect::ForceBlock { .. }
        | Effect::ForceAttack { .. }
        | Effect::SolveCase
        | Effect::BecomePrepared { .. }
        | Effect::BecomeUnprepared { .. }
        | Effect::BecomeSaddled { .. }
        | Effect::SetClassLevel { .. }
        | Effect::CreateDelayedTrigger { .. }
        | Effect::AddTargetReplacement { .. }
        | Effect::AddRestriction { .. }
        | Effect::ReduceNextSpellCost { .. }
        | Effect::GrantNextSpellAbility { .. }
        | Effect::AddPendingETBCounters { .. }
        | Effect::AddPendingEntersModifications { .. }
        | Effect::CreateEmblem { .. }
        | Effect::CreateBoon { .. }
        | Effect::NoteNumber { .. }
        | Effect::PayCost { .. }
        | Effect::CastFromZone { .. }
        | Effect::FreeCastFromZones { .. }
        | Effect::ExileResolvingSpellInsteadOfGraveyard { .. }
        | Effect::PreventDamage { .. }
        | Effect::CreateDamageReplacement { .. }
        | Effect::CreateDrawReplacement { .. }
        | Effect::CreatePlaneswalkReplacement { .. }
        | Effect::LoseTheGame { .. }
        | Effect::WinTheGame { .. }
        | Effect::RollDie { .. }
        | Effect::FlipCoins { .. }
        | Effect::RingTemptsYou
        | Effect::VentureIntoDungeon
        | Effect::VentureInto { .. }
        | Effect::TakeTheInitiative
        | Effect::ArrangeLibraryTop { .. }
        | Effect::ArrangePlanarDeckTop { .. }
        | Effect::Planeswalk
        | Effect::AbandonScheme
        | Effect::SetSchemeInMotion { .. }
        | Effect::ChaosEnsues
        | Effect::ReverseTurnOrder
        | Effect::RedistributeLifeTotals
        | Effect::OpenAttractions { .. }
        | Effect::RollToVisitAttractions
        | Effect::AssembleContraptions { .. }
        | Effect::AssembleContraptionsFromRollDifference
        | Effect::CrankContraptions { .. }
        | Effect::ReassembleContraption { .. }
        | Effect::AssembleContraptionOnSprocket { .. }
        | Effect::ReassembleContraptionOnSprocket { .. }
        | Effect::PutSticker { .. }
        | Effect::ApplySticker { .. }
        | Effect::ProcessRadCounters
        | Effect::GrantCastingPermission { .. }
        | Effect::ChooseFromZone { .. }
        | Effect::RememberCard { .. }
        | Effect::NoteManaSpent
        | Effect::ForEachCategory { .. }
        | Effect::ChooseObjectsIntoTrackedSet { .. }
        | Effect::ChooseAndSacrificeRest { .. }
        | Effect::EachPlayerCopyChosen { .. }
        | Effect::Exploit { .. }
        | Effect::GainEnergy { .. }
        | Effect::GivePlayerCounter { .. }
        | Effect::LoseAllPlayerCounters { .. }
        | Effect::ExileFromTopUntil { .. }
        | Effect::RevealUntil { .. }
        | Effect::BidLife { .. }
        | Effect::Discover { .. }
        | Effect::PhysicalContest { .. }
        | Effect::Heist { .. }
        | Effect::HeistExile
        | Effect::Cascade
        | Effect::Ripple { .. }
        | Effect::MiracleCast { .. }
        | Effect::MadnessCast { .. }
        | Effect::PutAtLibraryPosition { .. }
        | Effect::ChooseDrawnThisTurnPayOrTopdeck { .. }
        | Effect::PutOnTopOrBottom { .. }
        | Effect::GiftDelivery { .. }
        | Effect::Goad { .. }
        | Effect::GoadAll { .. }
        | Effect::Detain { .. }
        | Effect::SetRoomDoorLock { .. }
        | Effect::ExchangeControl { .. }
        | Effect::ChangeTargets { .. }
        | Effect::Manifest { .. }
        | Effect::ManifestDread
        | Effect::Cloak { .. }
        | Effect::TurnFaceUp { .. }
        | Effect::TurnFaceDown { .. }
        | Effect::ExtraTurn { .. }
        | Effect::GrantExtraLoyaltyActivations { .. }
        | Effect::SkipNextTurn { .. }
        | Effect::SkipNextStep { .. }
        | Effect::AdditionalPhase { .. }
        | Effect::ModifyAnnouncedX { .. }
        | Effect::Double { .. }
        | Effect::RuntimeHandled { .. }
        | Effect::Incubate { .. }
        | Effect::Amass { .. }
        | Effect::EmpowerJace { .. }
        | Effect::Monstrosity { .. }
        | Effect::HordePlayCard { .. }
        | Effect::Specialize
        | Effect::Renown { .. }
        | Effect::Bolster { .. }
        | Effect::Adapt { .. }
        | Effect::Learn
        | Effect::Forage
        | Effect::CompletePlayerAction { .. }
        | Effect::Harness
        | Effect::CollectEvidence { .. }
        | Effect::Endure { .. }
        | Effect::BlightEffect { .. }
        | Effect::Seek { .. }
        | Effect::SetLifeTotal { .. }
        | Effect::ExchangeLifeWithStat { .. }
        | Effect::ExchangeLifeTotals { .. }
        | Effect::SetDayNight { .. }
        | Effect::GiveControl { .. }
        | Effect::RemoveFromCombat { .. }
        | Effect::BecomeBlocked { .. }
        | Effect::ReselectAttackTarget { .. }
        | Effect::Conjure { .. }
        | Effect::CreateCardCopyByName { .. }
        | Effect::ApplyPerpetual { .. }
        | Effect::Intensify { .. }
        | Effect::DraftFromSpellbook { .. }
        | Effect::ChooseOneOf { .. }
        | Effect::Unimplemented { .. } => None,
    }
}

/// Whether the candidate activates an ability whose root walk (the root walk
/// shared with [`legend_rule_entrant`]) has a `BecomeCopy`, whatever its recipient: an
/// announced one (Saheeli, Sublime Artificer's −2; Shuri, Wakandan Inventor's
/// `{1}, {T}`; The Animus's `{T}`), the source itself (Oko, the Trickster's [0];
/// Volrath, the Shapestealer) or untargeted ones (Niko, Light of Hope's `{2}, {T}`).
/// Such an activation puts no permanent onto the battlefield, so it has no
/// legend-rule entrant. It is deliberately scored as every copy activation was
/// before `legend_rule_entrant` existed: its source, when legendary, is compared by
/// its own name, matches itself and carries `wasted_cast_penalty`. That is not a
/// legend-rule judgment. It is the pre-change valuation, kept until copy activations
/// are valued by their copy result (#13300).
fn is_copy_activation(root_effects: &[&Effect]) -> bool {
    root_effects
        .iter()
        .any(|effect| matches!(effect, Effect::BecomeCopy { .. }))
}

/// CR 704.5j: the legend rule reads legendary permanents only. Every entrant
/// `legend_rule_entrant` predicts, and the copy branch's source, is built from the
/// source's current face or from the face its `back_face` slot holds, so a source
/// with neither legendary adds no comparison.
fn has_a_legendary_face(source: &GameObject) -> bool {
    source.card_types.supertypes.contains(&Supertype::Legendary)
        || source
            .back_face
            .as_ref()
            .is_some_and(|back| back.card_types.supertypes.contains(&Supertype::Legendary))
}

/// Penalise casting a targeted spell when the only legal creature targets
/// would hurt the AI.  Two cases:
/// - Beneficial spell (pump/aura buff) but AI has no creatures → would buff opponents.
/// - Harmful spell (destroy) but opponents have no creatures → would kill own.
fn score_pre_cast(ctx: &PolicyContext<'_>, whiff: Option<BurnWhiff>) -> f64 {
    // CR 704.5j: Penalise an action that puts a legendary permanent onto the
    // battlefield when we already control one with the same name — the legend
    // rule SBA will force us to put one into the graveyard. The entrant is the
    // permanent the action adds: the permanent spell being cast (CR 608.3a), or
    // the source card / its legendary token copy that an activation puts onto the
    // battlefield (CR 702.84a Unearth, CR 702.128a Embalm, CR 707.2). Activating
    // an ability of a battlefield legend adds no permanent, so the source matching
    // itself is not a duplicate — unless the ability transforms its source
    // (CR 701.27a), whose other face's name is then compared (see
    // `legend_rule_entrant`).
    // Skip same-name copies that the engine's legend-rule SBA would exclude under
    // a "legend rule doesn't apply" exemption (Mirror Gallery / Sakashima / Sliver
    // Gravemother class). Reuse the engine's own legend-rule predicate
    // (`engine::game::sba::legend_rule_exempt`) rather than re-deriving the
    // exemption logic in the AI — the engine owns the rule.
    // A copy activation (Saheeli's −2, Oko's [0]) has no entrant. It keeps the
    // pre-`legend_rule_entrant` comparison of its legendary source's own name,
    // which the source matches (see `is_copy_activation`): that is not a
    // legend-rule judgment.
    // CR 702.26b: a phased-out permanent is treated as though it does not exist, so
    // only the phased-in battlefield the legend-rule SBA reads is compared
    // (`GameState::battlefield_phased_in_ids`).
    // The activated ability is looked up once (`PolicyContext::activated_ability_slot`:
    // a printed slot in place, a runtime-granted one through the engine's
    // enumeration) and its root effects are walked once; the copy check and the
    // entrant share both. A source with no legendary face skips the lookup
    // (`has_a_legendary_face`).
    let compared = ctx
        .source_object()
        .filter(|source| has_a_legendary_face(source))
        .and_then(|source| {
            let activated = ctx.activated_ability_slot();
            let root_effects = activated
                .as_deref()
                .map(|ability| collect_definition_effects_with(ability, ModeWalk::RootOnly));
            let shared = activated.as_deref().zip(root_effects.as_deref());
            if shared.is_some_and(|(_, effects)| is_copy_activation(effects)) {
                source
                    .card_types
                    .supertypes
                    .contains(&Supertype::Legendary)
                    .then_some(LegendEntrant {
                        name: source.name.as_str(),
                        arrival: EntrantArrival::Unprobed,
                    })
            } else {
                legend_rule_entrant(ctx, shared)
            }
        });
    // CR 614.6: a card's own move that collides is then read through the engine's
    // replacement pipeline (`card_move_still_enters`); an entry a replacement sends
    // elsewhere never happens, so it adds no duplicate. The read runs only after the
    // scan has found a same-name partner.
    let legend_penalty = compared
        .filter(|entrant| {
            ctx.state.battlefield_phased_in_ids().into_iter().any(|id| {
                ctx.state.objects.get(&id).is_some_and(|o| {
                    o.controller == ctx.ai_player
                        && o.card_types.supertypes.contains(&Supertype::Legendary)
                        && o.name == entrant.name
                }) && !engine::game::sba::legend_rule_exempt(ctx.state, id)
            })
        })
        .filter(|entrant| match entrant.arrival {
            EntrantArrival::CardMove(face) => ctx
                .source_object()
                .is_some_and(|source| card_move_still_enters(ctx.state, source, face)),
            EntrantArrival::Unprobed => true,
        })
        .map_or(0.0, |_| ctx.penalties().wasted_cast_penalty);

    let effects = ctx.effects();

    let mut has_beneficial_creature_target = has_beneficial_battlefield_creature_effect(ctx);
    // For harmful spells, only penalise when targeting is creature-exclusive.
    // Burn spells with TargetFilter::Any can still go face — don't block those.
    let mut has_harmful_creature_only_target = effects.iter().any(|effect| {
        !matches!(effect, Effect::Bounce { .. })
            && matches!(effect_polarity(effect), EffectPolarity::Harmful)
            && removal_lethality::harms_only_creatures_here(ctx, effect)
    });
    let has_harmful_bounce = effects.iter().any(is_hostile_or_neutral_bounce);

    // Auras have no active effects — detect polarity via static definitions.
    if effects.is_empty() {
        if let Some(source) = ctx.source_object() {
            if source.card_types.subtypes.iter().any(|s| s == "Aura") {
                match aura_polarity(source) {
                    EffectPolarity::Beneficial => has_beneficial_creature_target = true,
                    EffectPolarity::Harmful => has_harmful_creature_only_target = true,
                    EffectPolarity::Contextual => {}
                }
            }
        }
    }

    // ETB-only permanents (e.g. Gravedigger): the spell itself has no targets,
    // but the card's value may come from a targeted ETB trigger. If no valid
    // target exists for that ETB trigger, casting wastes the card.
    let (etb_whiff_penalty, copy_whiff_penalty) = match ctx.cast_facts() {
        Some(facts) => {
            let etb_whiff = if facts.requires_targets_in_immediate_etb
                && !facts.requires_targets_in_spell_text
                && !etb_trigger_has_valid_targets(ctx, &facts)
            {
                ctx.penalties().wasted_cast_penalty
            } else {
                0.0
            };
            (etb_whiff, copy_source_whiff_penalty(ctx, &facts))
        }
        None => (0.0, 0.0),
    };

    if !has_beneficial_creature_target && !has_harmful_creature_only_target && !has_harmful_bounce {
        return legend_penalty + etb_whiff_penalty + copy_whiff_penalty;
    }

    let has_own_creature = ai_controls_a_creature(ctx);
    // Targeting legality (CR 702.11/702.16/702.18) is owned by the engine.
    // Ask `find_legal_targets` with the spell's own creature-only harmful
    // filter so Shroud, Hexproof-vs-opponents, "Hexproof from [quality]",
    // Protection, and ignore-hexproof effects are all honored — a hand-rolled
    // `!Hexproof && !Shroud` check would whiff on Protection / HexproofFrom and
    // mis-score a fizzling removal spell as castable.
    let has_targetable_opponent_creature = if effects.is_empty() {
        harmful_aura_has_opposing_host(ctx)
    } else {
        effects
            .iter()
            .filter(|effect| {
                !matches!(effect, Effect::Bounce { .. })
                    && matches!(effect_polarity(effect), EffectPolarity::Harmful)
                    && removal_lethality::harms_only_creatures_here(ctx, effect)
            })
            .any(|effect| harmful_effect_has_opponent_creature_target(ctx, effect))
    };

    let mut penalty = 0.0;

    // Beneficial creature-targeting spell but no own creatures to buff.
    if has_beneficial_creature_target && !has_own_creature {
        penalty += ctx.penalties().wasted_cast_penalty;
    }

    // Harmful creature-only spell (e.g. Murder) but no targetable opponent
    // creatures. A MIXED spell carrying a useful wipe line (`DestroyAll`,
    // CR 701.8) is NOT a whiff even when every opposing creature is
    // hexproof/protected: the wipe is NON-targeted and hits the population
    // (CR 115.10a), so consult the resolver-mirroring mass seam before
    // charging the no-target penalty.
    if has_harmful_creature_only_target
        && !has_targetable_opponent_creature
        && !ctx.has_opposing_mass_population()
    {
        penalty += ctx.penalties().wasted_cast_penalty;
    }

    // Harmful creature-only spell whose damage is provably non-lethal against
    // EVERY legal target (CR 704.5g): committing a whiff burns the card. The
    // existing `lethal_to_creature` branch above (is_useful_removal_target)
    // only detects provable non-lethality for FIXED damage amounts; for a
    // dynamic amount (Slash of Light's "number of creatures you control +
    // number of Equipment you control") it fails open as `None` -> "useful",
    // so it never fires. `burn_whiff` resolves the amount live
    // (CR 120.3 / CR 701) via the `removal_lethality` damage model. This soft
    // penalty is for the whiff it doesn't refuse outright: synergy / prowess /
    // storm-type spellslinger policies may still prefer to cast for
    // cast-triggers.
    if has_harmful_creature_only_target && has_targetable_opponent_creature && whiff.is_some() {
        penalty += ctx.penalties().wasted_cast_penalty;
    }

    // Harmful bounce with no opposing legal targets will force a self-bounce line.
    if has_harmful_bounce && !has_opponent_bounce_target(ctx, &effects) {
        penalty += ctx.penalties().wasted_cast_penalty;
    }

    penalty += etb_whiff_penalty;

    penalty += copy_whiff_penalty;

    penalty += legend_penalty;

    // Penalize pump spells during opponent's combat that would require tapping creature
    // mana sources. auto_tap prefers pure lands (tier 0) over non-land dorks (tier 1),
    // so creature sources are only tapped when lands can't cover the full mana cost.
    // Tapping a creature dork for mana removes it as a potential blocker — pumping a
    // creature that can't block afterwards is a wasted combat trick.
    let has_pump = effects.iter().any(|e| {
        matches!(e, Effect::Pump { .. } | Effect::DoublePT { .. })
            && matches!(effect_polarity(e), EffectPolarity::Beneficial)
    });
    if has_pump {
        let own_turn = !players::is_opponent(
            ctx.state,
            ctx.ai_player,
            turn_control::turn_decision_maker(ctx.state),
        );
        if !own_turn
            && matches!(
                ctx.state.phase,
                Phase::BeginCombat | Phase::DeclareAttackers | Phase::DeclareBlockers
            )
        {
            penalty += pump_taps_blocker_penalty(ctx);
        }
    }

    penalty
}

/// Penalise accepting an optional effect when the life cost would be lethal or near-lethal.
/// Applies to ETB replacements like Multiversal Passage ("pay 2 life or enter tapped").
fn score_optional_effect_accept(_ctx: &PolicyContext<'_>) -> f64 {
    0.0
}

fn optional_effect_life_cost_is_lethal(ctx: &PolicyContext<'_>) -> bool {
    let WaitingFor::OptionalEffectChoice {
        player, source_id, ..
    } = &ctx.state.waiting_for
    else {
        return false;
    };
    let life = ctx.state.players[player.0 as usize].life;
    let Some(cost) = optional_effect_life_cost(ctx, *source_id) else {
        return false;
    };
    life <= cost
}

/// Worst-case life payment across every reachable branch of a source object's optional
/// replacement definitions.
///
/// CR 119.6 / CR 704.5a: a player at 0 or less life loses the game as a state-based
/// action, so accepting an optional "pay N life" effect that brings the AI to 0 or
/// below is self-lethal. The life cost can live in any branch of the ability tree
/// (`sub_ability` / `else_ability` / modal modes), so we collect *all* reachable
/// `LoseLife` effects via [`collect_definition_effects`] (the shared comprehensive
/// walker) rather than only descending the `sub_ability` chain, and take the MAX
/// payment as the worst case.
///
/// Non-`Fixed` amounts are resolved against live game state via the engine's
/// `resolve_quantity`; a value that resolves non-positive is treated as a 0-life
/// payment (no self-harm) rather than silently dropped.
fn optional_effect_life_cost(ctx: &PolicyContext<'_>, source_id: ObjectId) -> Option<i32> {
    let obj = ctx.state.objects.get(&source_id)?;
    obj.replacement_definitions
        .iter_unchecked()
        .filter(|r| matches!(r.mode, ReplacementMode::Optional { .. }))
        .filter_map(|r| r.execute.as_deref())
        .flat_map(collect_definition_effects)
        .filter_map(|effect| match effect {
            Effect::LoseLife { amount, .. } => {
                Some(resolve_quantity(ctx.state, amount, ctx.ai_player, source_id).max(0))
            }
            _ => None,
        })
        .max()
}

/// CR 614.1c + CR 707.2: an "enters as a copy" replacement is what gives a
/// clone-class permanent its characteristics — the printed card is a bodyless
/// 0/0 shell. With no legal copy source it enters as that shell and CR 704.5f
/// puts it straight into its owner's graveyard, so the cast is wasted.
///
/// A copy source is chosen while the permanent enters, not targeted, so the
/// presence question goes to the engine's `find_copy_targets` (which reads the
/// source zone off the filter and ignores hexproof/shroud) rather than to
/// `find_legal_targets`.
fn copy_source_whiff_penalty(
    ctx: &PolicyContext<'_>,
    facts: &crate::cast_facts::CastFacts<'_>,
) -> f64 {
    // Card-local gates first — only a clone-class candidate reaches the scan.
    let Some(filter) = facts.requires_copy_source_on_entry else {
        return 0.0;
    };
    // CR 704.5f kills only a creature whose toughness is 0 or less. A bodied
    // clone (Sakashima the Impostor 3/1, Hulking Metamorph 7/7) survives an
    // un-copied entry, and a non-creature copier has no toughness at all.
    if !facts.is_creature()
        || !facts
            .object
            .copiable_base_toughness(Reader::Outside)
            .is_some_and(|toughness| toughness <= 0)
    {
        return 0.0;
    }
    // CR 607.2a: The Mimeoplasm's copy source is one of the cards exiled by its
    // own linked entry cost, so it is established only after that cost is paid
    // and a pre-payment lookup cannot disqualify the replacement. The engine's
    // replacement applicability check skips this filter for the same reason.
    if matches!(filter, TargetFilter::ExiledCardByIndex { .. }) {
        return 0.0;
    }
    if find_copy_targets(ctx.state, filter, facts.object.id, ctx.ai_player, None).is_empty() {
        ctx.penalties().wasted_cast_penalty
    } else {
        0.0
    }
}

/// Check if any ETB trigger on the permanent has a valid target on the battlefield.
/// Uses the trigger's execute ability's target filter(s) and validates against live game state.
fn etb_trigger_has_valid_targets(
    ctx: &PolicyContext<'_>,
    facts: &crate::cast_facts::CastFacts<'_>,
) -> bool {
    let source_id = match &ctx.candidate.action {
        GameAction::CastSpell { object_id, .. } => *object_id,
        _ => return true, // Not a cast action — assume valid
    };

    for trigger in &facts.immediate_etb_triggers {
        let Some(execute) = &trigger.execute else {
            continue;
        };
        // Walk the trigger's effect chain looking for targeted effects.
        // CR 702.11/702.16/702.18 + CR 608.2b: targeting legality (and the
        // correct zone enumeration for the filter) is owned by the engine, so
        // ask `find_legal_targets` rather than re-deriving candidate zones and
        // applying a property-only `matches_target_filter` that ignores
        // Shroud/Hexproof/Protection.
        let mut node = Some(execute.as_ref());
        while let Some(def) = node {
            // CR 115.1: a `TargetOnly` node declares the target a later
            // instruction acts on ("choose target face-up exiled card. Its
            // owner shuffles it into their library", Riftsweeper); the bound
            // move after it declares nothing of its own.
            let declared = match def.effect.as_ref() {
                Effect::TargetOnly { target } => Some(target),
                effect => extract_target_filter(effect),
            };
            if let Some(filter) = declared {
                if !find_legal_targets(ctx.state, filter, ctx.ai_player, source_id).is_empty() {
                    return true;
                }
            }
            node = def.sub_ability.as_deref();
        }
    }

    false
}

fn has_opponent_bounce_target(ctx: &PolicyContext<'_>, effects: &[&Effect]) -> bool {
    let Some(source) = ctx.source_object() else {
        return false;
    };

    effects
        .iter()
        .filter(|effect| is_hostile_or_neutral_bounce(effect))
        .filter_map(|effect| match effect {
            Effect::Bounce { target, .. } => Some(target),
            _ => None,
        })
        // CR 702.11/702.16/702.18: defer targeting legality to the engine.
        // `matches_target_filter` is a property filter only and would not
        // reject Shroud/Hexproof/Protection targets, letting a bounce that can
        // only legally hit our own creatures look like a clean opponent line.
        .any(|target| ctx.has_legal_opponent_creature_target(target, source.id, |_| true))
}

/// Whether a harmful Aura has an opposing host worth casting it for. One that
/// takes control of its host gains from any permanent; the rest are priced against
/// creatures.
fn harmful_aura_has_opposing_host(ctx: &PolicyContext<'_>) -> bool {
    let Some(source) = ctx.source_object() else {
        return true;
    };
    let Some(filter) = source.keywords.iter().find_map(|keyword| match keyword {
        Keyword::Enchant(filter) => Some(filter),
        _ => None,
    }) else {
        return true;
    };
    // CR 613.1b: "You control enchanted land" takes the land.
    let takes_control = source.static_definitions.iter_unchecked().any(|granted| {
        granted
            .modifications
            .contains(&ContinuousModification::ChangeController)
    });
    if !takes_control {
        return ctx.has_legal_opponent_creature_target(filter, source.id, |_| true);
    }
    find_legal_targets(ctx.state, filter, ctx.ai_player, source.id)
        .into_iter()
        .any(|target| {
            matches!(target, TargetRef::Object(id)
            if ctx.state.objects.get(&id).is_some_and(|host| {
                players::is_opponent(ctx.state, ctx.ai_player, host.controller)
            }))
        })
}

/// Resolve the harmful creature-only effect's target filter and check, via the
/// engine, whether a legal opponent-creature target exists. Returns `true` when
/// the effect carries no usable filter (fail-open: don't over-penalize an
/// effect we can't analyze).
fn harmful_effect_has_opponent_creature_target(ctx: &PolicyContext<'_>, effect: &Effect) -> bool {
    let Some(filter) = extract_target_filter(effect) else {
        return true;
    };
    let Some(source) = ctx.source_object() else {
        return true;
    };
    let effects = ctx.effects();
    ctx.has_legal_opponent_creature_target(filter, source.id, |id| {
        is_useful_removal_target(ctx, id, &effects)
    })
}

/// Whether a removal target is worth casting at: the AI can pay any ward cost
/// (CR 702.21a — otherwise the spell is merely countered) and the spell can
/// actually kill it. Provably non-lethal damage / shrink (CR 704.5f/g) is a
/// wasted cast. Variable-X effects and non-damage removal (Destroy, Exile,
/// Bounce) stay useful, since `lethal_to_creature` returns `None` for them.
fn is_useful_removal_target(ctx: &PolicyContext<'_>, id: ObjectId, effects: &[&Effect]) -> bool {
    if let Some(object) = ctx.state.objects.get(&id) {
        if let Some(ward) = ward_cost_against_ai(ctx, object) {
            if !can_pay_ward_cost(ctx, ward, object) {
                return false;
            }
        }
    }
    lethal_to_creature(ctx.state, id, effects) != Some(false)
}

fn is_hostile_or_neutral_bounce(effect: &&Effect) -> bool {
    let Effect::Bounce { .. } = effect else {
        return false;
    };
    !matches!(
        extract_target_filter(effect),
        Some(TargetFilter::Typed(typed))
            if matches!(typed.controller, Some(engine::types::ability::ControllerRef::You))
    )
}

/// Polarity of the pending spell/ability *for whoever fills one target slot*,
/// resolved as a three-way ladder shared by the player arm, the object arm and
/// the own-permanent veto so all three read one signal.
///
/// 1. The per-target impact (`targeted_player_impact` / `targeted_object_impact`)
///    when it is outside the preference band. A `Some(0.0)` is deliberately NOT
///    a signal: Strength of the Tajuru's chain matches this candidate only
///    through its `TargetOnly` marker (Contextual, 0.0) while the real
///    `PutCounter{+1/+1}` payoff is keyed to `ParentTarget` and matches no
///    filter here, so reading `Some(0.0)` as "not beneficial" made the AI
///    prefer the opponent's creature.
/// 2. The spell-level aggregate impact.
/// 3. The dominant effect's own polarity.
///
/// `Contextual` out means no layer had a signal — callers fall back to
/// `is_spell_beneficial` (which additionally resolves Mutate, mass-effect
/// survivors and Aura statics), and the veto stands down entirely.
fn slot_polarity(ctx: &PolicyContext<'_>, targeted_impact: Option<f64>) -> EffectPolarity {
    if let Some(impact) = targeted_impact {
        if impact > PLAYER_IMPACT_PREFERENCE_BAND {
            return EffectPolarity::Beneficial;
        }
        if impact < -PLAYER_IMPACT_PREFERENCE_BAND {
            return EffectPolarity::Harmful;
        }
    }

    let aggregate = aggregate_player_impact(ctx);
    if aggregate > PLAYER_IMPACT_PREFERENCE_BAND {
        return EffectPolarity::Beneficial;
    }
    if aggregate < -PLAYER_IMPACT_PREFERENCE_BAND {
        return EffectPolarity::Harmful;
    }

    ctx.effects()
        .first()
        .map_or(EffectPolarity::Contextual, |effect| effect_polarity(effect))
}

/// [`slot_polarity`] resolved to "beneficial for whoever fills this slot",
/// falling back to the spell-level polarity when no layer carried a signal.
fn slot_is_beneficial(
    ctx: &PolicyContext<'_>,
    targeted_impact: Option<f64>,
    spell_beneficial: bool,
) -> bool {
    match slot_polarity(ctx, targeted_impact) {
        EffectPolarity::Beneficial => true,
        EffectPolarity::Harmful => false,
        EffectPolarity::Contextual => spell_beneficial,
    }
}

/// Riders that make aiming a harmful-looking effect at the AI's OWN permanent
/// the deliberate play. Both are keyed to the target itself, so a payoff that
/// merely follows the target wherever it lands (Beast Within's "its controller
/// creates a 3/3", which gifts the token to whoever controlled the destroyed
/// permanent) can never buy an exemption.
fn is_deliberate_self_target_rider(effect: &&Effect) -> bool {
    // A bounce whose filter can legally reach anyone is a value play on one's
    // own permanent (re-buy an ETB, rescue it in response to removal).
    // `score_pre_cast` excludes `Effect::Bounce` from its harmful-target class
    // for exactly this reason. The `controller: You` half needs no arm: such a
    // slot never offers an opponent-controlled object, so the veto below cannot
    // fire on it anyway.
    if is_hostile_or_neutral_bounce(effect) {
        return true;
    }
    // Flicker exiles the target and returns it as a new object, so
    // aiming it at one's own permanent is the entire point of the card. The
    // return leg names the exiled target either directly (`ParentTarget` —
    // Cloudshift, Acrobatic Maneuver) or through the chain's tracked set
    // (`TrackedSet` — Flicker, Ephemerate, Ghostly Flicker); both are the same
    // "return it to the battlefield" clause and neither may be vetoed.
    matches!(
        effect,
        Effect::ChangeZone {
            destination: Zone::Battlefield,
            target: TargetFilter::ParentTarget | TargetFilter::TrackedSet { .. },
            ..
        }
    )
}

/// At a single-object target slot, refuse to spend a harmful spell on
/// a permanent the AI's team controls while that same slot still offers an
/// opponent-controlled object. Without this the only residual signal was
/// `score_target_object`'s `controller_delta * 2.0`; a land carries no creature
/// value, so "Beast Within my own Forest" priced at −2.0 and was routinely
/// outvoted by the 3/3 Beast the search eval saw the AI gaining.
///
/// Slot-local by construction: the alternatives come from the engine's
/// current-slot authority (`current_target_selection_targets`, the same
/// `selection.current_legal_targets` the candidate list itself was issued from),
/// never a board-wide `find_legal_targets` sweep.
///
/// Scope is `ChooseTarget { Some(Object) }` only. A `SelectTargets` submission
/// commits a whole subset at once, where "an opponent's object is still
/// available" is not a per-slot question; those stay on the scoring path.
fn own_permanent_with_opponent_alternative(
    ctx: &PolicyContext<'_>,
    object_id: ObjectId,
    reading: SlotReading,
) -> Option<PolicyReason> {
    if !matches!(
        ctx.candidate.action,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(_))
        }
    ) {
        return None;
    }

    let object = ctx.state.objects.get(&object_id)?;
    if players::is_opponent(ctx.state, ctx.ai_player, object.controller) {
        return None;
    }

    if ctx.effects().iter().any(is_deliberate_self_target_rider) {
        return None;
    }

    match reading {
        SlotReading::Helps | SlotReading::Survives | SlotReading::NoOp => return None,
        SlotReading::Takes(rider) if untaps_own(ctx, object, rider) => return None,
        SlotReading::Hurts if goes_back_to_an_opponent_this_turn(ctx, object) => return None,
        SlotReading::Hurts | SlotReading::Takes(_) | SlotReading::Unread => {}
    }

    if slot_polarity(ctx, targeted_object_impact(ctx, object_id)) != EffectPolarity::Harmful {
        return None;
    }

    current_target_selection_targets(ctx.state)?
        .iter()
        .any(|target| match target {
            TargetRef::Object(id) => ctx.state.objects.get(id).is_some_and(|object| {
                players::is_opponent(ctx.state, ctx.ai_player, object.controller)
            }),
            TargetRef::Player(_) => false,
        })
        .then(|| PolicyReason::new("anti_self_harm_own_permanent_with_opponent_target"))
}

/// Whether a steal spell aimed at a permanent the AI already controls is a way to
/// untap it.
fn untaps_own(ctx: &PolicyContext<'_>, object: &GameObject, rider: StealRider) -> bool {
    rider == StealRider::UntapsAndHelps && object.tapped && object.controller == ctx.ai_player
}

/// CR 108.3 + CR 514.2: whether the AI holds an opponent's permanent only until
/// the cleanup step, so that spending it costs the AI nothing it would keep.
fn goes_back_to_an_opponent_this_turn(ctx: &PolicyContext<'_>, object: &GameObject) -> bool {
    if object.controller != ctx.ai_player
        || !players::is_opponent(ctx.state, ctx.ai_player, object.owner)
    {
        return false;
    }
    let mut holds = ctx
        .state
        .transient_continuous_effects
        .iter()
        .filter(|effect| {
            effect.controller == ctx.ai_player
                && effect.affected == TargetFilter::SpecificObject { id: object.id }
                && effect
                    .modifications
                    .contains(&ContinuousModification::ChangeController)
        })
        .peekable();
    holds.peek().is_some() && holds.all(|effect| effect.duration == Duration::UntilEndOfTurn)
}

/// Refuse an ACTIVATION whose every legal target is a permanent the AI's team
/// controls, and whose effect on that permanent is harmful.
///
/// # Activation only, deliberately
///
/// There is no `CastSpell` arm, and adding one is a mistake this function
/// already made once. [`PolicyContext::effects`]'s `CastSpell` arm walks every
/// printed `AbilityDefinition` on the source with no `kind` filter — activated
/// abilities included — unlike [`action_ability_definitions`], whose own
/// `CastSpell` arm carries `.filter(|ability| ability.kind == AbilityKind::Spell)`.
/// So a cast read its source's ACTIVATED abilities: casting Royal Assassin
/// ("{T}: Destroy target tapped creature") while the AI controlled a tapped
/// creature and the opponent controlled none produced an own-board-only pool
/// from an ability that was not even activatable yet, and hard-rejected the
/// spell — deleting the candidate, since a `Reject` is `-inf`. The AI refused
/// to deploy Royal Assassin exactly when it was ahead on board.
///
/// The CR argument below reaches only the activation case, and the cast case is
/// already priced: `score_pre_cast` charges `wasted_cast_penalty` for a harmful
/// creature-only spell with no reachable opponent target, softly and by
/// deliberate design. See `cast_arm` in
/// `policies/tests/own_board_only_activation_repro.rs`.
///
/// CR 601.2c + CR 601.2h + CR 602.2b: targets are announced at 601.2c and costs
/// are paid at 601.2h, and CR 602.2b applies that whole 601.2b–i sequence to
/// activating an ability. Both steps therefore happen inside ONE atomic
/// process. By the time any target-step policy is consulted the activation cost
/// is already spent and the ability is on the stack, so a veto there cannot give
/// back a sacrificed creature. **The activation decision is the last window in
/// which the AI can decline**, which is why this lives on the pre-cast arm
/// rather than beside its target-step sibling.
///
/// [`own_permanent_with_opponent_alternative`] is that sibling, and it cannot
/// cover this case by construction: it fires only while the SAME slot still
/// offers an opponent-controlled object to prefer instead. When the AI's own
/// board is the ENTIRE legal target pool there is no alternative, so it stands
/// down — which is how a "{T}, Sacrifice this creature: it deals 2 damage to
/// target attacking or blocking creature" outlet came to be spent shooting the
/// AI's own lone attacker.
///
/// Board-wide by design, unlike that slot-local sibling: the question here is
/// "does this action have anywhere worth going at all", and CR 115.2 makes
/// target legality the engine's to answer — so it asks `find_legal_targets`,
/// which already honours hexproof, shroud, protection and ward.
fn harmful_activation_reaches_only_own_board(ctx: &PolicyContext<'_>) -> Option<PolicyReason> {
    let source = ctx.source_object()?;
    let effects = ctx.effects();

    // Own bounce / flicker: aiming these at one's own permanent IS the play.
    if effects.iter().any(is_deliberate_self_target_rider) {
        return None;
    }

    // CR 115.10a: a MASS leg (`DestroyAll`, `DamageAll`) is NON-targeted, so it
    // clears an opposing population that targeting cannot reach at all —
    // hexproof (CR 702.11b gates targeting only), shroud, protection. A chain
    // carrying one is a real removal line no matter what its targeted leg can
    // see, so consult the same resolver-mirroring mass seam `score_pre_cast`
    // uses for its own no-target branch rather than re-deriving it.
    if ctx.has_opposing_mass_population() {
        return None;
    }

    // A chained leg like `Effect::Draw` carries NO target slot
    // (`extract_target_filter` returns `None` for it — the field exists on
    // the type, defaulting to `Controller`, but the variant is simply absent
    // from that function's match arms), so it is invisible to the per-effect
    // loop below by construction. "Destroy target creature. Draw a card."
    // (Garruk, Cursed Huntsman's [-3], and the same shape on Vraska, Relic
    // Seeker and Teferi, Time Raveler) is a real, engine-guaranteed payoff
    // this veto must not blind itself to just because the Destroy leg's only
    // legal target is the AI's own creature — the same reasoning
    // `score_selected_modes` already uses one level up: "the engine has
    // already removed modes with no legal target at all ... so this mode IS
    // playable."
    //
    // Global `effect_polarity` alone is NOT sufficient evidence, though:
    // `effect_polarity(Effect::Draw)` is unconditionally `Beneficial`
    // regardless of WHO draws, and `extract_target_filter` never surfaces
    // that recipient for the loop to check either — so a blanket
    // "no target filter + Beneficial" reading would ALSO stand down for
    // "Destroy target creature. Target opponent draws a card" (a pure gift,
    // not a payoff) and for an AI-directed draw off an empty library (no
    // payoff, and CR 121.3's own SBA loss risk). `untargeted_effect_confirms_ai_payoff`
    // resolves the actual recipient for each such shape and, for Draw
    // specifically, also requires the engine's own delivery authority.
    if effects
        .iter()
        .any(|effect| untargeted_effect_confirms_ai_payoff(ctx, effect))
    {
        return None;
    }

    let mut harmful_own_board_effects = 0i64;
    for effect in &effects {
        let Some(filter) = extract_target_filter(effect) else {
            continue;
        };
        let targets = find_legal_targets(ctx.state, filter, ctx.ai_player, source.id);
        // An EMPTY pool is the WHIFF case, already priced by `score_pre_cast`'s
        // `wasted_cast_penalty` branches. Charging it again here would
        // double-book one mistake as two.
        if targets.is_empty() {
            continue;
        }

        let reaches_beyond_own_board = targets.iter().any(|target| match target {
            TargetRef::Object(id) => ctx.state.objects.get(id).is_none_or(|object| {
                players::is_opponent(ctx.state, ctx.ai_player, object.controller)
            }),
            // CR 115.4: a player slot the AI can point at an opponent is a real
            // alternative, so the pool is not own-board-only.
            TargetRef::Player(player) => players::is_opponent(ctx.state, ctx.ai_player, *player),
        });
        if reaches_beyond_own_board {
            return None;
        }

        match effect_polarity(effect) {
            EffectPolarity::Harmful => harmful_own_board_effects += 1,
            // A beneficial or contextual leg confined to the AI's own board is
            // the ability working exactly as printed — a self-pump, a regrowth,
            // a counter placed on its own source. Never veto those.
            EffectPolarity::Beneficial | EffectPolarity::Contextual => return None,
        }
    }

    if harmful_own_board_effects == 0 {
        return None;
    }

    // An aristocrats board turns the AI's own creature dying into a PAYOFF
    // (CR 603.2 death triggers), so pointing a harmful effect at its own
    // creature can be the correct line there. Reuses the same death-trigger
    // census `FreeOutletActivationPolicy` gates on rather than re-deriving it.
    let features = ctx
        .context
        .session
        .features
        .get(&ctx.ai_player)
        .cloned()
        .unwrap_or_default();
    if count_death_triggers_on_board(
        ctx.state,
        ctx.ai_player,
        &features.aristocrats.death_trigger_names,
    ) > 0
    {
        return None;
    }

    Some(
        PolicyReason::new("anti_self_harm_harmful_activation_own_board_only")
            .with_fact("harmful_own_board_effects", harmful_own_board_effects),
    )
}

/// Does `effect` deliver a real, AI-received payoff, for the untargeted
/// resource shapes `extract_target_filter` never exposes a slot for
/// (`Draw`, `GainLife`, `Token`, `Mana`, `SearchLibrary`)?
///
/// `effect_polarity` alone answers a DIFFERENT, WEAKER question — "is this
/// kind of effect beneficial in the abstract" — true for `Effect::Draw`
/// regardless of who draws. This function answers the one
/// [`harmful_activation_reaches_only_own_board`] actually needs: does the
/// AI, specifically, receive it, and — where the engine exposes a delivery
/// authority — can it actually be delivered rather than fizzle as a no-op.
///
/// Every field checked here (`target`/`player`/`owner`/`target_player`) is a
/// PLAYER-SCOPE role, never a CR 115 target: none of these effects announce a
/// target, so there is nothing wrong with `extract_target_filter` omitting
/// them — the bug this closes is upstream of that, in treating "beneficial in
/// the abstract" as "beneficial to the AI".
fn untargeted_effect_confirms_ai_payoff(ctx: &PolicyContext<'_>, effect: &Effect) -> bool {
    // CR 601.2c + CR 115: none of these five roles are ever announced as a
    // target, so resolving "is it the AI" is exactly `TargetFilter::Controller`
    // — the activating player — with everything else read conservatively as
    // NOT provably the AI, matching this function's fail-closed contract.
    let resolves_to_ai = |role: &TargetFilter| matches!(role, TargetFilter::Controller);

    match effect {
        // CR 121.1 + CR 121.3: a draw is a payoff only if the AI is the one
        // drawing AND the draw can actually be delivered — an empty library,
        // an exhausted per-turn limit, a `CantDraw` static, or a replacement
        // that removes the draw all make it a no-op (and an empty-library draw
        // is a state-based LOSS, the opposite of a payoff). `resolves_to_ai`
        // mirrors `draw_payoff::draws_controller`'s exact check; `can_draw_at_least_one`
        // is the same delivery authority that policy pays for its bonus with.
        Effect::Draw { target, .. } => {
            resolves_to_ai(target) && can_draw_at_least_one(ctx.state, ctx.ai_player)
        }
        // CR 119.3: same recipient shape as Draw. No engine delivery authority
        // exists for lifegain (unlike drawing from an empty library, CR 119
        // has no analogous SBA risk from gaining zero life), so ownership is
        // the whole question here.
        Effect::GainLife { player, .. } => resolves_to_ai(player),
        // CR 111.7: the player who creates/owns the token(s).
        Effect::Token { owner, .. } => resolves_to_ai(owner),
        // CR 605: the common, unmarked shape adds to the ACTIVATING player's
        // own pool (no explicit role at all). An explicit `ManaTargetRole`
        // (Jetfire-class "target player adds...") names some OTHER player's
        // pool or count source and is not provably AI-directed, so it fails
        // closed rather than assume the common case.
        Effect::Mana { target, .. } => target.is_none(),
        // CR 701.23a: whose library is searched (defaults to the controller's
        // — the AI's, for an ability the AI is activating). Says nothing about
        // the DESTINATION of what's found; that is a separate, chained
        // `ChangeZone` effect this same effect list carries as its own entry,
        // which `extract_target_filter` already covers and this loop already
        // visits on its own iteration — so this arm answers only the
        // ownership half, by design, not the whole tutor.
        Effect::SearchLibrary { target_player, .. } => {
            target_player.as_ref().is_none_or(resolves_to_ai)
        }
        _ => false,
    }
}

/// CR 601.2b + CR 700.2a: a mode is chosen while the spell is being cast (or
/// the ability put on the stack), one step BEFORE targets. Since
/// [`PolicyContext::effects`] now reports exactly the modes a `SelectModes`
/// candidate commits to, the same three-way [`slot_polarity`] ladder the target
/// arms use can price the branch itself: penalise a harmful mode whose own
/// target filter describes nothing but the AI's own board. Witherbloom Charm
/// chose "Destroy target nonland permanent with mana value 2 or less" while its
/// own Signet was the only permanent matching that filter.
///
/// A soft penalty, not a Reject. The engine has already removed modes with no
/// legal target at all (`filter_modes_by_target_legality`, CR 700.2a), so this
/// mode IS playable, and a modal card whose every mode is poor still has to
/// pick one — the veto belongs at the target step
/// ([`own_permanent_with_opponent_alternative`]), where an alternative exists.
///
/// Root-only, and card-local by construction: one `state.battlefield` property
/// scan per selected harmful mode, never `find_legal_targets`. The question is
/// "does this filter describe anything an opponent controls", not target
/// legality — hexproof and friends are the target step's business.
fn score_selected_modes(ctx: &PolicyContext<'_>) -> f64 {
    if !ctx.at_root() {
        return 0.0;
    }

    let effects = ctx.effects();
    if effects.iter().any(is_deliberate_self_target_rider) {
        return 0.0;
    }
    if slot_polarity(ctx, None) != EffectPolarity::Harmful {
        return 0.0;
    }

    let Some(source) = ctx.source_object() else {
        return 0.0;
    };
    let filter_ctx = FilterContext::from_source(ctx.state, source.id);

    let only_own_board = effects
        .iter()
        .filter(|effect| matches!(effect_polarity(effect), EffectPolarity::Harmful))
        .filter_map(|effect| extract_target_filter(effect))
        .filter(|filter| filter_is_object_population(filter))
        .filter(|filter| filter_can_reach_an_opponent(filter))
        .any(|filter| filter_reaches_only_own_permanents(ctx, filter, &filter_ctx));

    if only_own_board {
        ctx.penalties().wasted_cast_penalty
    } else {
        0.0
    }
}

/// CR 115.4: an "any target" / player-reference filter can still be aimed at an
/// opponent, so a battlefield scan is NOT the whole legal-target space for it
/// and a mode carrying one is never "own board only". Only a filter whose every
/// leaf is a typed object population can be answered by scanning permanents.
fn filter_is_object_population(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(_) => true,
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            !filters.is_empty() && filters.iter().all(filter_is_object_population)
        }
        _ => false,
    }
}

/// A filter that names only the AI's own permanents (`controller: You`) can
/// never match an opponent's board, so "no opponent matched" is vacuously true
/// for it and every such mode would be penalised unconditionally: Orzhov Charm's
/// self-bounce, Light the Way, Paths of Tuinvale, Alley Evasion, You're Ambushed
/// on the Road, Airbender's Reversal, Clash of the Eikons, Nexus Mentality.
/// Aiming a "harmful" effect at your own board IS the mode there. Mirrors the
/// `controller: You` exclusion [`is_hostile_or_neutral_bounce`] applies for
/// `score_pre_cast`.
fn filter_can_reach_an_opponent(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(typed) => !matches!(
            typed.controller,
            Some(engine::types::ability::ControllerRef::You)
        ),
        // Every conjunct must be satisfiable by an opponent's permanent.
        TargetFilter::And { filters } => filters.iter().all(filter_can_reach_an_opponent),
        TargetFilter::Or { filters } => filters.iter().any(filter_can_reach_an_opponent),
        // Unreachable through `filter_is_object_population`, which admits only
        // the three arms above; conservative for any future caller.
        _ => false,
    }
}

/// True when at least one permanent the AI's team controls matches `filter` and no
/// permanent an opponent controls does.
fn filter_reaches_only_own_permanents(
    ctx: &PolicyContext<'_>,
    filter: &TargetFilter,
    filter_ctx: &FilterContext<'_>,
) -> bool {
    let mut reaches_own = false;
    for &id in ctx.state.battlefield.iter() {
        let Some(object) = ctx.state.objects.get(&id) else {
            continue;
        };
        if !matches_target_filter(ctx.state, id, filter, filter_ctx) {
            continue;
        }
        if players::is_opponent(ctx.state, ctx.ai_player, object.controller) {
            return false;
        }
        reaches_own = true;
    }
    reaches_own
}

/// A recipient check asks about the AI's own seat; only harm scoring uses the team.
fn ai_controls_a_creature(ctx: &PolicyContext<'_>) -> bool {
    ctx.state.battlefield.iter().any(|&id| {
        ctx.state.objects.get(&id).is_some_and(|object| {
            object.controller == ctx.ai_player
                && object.card_types.core_types.contains(&CoreType::Creature)
        })
    })
}

/// CR 601.2c + CR 702.18a: whether the AI controls a creature this spell can
/// help. A spell that announces its creatures needs one it may target.
fn beneficial_spell_reaches_an_own_creature(ctx: &PolicyContext<'_>) -> bool {
    if !ai_controls_a_creature(ctx) {
        return false;
    }
    let Some(source) = ctx.source_object() else {
        return true;
    };
    let mut announced = ctx
        .effects_without_created_token_placements()
        .into_iter()
        // A creature card put onto the battlefield is not a creature the spell
        // helps, and may come from an opponent's graveyard.
        .filter(|effect| {
            !matches!(
                effect,
                Effect::ChangeZone {
                    destination: Zone::Battlefield,
                    ..
                }
            )
        })
        .filter(|effect| {
            matches!(effect, Effect::TargetOnly { .. })
                || effect_polarity(effect) == EffectPolarity::Beneficial
        })
        .filter_map(extract_target_filter_from_effect)
        .filter(|filter| filter_admits_creature(filter))
        .peekable();
    announced.peek().is_none()
        || announced.any(|filter| {
            find_legal_targets(ctx.state, filter, ctx.ai_player, source.id)
                .iter()
                .any(|target| {
                    matches!(target, TargetRef::Object(id)
                        if ctx.state.objects.get(id).is_some_and(|object| object.controller == ctx.ai_player))
                })
        })
}

/// `reading` is what filling the slot at `position` of the submission with
/// `target` does to it.
fn target_reject_reason(
    ctx: &PolicyContext<'_>,
    position: usize,
    target: &TargetRef,
    reading: SlotReading,
) -> Option<PolicyReason> {
    match target {
        TargetRef::Player(player_id) => {
            if let Some(impact) = exact_pending_player_impact(ctx, target) {
                let prefers_self = impact > 0.0;
                let is_friendly = !players::is_opponent(ctx.state, ctx.ai_player, *player_id);
                return (impact != 0.0 && prefers_self != is_friendly)
                    .then(|| PolicyReason::new("anti_self_harm_wrong_player_target"));
            }

            let is_friendly = !players::is_opponent(ctx.state, ctx.ai_player, *player_id);
            // A clear reading rejects the wrong side only while the slot offers the
            // right one. With the wrong side alone, the general heuristic decides.
            let wanted_friendly = match reading {
                SlotReading::NoOp => return None,
                SlotReading::Helps => Some(true),
                SlotReading::Hurts => Some(false),
                SlotReading::Survives | SlotReading::Takes(_) | SlotReading::Unread => None,
            };
            if let Some(wanted_friendly) = wanted_friendly {
                let right_side_offered =
                    slot_targets(ctx, position)
                        .iter()
                        .any(|offered| match offered {
                            TargetRef::Player(offered) => {
                                players::is_opponent(ctx.state, ctx.ai_player, *offered)
                                    != wanted_friendly
                            }
                            TargetRef::Object(_) => false,
                        });
                if right_side_offered {
                    return (is_friendly != wanted_friendly)
                        .then(|| PolicyReason::new("anti_self_harm_wrong_player_target"));
                }
            }

            let beneficial = is_spell_beneficial(ctx);
            if !is_friendly && !beneficial {
                if let Some(damage) = extract_damage_amount(&ctx.effects()) {
                    let opponent_life = ctx.state.players[player_id.0 as usize].life;
                    if damage >= opponent_life {
                        return None;
                    }
                }
            }

            let prefers_self =
                slot_is_beneficial(ctx, targeted_player_impact(ctx, *player_id), beneficial);

            (prefers_self != is_friendly)
                .then(|| PolicyReason::new("anti_self_harm_wrong_player_target"))
        }
        TargetRef::Object(object_id) => {
            if target_is_sacrificed_source(ctx, *object_id) {
                return Some(PolicyReason::new("anti_self_harm_sacrificed_source_target"));
            }

            if let Some(reason) = own_permanent_with_opponent_alternative(ctx, *object_id, reading)
            {
                return Some(reason);
            }

            let source = ctx.source_object()?;
            let target = ctx.state.objects.get(object_id)?;
            (source
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Aura")
                && matches!(aura_polarity(source), EffectPolarity::Beneficial)
                && players::is_opponent(ctx.state, ctx.ai_player, target.controller))
            .then(|| PolicyReason::new("anti_self_harm_beneficial_aura_opponent_target"))
        }
    }
}

fn score_target_ref(ctx: &PolicyContext<'_>, position: usize, target: &TargetRef) -> f64 {
    if matches!(target, TargetRef::Player(_))
        && exact_pending_player_impact(ctx, target) == Some(0.0)
    {
        return 0.0;
    }
    let reading = slot_reading(ctx, position, target);
    if target_reject_reason(ctx, position, target, reading).is_some() {
        return 0.0;
    }

    let beneficial = is_spell_beneficial(ctx);
    match target {
        TargetRef::Player(_) if reading == SlotReading::NoOp => 0.0,
        // Past the clamp, so it outranks an opponent's graveyard.
        TargetRef::Player(player_id)
            if reading == SlotReading::Helps
                && ctx.effects().into_iter().any(is_player_graveyard_exile)
                && opponent_wants_card_in_graveyard(ctx, *player_id) =>
        {
            16.0
        }
        TargetRef::Player(player_id) => {
            let is_friendly = !players::is_opponent(ctx.state, ctx.ai_player, *player_id);

            // Lethal burn check: if damage would kill opponent, overwhelm all other targeting
            if !is_friendly && !beneficial {
                if let Some(damage) = extract_damage_amount(&ctx.effects()) {
                    let opponent_life = ctx.state.players[player_id.0 as usize].life;
                    if damage >= opponent_life {
                        return ctx.penalties().lethal_burn_bonus;
                    }
                }
            }

            4.0 + threat_level(ctx.state, ctx.ai_player, *player_id) * 8.0
        }
        TargetRef::Object(object_id) => match reading {
            SlotReading::Helps => score_target_object(ctx, *object_id, true),
            SlotReading::Hurts => score_target_object(ctx, *object_id, false),
            SlotReading::Takes(rider) => score_steal(ctx, *object_id, rider),
            SlotReading::Survives => {
                let friendly = ctx.state.objects.get(object_id).is_some_and(|object| {
                    !players::is_opponent(ctx.state, ctx.ai_player, object.controller)
                });
                // The reward alone: the permanent's own worth is not at stake, and a
                // free token must not outbid destroying an opposing permanent.
                if friendly {
                    TARGET_SIDE_VALUE
                } else {
                    -TARGET_SIDE_VALUE
                }
            }
            SlotReading::NoOp => 0.0,
            SlotReading::Unread => match own_copy_recipient(ctx, position) {
                Some(recipient) => score_copy_source(ctx, *object_id, recipient),
                None => {
                    let object_beneficial = slot_is_beneficial(
                        ctx,
                        targeted_object_impact(ctx, *object_id),
                        beneficial,
                    );
                    score_target_object(ctx, *object_id, object_beneficial)
                }
            },
        },
    }
}

/// CR 601.2c: the AI's own permanent that becomes a copy of whatever fills this
/// slot. The recipient is announced first.
fn own_copy_recipient<'a>(ctx: &'a PolicyContext<'_>, position: usize) -> Option<&'a GameObject> {
    let WaitingFor::TargetSelection {
        pending_cast,
        selection,
        ..
    } = &ctx.decision.waiting_for
    else {
        return None;
    };
    become_copy_recipient_slot_filter(&pending_cast.ability.effect)?;
    if position != 0 || selection.current_slot != 1 {
        return None;
    }
    let Some(Some(TargetRef::Object(id))) = selection.selected_slots.first() else {
        return None;
    };
    ctx.state
        .objects
        .get(id)
        .filter(|recipient| recipient.controller == ctx.ai_player)
}

/// What making the copy costs, so that turning a permanent into an equal one
/// scores below not doing it.
const COPY_ACTIVATION_PRICE: f64 = 2.0;

/// CR 707.2: the copy is worth what the copied permanent is, whoever controls it,
/// in place of what the recipient was, less what the legend rule then costs.
fn score_copy_source(ctx: &PolicyContext<'_>, object_id: ObjectId, recipient: &GameObject) -> f64 {
    let Some(object) = ctx.state.objects.get(&object_id) else {
        return -10.0;
    };
    let strips = ctx.effects().into_iter().any(copy_effect_strips_legendary);
    permanent_value(ctx.state, object)
        - permanent_value(ctx.state, recipient)
        - COPY_ACTIVATION_PRICE
        - copy_target_penalties(ctx.state, ctx.ai_player, None, object, strips)
}

/// The part of an object target's score that depends only on whose it is.
const TARGET_SIDE_VALUE: f64 = 2.0;

/// CR 613.1b: a steal is worth what it takes from an opponent, like removal, plus
/// the use of a tapped permanent it untaps. Aimed at a permanent the AI's team
/// already controls it gains at most that untap, which must stay below the price
/// of any opposing permanent.
fn score_steal(ctx: &PolicyContext<'_>, object_id: ObjectId, rider: StealRider) -> f64 {
    let hostile = score_target_object(ctx, object_id, false);
    let Some(object) = ctx.state.objects.get(&object_id) else {
        return hostile;
    };
    if players::is_opponent(ctx.state, ctx.ai_player, object.controller) {
        let untaps = object.tapped && ctx.effects().into_iter().any(untaps_one);
        return if untaps {
            hostile + ctx.penalties().untap_own_tapped_bonus
        } else {
            hostile
        };
    }
    if untaps_own(ctx, object, rider) {
        (0.1 * permanent_value(ctx.state, object)).min(1.9)
    } else {
        hostile
    }
}

/// What a permanent is worth to whoever controls it.
fn permanent_value(state: &GameState, object: &GameObject) -> f64 {
    let core_types = &object.card_types.core_types;
    if core_types.contains(&CoreType::Creature) {
        evaluate_creature(state, object.id)
    } else if object.is_token {
        // Tokens (Map, Clue, Food, Treasure) are low-value targets.
        0.5
    } else if core_types.contains(&CoreType::Planeswalker) {
        // Planeswalkers are high-priority removal targets
        object.mana_cost.mana_value() as f64 + 2.0
    } else if core_types.contains(&CoreType::Land) {
        // A land has no mana cost, so its mana value (CR 202.3)
        // is 0 and the mana-value proxy below would price destroying one at
        // nothing — leaving "Beast Within my own Forest" scored at the bare
        // `controller_delta * TARGET_SIDE_VALUE`. `card_value::intrinsic_value` is
        // the crate's single authority for a permanent's worth as a card and
        // already prices a land by its mana development; reuse it rather
        // than inventing a second land constant.
        intrinsic_value(state, object.id)
    } else {
        // Artifacts/enchantments: mana value (capped) as a proxy for impact
        (object.mana_cost.mana_value() as f64).min(6.0)
    }
}

fn score_target_object(ctx: &PolicyContext<'_>, object_id: ObjectId, beneficial: bool) -> f64 {
    let Some(object) = ctx.state.objects.get(&object_id) else {
        return -10.0;
    };

    // Activated abilities with sacrifice-self cost: the source will be sacrificed when
    // costs are paid, so targeting it wastes the ability (target becomes illegal on
    // resolution). Applies to patterns like Mogg Fanatic ("Sacrifice ~: ~ deals 1 damage
    // to any target") where the AI must not target the source it's about to sacrifice.
    if target_is_sacrificed_source(ctx, object_id) {
        return 0.0;
    }

    let effects = ctx.effects();

    // CR 102.3: help and harm are scored for the AI's team.
    let friendly = !players::is_opponent(ctx.state, ctx.ai_player, object.controller);
    let controller_delta = if friendly {
        if beneficial {
            1.0
        } else {
            -1.0
        }
    } else if beneficial {
        -1.0
    } else {
        1.0
    };
    let mut score = controller_delta * TARGET_SIDE_VALUE;

    if beneficial
        && effects
            .iter()
            .any(|effect| untaps_one(effect) && effect_targets_object(ctx, effect, object_id))
    {
        if object.tapped {
            score += if friendly {
                ctx.penalties().untap_own_tapped_bonus
            } else {
                ctx.penalties().untap_opponent_tapped_penalty
            };
        } else {
            score += ctx.penalties().untap_untapped_penalty;
        }
    }

    if let Some(copy_effect) = ctx
        .effects()
        .iter()
        .find(|effect| matches!(effect, Effect::CopyTokenOf { .. }))
    {
        if let Some(source) = ctx.source_object() {
            let strips = copy_effect_strips_legendary(copy_effect);
            score -=
                copy_target_penalties(ctx.state, ctx.ai_player, Some(source.id), object, strips);
        }
    }

    score += controller_delta * permanent_value(ctx.state, object);

    if object.card_types.core_types.contains(&CoreType::Creature) {
        if !beneficial {
            // CR 704.5f/g: penalize removal that provably won't kill its target.
            // `lethal_to_creature` unifies the three shrink/burn modalities (damage,
            // -X/-X, -1/-1 counters); variable-X and non-damage removal return
            // `None` (no penalty). The penalty is a discouragement, not a veto, so
            // a genuine multi-spell kill can still emerge from search lookahead.
            let lethal = lethal_to_creature(ctx.state, object_id, &effects);

            if let Some(damage) = extract_damage_amount(&effects) {
                score += opponent_creature_reflection_penalty(
                    ctx.state,
                    object_id,
                    ctx.ai_player,
                    damage,
                );

                if let Some(toughness) = object.toughness(Reader::Outside) {
                    let remaining = toughness - object.damage_marked(Reader::Outside) as i32;
                    // Graduated non-lethal penalty: almost-lethal burn (leaves 1
                    // toughness) is less wasteful than burn that barely scratches a
                    // large creature.
                    if lethal == Some(false) && remaining > 0 {
                        let survival_ratio =
                            ((remaining - damage).max(0)) as f64 / remaining as f64;
                        // Full penalty (-8.0) when damage is negligible relative to
                        // toughness, reduced penalty (-4.0) when damage is almost lethal.
                        score -= 4.0 + 4.0 * survival_ratio;
                    }
                    // Penalize massive overkill (wasting damage capacity)
                    if remaining > 0 && damage >= remaining && damage > remaining * 2 {
                        let wasted = damage - remaining;
                        let waste_ratio = wasted as f64 / damage as f64;
                        score += ctx.penalties().overkill_base_penalty * waste_ratio.sqrt();
                    }
                }
            } else if lethal == Some(false) {
                // Non-damage shrink (-X/-X, -0/-X, -1/-1 counters) that won't kill
                // the target wastes the spell, mirroring the burn-whiff penalty.
                score -= 8.0;
            }

            // CR 702.16b + CR 702.16e: Protection prevents targeting and damage
            // from sources with the protected quality. Targeting a creature with
            // protection from the spell's qualities wastes the spell entirely.
            if let Some(source) = ctx.source_object() {
                if keywords::protection_prevents_from(ctx.state, object, source) {
                    score -= 100.0;
                }
            }

            // Removal quality mismatch: penalize premium removal on cheap targets
            if let Some(source) = ctx.source_object() {
                let spell_mv = source.mana_cost.mana_value();
                let target_value = evaluate_creature(ctx.state, object_id);
                if spell_mv >= 4 && target_value < 4.0 {
                    score += ctx.penalties().removal_quality_mismatch
                        * (1.0 - target_value / 4.0).max(0.0);
                }
            }

            // Penalize non-lethal removal on a tapped opponent creature pre-combat.
            // If its tapped status bars blocking, there's no combat lane to open, so
            // non-lethal removal has no urgency advantage over casting post-combat.
            // Lethal removal is exempt: killing a tapped creature still removes a
            // future threat (it untaps next turn and can attack/block).
            if combat::tapped_status_bars_block(ctx.state, object)
                && players::is_opponent(ctx.state, ctx.ai_player, object.controller)
                && matches!(ctx.state.phase, Phase::PreCombatMain)
            {
                let is_lethal_burn = extract_damage_amount(&effects)
                    .zip(object.toughness(Reader::Outside))
                    .is_some_and(|(dmg, t)| {
                        dmg >= t - object.damage_marked(Reader::Outside) as i32
                    });
                let is_destroy = effects.iter().any(|e| matches!(e, Effect::Destroy { .. }));
                if !is_lethal_burn && !is_destroy {
                    score += ctx.penalties().tapped_removal_no_urgency_penalty;
                }
            }
        }

        // Bounce-specific valuation: tokens are great targets, cheap permanents are bad
        let bounce_destination = effects.iter().find_map(|e| match e {
            Effect::Bounce { destination, .. } => Some(*destination),
            _ => None,
        });
        if let Some(destination) = bounce_destination {
            if !beneficial {
                let is_tuck = matches!(destination, Some(Zone::Library));
                if object.is_token || is_tuck {
                    // Tokens cease to exist when bounced; tuck is permanent removal
                    score += ctx.penalties().bounce_token_bonus;
                } else {
                    let mv = object.mana_cost.mana_value();
                    if mv <= 2 {
                        score += ctx.penalties().bounce_cheap_discount;
                    } else {
                        score += mv as f64 * ctx.penalties().bounce_expensive_bonus_per_mv;
                    }
                }
            }
        }
    }

    // Price the cost of an *affordable* ward (must pay an extra cost). Applies to every
    // permanent type, not just creatures — a Ward-bearing artifact/enchantment/planeswalker
    // is exactly as real a target-choice cost as a Ward-bearing creature. An unaffordable ward
    // is hard-rejected upstream by `tactical_gate` (CR 702.21a — the spell would just be
    // countered), so this judgment layer never double-scores that case.
    if !beneficial {
        if let Some(ward_cost) =
            ward_cost_against_ai(ctx, object).filter(|ward| can_pay_ward_cost(ctx, ward, object))
        {
            let severity = match ward_cost {
                WardCost::Mana(cost) => (cost.mana_value() as f64 / 2.0).min(2.0),
                WardCost::PayLife(amount) => (*amount as f64 / 3.0).min(2.0),
                WardCost::PayLifeEqualToPower => {
                    (object.power(Reader::Outside).unwrap_or(0).max(0) as f64 / 3.0).min(2.0)
                }
                WardCost::Discard { count, .. } => *count as f64 * 1.5,
                WardCost::Blight(count) => f64::from(*count),
                WardCost::Sacrifice { count, .. } => *count as f64 * 2.0,
                WardCost::Waterbend(cost) => (cost.mana_value() as f64 / 2.0).min(2.0),
                // CR 702.21a + CR 122.1 + CR 729.1: giving yourself
                // player counters has an explicit, kind-specific
                // valuation — no wildcard fallback, so a future
                // supported counter kind forces a deliberate
                // decision here.
                WardCost::GetPlayerCounters {
                    counter_kind: engine::types::player::PlayerCounterKind::Poison,
                    count,
                } => *count as f64 * 3.0,
                // CR 729.1: each rad counter mills a card and, if that
                // card is nonland, costs 1 life. Real cost, not
                // harmless — approximated as PayLife's per-life
                // severity (amount/3.0) scaled by ~0.6 (typical
                // nonland fraction of a deck), i.e. ~0.2 per counter.
                WardCost::GetPlayerCounters {
                    counter_kind: engine::types::player::PlayerCounterKind::Rad,
                    count,
                } => (*count as f64 * 0.2).min(2.0),
                // Experience/ticket counters carry no loss-condition
                // or resource-drain risk — purely beneficial or
                // neutral to receive.
                WardCost::GetPlayerCounters {
                    counter_kind: engine::types::player::PlayerCounterKind::Experience,
                    ..
                } => 0.0,
                WardCost::GetPlayerCounters {
                    counter_kind: engine::types::player::PlayerCounterKind::Ticket,
                    ..
                } => 0.0,
                // CR 702.21a: Compound costs sum severity of components.
                // `can_pay_ward_cost` requires every sub-cost payable, so
                // this fold only ever sees payable compounds.
                WardCost::Compound(costs) => costs
                    .iter()
                    .map(|c| match c {
                        WardCost::Mana(cost) => (cost.mana_value() as f64 / 2.0).min(2.0),
                        WardCost::PayLife(amount) => (*amount as f64 / 3.0).min(2.0),
                        WardCost::PayLifeEqualToPower => {
                            (object.power(Reader::Outside).unwrap_or(0).max(0) as f64 / 3.0)
                                .min(2.0)
                        }
                        WardCost::Discard { count, .. } => *count as f64 * 1.5,
                        WardCost::Blight(count) => f64::from(*count),
                        WardCost::Sacrifice { count, .. } => *count as f64 * 2.0,
                        WardCost::Waterbend(cost) => (cost.mana_value() as f64 / 2.0).min(2.0),
                        WardCost::GetPlayerCounters {
                            counter_kind: engine::types::player::PlayerCounterKind::Poison,
                            count,
                        } => *count as f64 * 3.0,
                        WardCost::GetPlayerCounters {
                            counter_kind: engine::types::player::PlayerCounterKind::Rad,
                            count,
                        } => (*count as f64 * 0.2).min(2.0),
                        WardCost::GetPlayerCounters {
                            counter_kind: engine::types::player::PlayerCounterKind::Experience,
                            ..
                        } => 0.0,
                        WardCost::GetPlayerCounters {
                            counter_kind: engine::types::player::PlayerCounterKind::Ticket,
                            ..
                        } => 0.0,
                        WardCost::Compound(_) => 2.0,
                    })
                    .sum::<f64>()
                    .min(4.0),
            };
            score += ctx.penalties().ward_cost_penalty_base * severity;
        }
    }

    score
}

/// Penalize pump spells during opponent's combat when the AI must tap creature mana
/// sources to pay the cost. Returns a negative penalty proportional to creature
/// blocking value lost.
fn pump_taps_blocker_penalty(ctx: &PolicyContext<'_>) -> f64 {
    let Some(source) = ctx.source_object() else {
        return 0.0;
    };
    let spell_cost = source.mana_cost.mana_value() as usize;
    if spell_cost == 0 {
        return 0.0;
    }

    let pool_mana = ctx.state.players[ctx.ai_player.0 as usize]
        .mana_pool
        .total();
    let remaining_cost = spell_cost.saturating_sub(pool_mana);
    if remaining_cost == 0 {
        return 0.0;
    }

    // Count untapped land sources (auto_tap tier 0 — tapped first before creatures).
    let untapped_land_count = ctx
        .state
        .battlefield
        .iter()
        .filter(|&&id| {
            ctx.state.objects.get(&id).is_some_and(|obj| {
                obj.controller == ctx.ai_player
                    && !obj.tapped
                    && obj.card_types.core_types.contains(&CoreType::Land)
                    && !obj.card_types.core_types.contains(&CoreType::Creature)
            })
        })
        .count();

    if untapped_land_count >= remaining_cost {
        // Lands can cover the cost — auto_tap won't touch creature dorks.
        return 0.0;
    }

    // Shortfall: some non-land tier-1 sources must be tapped. Check if any are creatures
    // that could otherwise block.
    // CR 302.6: Creatures with summoning sickness cannot activate tap abilities.
    let shortfall = remaining_cost - untapped_land_count;
    let creature_mana_source_count = ctx
        .state
        .battlefield
        .iter()
        .filter(|&&id| {
            ctx.state.objects.get(&id).is_some_and(|obj| {
                obj.controller == ctx.ai_player
                    && !obj.tapped
                    && obj.card_types.core_types.contains(&CoreType::Creature)
                    && !obj.card_types.core_types.contains(&CoreType::Land)
                    && !combat::has_summoning_sickness(obj)
                    // CR 701.10f: a pool doubling is a mana ability but adds no mana by itself.
                    && obj.abilities.iter().any(mana_abilities::is_mana_source_ability)
            })
        })
        .count();

    if creature_mana_source_count == 0 {
        return 0.0;
    }

    // Non-land, non-creature tier-1 sources (mana rocks) that auto_tap would use
    // before creatures. Exclude sacrifice-for-mana sources (Treasures) — those are
    // tier 4 in auto_tap and would NOT be tapped before creature dorks.
    // CR 701.21: the exclusion is `mana_abilities::is_renewable_mana_ability`, the
    // single engine authority. The local copy this replaced matched only a
    // `Composite` cost, so a Gold token (bare `Sacrifice`) defeated the stated
    // intent and was counted as a renewable tier-1 rock.
    let non_creature_tier1_count = ctx
        .state
        .battlefield
        .iter()
        .filter(|&&id| {
            ctx.state.objects.get(&id).is_some_and(|obj| {
                obj.controller == ctx.ai_player
                    && !obj.tapped
                    && !obj.card_types.core_types.contains(&CoreType::Land)
                    && !obj.card_types.core_types.contains(&CoreType::Creature)
                    && obj
                        .abilities
                        .iter()
                        .any(mana_abilities::is_renewable_mana_ability)
            })
        })
        .count();

    let creatures_at_risk = shortfall.saturating_sub(non_creature_tier1_count);
    let creatures_tapped = creatures_at_risk.min(creature_mana_source_count);
    if creatures_tapped == 0 {
        return 0.0;
    }

    // Each creature tapped loses its blocking value during this combat.
    -(5.0 * creatures_tapped as f64)
}

/// Returns true if `object_id` is the source of an activated ability whose cost
/// includes sacrificing itself. Targeting such an object is wasteful because the
/// source will be gone before the ability resolves.
fn target_is_sacrificed_source(ctx: &PolicyContext<'_>, object_id: ObjectId) -> bool {
    let WaitingFor::TargetSelection { pending_cast, .. } = &ctx.decision.waiting_for else {
        return false;
    };

    // The source object for the pending ability
    if pending_cast.object_id != object_id {
        return false;
    }

    // Check if the activation cost includes sacrifice-self
    let Some(activation_cost) = &pending_cast.activation_cost else {
        return false;
    };

    cost_includes_sacrifice_self(activation_cost)
}

fn cost_includes_sacrifice_self(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::Sacrifice(cost)
            if matches!(cost.target, engine::types::ability::TargetFilter::SelfRef) =>
        {
            true
        }
        AbilityCost::Composite { costs } => costs.iter().any(cost_includes_sacrifice_self),
        _ => false,
    }
}

/// Extract the fixed damage amount from the pending spell's DealDamage effect.
/// Returns None for variable damage or non-damage spells.
pub(crate) fn extract_damage_amount(effects: &[&Effect]) -> Option<i32> {
    effects.iter().find_map(|effect| match effect {
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value },
            ..
        } => Some(*value),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::choose_action_with_session_diagnostic;
    use crate::config::{create_config, AiConfig, AiDifficulty, Platform};
    use crate::policies::effect_classify::targeted_player_impact_in_with_bound_parent_target;
    use crate::policies::registry::PolicyRegistry;
    use crate::session::AiSession;
    use engine::ai_support::{
        ActionMetadata, AiDecisionContext, AiDecisionContract, CandidateAction, TacticalClass,
    };
    use engine::game::ability_utils::build_resolved_from_def;
    use engine::game::combat::AttackTarget;
    use engine::game::game_object::PhaseOutCause;
    use engine::game::scenario::GameRunner;
    use engine::game::zones::create_object;
    use engine::parser::oracle::parse_oracle_text;
    use engine::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, AdditionalCost, AdditionalCostRepeatability,
        BounceSelection, CardSelectionMode, ContinuousModification, ControllerRef,
        DiscardSelfScope, Duration, EffectKind, EffectScope, FilterProp, ModalChoice, PtValue,
        QuantityModification, QuantityRef, ReplacementDefinition, ResolvedAbility, SacrificeCost,
        StaticCondition, StaticDefinition, SubAbilityLink, TapStateChange, TargetFilter,
        TriggerConstraint, TriggerDefinition, TypeFilter, TypedFilter, UnlessPayScaling,
    };
    use engine::types::format::FormatConfig;
    use engine::types::game_state::{
        CastingVariant, GameState, PendingCast, TargetEffectDetail, TargetSelectionProgress,
        TargetSelectionSlot, WaitingFor,
    };
    use engine::types::identifiers::{CardId, ObjectId};
    use engine::types::keywords::Keyword;
    use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
    use engine::types::player::PlayerId;
    use engine::types::replacements::ReplacementEvent;
    use engine::types::statics::{RuleModExemptionAction, StaticMode};
    use engine::types::triggers::{AttackTargetFilter, TriggerMode};
    use engine::types::zones::Zone;
    use rand::rngs::SmallRng;
    use rand::SeedableRng;

    fn make_state() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state
    }

    // These live-cast baselines include the source card in the caster's hand.
    const LIVE_CAST_SELF_TARGET_BAND: f64 = 4.971_428_571_428_571_5;
    const LIVE_CAST_SELF_TARGET_WITH_ONE_CREATURE_BAND: f64 = 5.291_428_571_428_572;

    fn live_additional_cost_candidate(
        additional_cost: AdditionalCost,
        pay: bool,
    ) -> (GameState, CandidateAction) {
        let mut state = make_state();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.players[0].life = 2;

        let spell_id = create_object(
            &mut state,
            CardId(90_001),
            PlayerId(0),
            "Optional life-cost specimen".to_string(),
            Zone::Hand,
        );
        let spell = state.objects.get_mut(&spell_id).unwrap();
        spell.card_types.core_types.push(CoreType::Creature);
        spell.mana_cost = ManaCost::zero();
        spell.additional_cost = Some(additional_cost);

        engine::game::apply_as_current(
            &mut state,
            GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(90_001),
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
        )
        .expect("the real cast must enter OptionalCostChoice");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ));

        let candidate = engine::ai_support::candidate_actions(&state)
            .into_iter()
            .find(|candidate| {
                matches!(candidate.action, GameAction::DecideOptionalCost { index: selected } if (selected == 0) == pay)
            })
            .expect("the generated candidate set must contain the selected optional-cost action");
        (state, candidate)
    }

    fn optional_life_cost() -> AdditionalCost {
        AdditionalCost::Optional {
            cost: AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 },
            },
            printed_additional_cost_ordinal: None,
            repeatability: AdditionalCostRepeatability::Once,
        }
    }

    fn live_defiler_candidate(life: i32, pay: bool) -> (GameState, CandidateAction) {
        live_defiler_candidate_with_mana_cost(life, pay, ManaCost::zero())
    }

    fn live_defiler_candidate_with_mana_cost(
        life: i32,
        pay: bool,
        mana_cost: ManaCost,
    ) -> (GameState, CandidateAction) {
        let payment_mode = if mana_cost.mana_value() > 0 {
            CastPaymentMode::Manual
        } else {
            CastPaymentMode::Auto
        };
        let mut state = make_state();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.players[0].life = life;

        let spell_id = create_object(
            &mut state,
            CardId(90_002),
            PlayerId(0),
            "Defiler-proof green permanent".to_string(),
            Zone::Hand,
        );
        let spell = state.objects.get_mut(&spell_id).unwrap();
        spell.card_types.core_types.push(CoreType::Creature);
        spell.color = vec![ManaColor::Green];
        spell.mana_cost = mana_cost;

        let defiler_id = create_object(
            &mut state,
            CardId(90_003),
            PlayerId(0),
            "Defiler of Vigor".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&defiler_id)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::DefilerCostReduction {
                color: ManaColor::Green,
                life_cost: 2,
                mana_reduction: ManaCost::Cost {
                    shards: vec![ManaCostShard::Green],
                    generic: 0,
                },
                reach: engine::types::statics::CostReductionReach::ColoredManaOnly,
            }));

        engine::game::apply_as_current(
            &mut state,
            GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(90_002),
                targets: Vec::new(),
                payment_mode,
            },
        )
        .expect("the real green permanent cast must enter DefilerPayment");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::DefilerPayment { .. }
        ));

        let candidate = engine::ai_support::candidate_actions(&state)
            .into_iter()
            .find(|candidate| {
                matches!(candidate.action, GameAction::DecideOptionalCost { index: selected } if (selected == 0) == pay)
            })
            .expect("the generated candidate set must contain the selected Defiler decision");
        (state, candidate)
    }

    /// Builds a real keyword-generated repeatable queue, then substitutes the
    /// test-only life branch while preserving the queue origin and ordinal. No
    /// printed repeatable keyword presently has a direct `PayLife` cost; Squad
    /// is the production queue carrier this regression protects.
    fn live_queued_repeatable_life_candidate() -> (GameState, CandidateAction) {
        let mut state = make_state();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.players[0].life = 2;

        let spell_id = create_object(
            &mut state,
            CardId(90_004),
            PlayerId(0),
            "Queued repeatable-cost specimen".to_string(),
            Zone::Hand,
        );
        let spell = state.objects.get_mut(&spell_id).unwrap();
        spell.card_types.core_types.push(CoreType::Creature);
        spell.mana_cost = ManaCost::zero();
        spell.keywords.push(Keyword::Squad(ManaCost::zero()));

        engine::game::apply_as_current(
            &mut state,
            GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(90_004),
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
        )
        .expect("the real Squad cast must enter its queued optional-cost prompt");

        let life_cost = optional_life_cost();
        let WaitingFor::OptionalCostChoice {
            cost, pending_cast, ..
        } = &mut state.waiting_for
        else {
            panic!("expected the keyword-generated queued OptionalCostChoice");
        };
        assert!(matches!(
            pending_cast.additional_cost_queue.first(),
            Some(instance)
                if instance.origin == engine::types::ability::AdditionalCostOrigin::Squad
                    && matches!(
                        instance.cost,
                        AdditionalCost::Optional {
                            repeatability: AdditionalCostRepeatability::Repeatable,
                            ..
                        }
                    )
        ));
        *cost = life_cost.clone();
        pending_cast.additional_cost_queue[0].cost = life_cost;

        let candidate = engine::ai_support::candidate_actions(&state)
            .into_iter()
            .find(|candidate| {
                matches!(
                    candidate.action,
                    GameAction::DecideOptionalCost { index: 0 }
                )
            })
            .expect("the queued prompt must generate its accept candidate");
        (state, candidate)
    }

    fn install_norns_annex_style_tax(state: &mut GameState) {
        let tax_id = create_object(
            state,
            CardId(90_005),
            PlayerId(1),
            "Norn's Annex proof".to_string(),
            Zone::Battlefield,
        );
        let tax = state.objects.get_mut(&tax_id).unwrap();
        tax.card_types.core_types.push(CoreType::Artifact);
        let mut definition = StaticDefinition::new(StaticMode::CantAttack)
            .affected(TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                controller: Some(ControllerRef::Opponent),
                properties: Vec::new(),
            }))
            .description("Norn's Annex proof".to_string());
        definition.condition = Some(StaticCondition::UnlessPay {
            cost: ManaCost::Cost {
                shards: vec![ManaCostShard::PhyrexianWhite],
                generic: 0,
            },
            scaling: UnlessPayScaling::PerAffectedCreature,
            defended: Some(AttackTargetFilter::Player),
        });
        tax.static_definitions.push(definition);
    }

    fn install_life_loss_replacements(
        state: &mut GameState,
        replacements: Vec<ReplacementDefinition>,
    ) {
        let source = create_object(
            state,
            CardId(90_006),
            PlayerId(0),
            "Life-loss replacement proof".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions = replacements.into();
    }

    fn post_mutation_life_loss_modifier() -> ReplacementDefinition {
        ReplacementDefinition::new(ReplacementEvent::LoseLife)
            .quantity_modification(QuantityModification::Plus { value: 0 })
    }

    fn shared_registry_verdicts_for(
        state: &GameState,
        candidate: &CandidateAction,
    ) -> Vec<(PolicyId, PolicyVerdict)> {
        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: engine::ai_support::candidate_actions(state),
        };
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        crate::policies::registry::PolicyRegistry::shared().verdicts(&ctx)
    }

    fn add_creature(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        power: i32,
        toughness: i32,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(power));
        obj.set_toughness(Some(toughness));
        id
    }

    fn add_land(state: &mut GameState, owner: PlayerId, name: &str, tapped: bool) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.tapped = tapped;
        id
    }

    /// Installs a single-slot target-selection prompt on `state` AND hands back
    /// the matching decision context. Both halves are required: production
    /// always builds the decision by cloning `state.waiting_for`
    /// (`ai_support::build_decision_context`), and the slot-local self-harm veto
    /// reads the current slot through the engine's own
    /// `current_target_selection_targets(state)` authority — a fixture that set
    /// only the decision would silently make that read unreachable.
    fn install_target_selection_ctx(
        state: &mut GameState,
        ability: ResolvedAbility,
        source_id: ObjectId,
        card_id: CardId,
        legal_targets: Vec<TargetRef>,
        candidate_target: Option<TargetRef>,
    ) -> (AiDecisionContext, CandidateAction) {
        let pending_cast = PendingCast::new(source_id, card_id, ability, ManaCost::zero());
        state.waiting_for = WaitingFor::TargetSelection {
            player: PlayerId(0),
            pending_cast: Box::new(pending_cast),
            target_slots: vec![TargetSelectionSlot {
                legal_targets: legal_targets.clone(),
                optional: false,
                chooser: None,
                effect_kind: EffectKind::NoOp,
                effect_detail: TargetEffectDetail::None,
            }],
            mode_labels: Vec::new(),
            selection: TargetSelectionProgress {
                current_slot: 0,
                selected_slots: Vec::new(),
                current_legal_targets: legal_targets,
                repair: None,
            },
        };
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: candidate_target,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        (decision, candidate)
    }

    fn cast_live_targeting_definition(
        state: &mut GameState,
        card_id: CardId,
        name: &str,
        definition: AbilityDefinition,
    ) -> ObjectId {
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let source = create_object(state, card_id, PlayerId(0), name.to_string(), Zone::Hand);
        state.objects.get_mut(&source).unwrap().abilities = Arc::new(vec![definition]);
        engine::game::apply_as_current(
            state,
            GameAction::CastSpell {
                object_id: source,
                card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
        )
        .expect("the full definition's real zero-cost cast reaches target selection");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        source
    }

    fn live_target_verdict(state: &GameState, action: GameAction) -> PolicyVerdict {
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action,
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let config = AiConfig::default();
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        AntiSelfHarmPolicy.verdict(&ctx)
    }

    fn live_exact_target_impact(state: &GameState, target: TargetRef) -> Option<f64> {
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(target.clone()),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let config = AiConfig::default();
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        exact_pending_player_impact(&ctx, &target)
    }

    fn live_targeted_impacts(state: &GameState, player: PlayerId) -> (Option<f64>, Option<f64>) {
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let config = AiConfig::default();
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let source = ctx.source_object();
        let effects = ctx.effects();
        (
            targeted_player_impact(&ctx, player),
            targeted_player_impact_in_with_bound_parent_target(
                state,
                source.map(|object| object.controller),
                source.map(|object| object.id),
                &effects,
                player,
                player,
            ),
        )
    }

    fn assert_live_target_action_advances(state: &GameState, action: GameAction) {
        let mut state = state.clone();
        let WaitingFor::TargetSelection {
            selection,
            target_slots,
            ..
        } = &state.waiting_for
        else {
            unreachable!("the fixture starts at a live target selection");
        };
        let prior_slot = selection.current_slot;
        let prior_selected_count = selection.selected_slots.len();
        let prior_slot_count = target_slots.len();
        if matches!(action, GameAction::ChooseTarget { .. }) {
            assert!(
                engine::ai_support::candidate_actions(&state)
                    .iter()
                    .any(|issued| issued.action == action),
                "candidate generation issues ChooseTarget, never a bulk target action"
            );
        }
        engine::game::apply_as_current(&mut state, action)
            .expect("the real reducer accepts the one-element target action");
        if prior_slot_count == 1 {
            assert!(
                !matches!(&state.waiting_for, WaitingFor::TargetSelection { .. }),
                "the real reducer must complete a single-slot target selection"
            );
        } else if let WaitingFor::TargetSelection { selection, .. } = &state.waiting_for {
            assert!(
                selection.current_slot > prior_slot
                    || selection.selected_slots.len() > prior_selected_count,
                "the real reducer must advance the current target selection"
            );
        }
    }

    fn make_target_selection_ctx(
        state: &mut GameState,
        effect: Effect,
        legal_targets: Vec<TargetRef>,
        candidate_target: Option<TargetRef>,
    ) -> (AiDecisionContext, CandidateAction) {
        let ability = ResolvedAbility::new(effect, Vec::new(), ObjectId(100), PlayerId(0));
        install_target_selection_ctx(
            state,
            ability,
            ObjectId(100),
            CardId(100),
            legal_targets,
            candidate_target,
        )
    }

    fn make_mutate_target_selection_ctx(
        state: &mut GameState,
        legal_targets: Vec<TargetRef>,
        candidate_target: Option<TargetRef>,
    ) -> (AiDecisionContext, CandidateAction) {
        let (mut decision, candidate) = make_target_selection_ctx(
            state,
            Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            legal_targets,
            candidate_target,
        );
        for waiting_for in [&mut decision.waiting_for, &mut state.waiting_for] {
            if let WaitingFor::TargetSelection { pending_cast, .. } = waiting_for {
                pending_cast.casting_variant = CastingVariant::Mutate;
            }
        }
        (decision, candidate)
    }

    fn graveyard_recursion_creature(state: &mut GameState) -> ObjectId {
        let id = create_object(
            state,
            CardId(900),
            PlayerId(0),
            "Gravedigger".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));

        let mut creature_card = TypedFilter::creature();
        creature_card.controller = Some(ControllerRef::You);
        creature_card.properties.push(FilterProp::InZone {
            zone: Zone::Graveyard,
        });
        let mut trigger = TriggerDefinition::new(TriggerMode::ChangesZone);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.destination = Some(Zone::Battlefield);
        trigger.execute = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: engine::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Hand,
                target: TargetFilter::Typed(creature_card),
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: engine::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: Vec::new(),
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        )));
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .trigger_definitions
            .push(trigger);
        id
    }

    fn make_cast_spell_decision(
        state: &GameState,
        object_id: ObjectId,
    ) -> (AiDecisionContext, CandidateAction) {
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id,
                card_id: state.objects[&object_id].card_id,
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        (decision, candidate)
    }

    #[test]
    fn pre_cast_penalizes_graveyard_etb_with_empty_graveyard() {
        let mut state = make_state();
        let spell_id = graveyard_recursion_creature(&mut state);
        let config = AiConfig::default();
        let (decision, candidate) = make_cast_spell_decision(&state, spell_id);
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);

        assert!(
            score < -5.0,
            "Empty graveyard should make targeted recursion ETB a wasted cast, got {score}"
        );
    }

    #[test]
    fn pre_cast_allows_graveyard_etb_with_matching_graveyard_card() {
        let mut state = make_state();
        let spell_id = graveyard_recursion_creature(&mut state);
        let target = create_object(
            &mut state,
            CardId(901),
            PlayerId(0),
            "Dead Bear".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&target)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let config = AiConfig::default();
        let (decision, candidate) = make_cast_spell_decision(&state, spell_id);
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);

        assert!(
            score > -1.0,
            "Matching graveyard target should avoid ETB whiff penalty, got {score}"
        );
    }

    /// Clone-class shell in hand: a printed 0/T body plus an "enters as a copy"
    /// replacement. Phantasmal Image, Clone, Phyrexian Metamorph, Body Double
    /// and The Mimeoplasm all parse to this shape (card-data verified); only the
    /// copy filter and the printed toughness differ.
    fn enter_as_copy_creature(
        state: &mut GameState,
        name: &str,
        copy_filter: TargetFilter,
        printed_toughness: i32,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            name.to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(0));
        obj.set_toughness(Some(printed_toughness));
        obj.set_copiable_base_power(Some(0));
        obj.set_copiable_base_toughness(Some(printed_toughness));
        obj.replacement_definitions.push(
            ReplacementDefinition::new(ReplacementEvent::Moved)
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::BecomeCopy {
                        target: copy_filter,
                        recipient: engine::types::ability::CopyRecipient::Source,
                        duration: None,
                        mana_value_limit: None,
                        additional_modifications: Vec::new(),
                    },
                ))
                .valid_card(TargetFilter::SelfRef)
                .destination_zone(Zone::Battlefield),
        );
        id
    }

    fn score_cast_candidate(state: &GameState, spell_id: ObjectId) -> f64 {
        let config = AiConfig::default();
        let (decision, candidate) = make_cast_spell_decision(state, spell_id);
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        AntiSelfHarmPolicy.score(&ctx)
    }

    #[test]
    fn clone_with_no_creature_on_battlefield_is_penalised() {
        let mut state = make_state();
        let spell_id = enter_as_copy_creature(
            &mut state,
            "Phantasmal Image",
            TargetFilter::Typed(TypedFilter::creature()),
            0,
        );

        let score = score_cast_candidate(&state, spell_id);

        assert!(
            score < -5.0,
            "A 0/0 clone with nothing to copy enters as a 0/0 and dies (CR 704.5f), got {score}"
        );
    }

    #[test]
    fn clone_with_a_creature_on_battlefield_is_not() {
        let mut state = make_state();
        // Copying is a choice, not targeting — an opponent's hexproof creature
        // is a perfectly legal copy source.
        let opponent = add_creature(&mut state, PlayerId(1), "Hexproof Bear", 2, 2);
        state
            .objects
            .get_mut(&opponent)
            .unwrap()
            .keywords
            .push(Keyword::Hexproof);
        let spell_id = enter_as_copy_creature(
            &mut state,
            "Phantasmal Image",
            TargetFilter::Typed(TypedFilter::creature()),
            0,
        );

        let score = score_cast_candidate(&state, spell_id);

        assert!(
            score > -1.0,
            "An opponent's hexproof creature is a legal copy source, got {score}"
        );
    }

    #[test]
    fn clone_filter_respects_type() {
        let mut state = make_state();
        let artifact_card = CardId(state.next_object_id);
        let artifact = create_object(
            &mut state,
            artifact_card,
            PlayerId(1),
            "Sol Ring".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&artifact)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);

        // Phyrexian Metamorph copies "any artifact or creature".
        let metamorph_id = enter_as_copy_creature(
            &mut state,
            "Phyrexian Metamorph",
            TargetFilter::Or {
                filters: vec![
                    TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
                    TargetFilter::Typed(TypedFilter::creature()),
                ],
            },
            0,
        );
        let clone_id = enter_as_copy_creature(
            &mut state,
            "Clone",
            TargetFilter::Typed(TypedFilter::creature()),
            0,
        );

        let metamorph_score = score_cast_candidate(&state, metamorph_id);
        let clone_score = score_cast_candidate(&state, clone_id);

        assert!(
            metamorph_score > -1.0,
            "An artifact satisfies the artifact-or-creature copy filter, got {metamorph_score}"
        );
        assert!(
            clone_score < -5.0,
            "The same board has no creature for a creature-only copy filter, got {clone_score}"
        );
    }

    #[test]
    fn bodied_clone_with_no_copy_source_is_not_penalised() {
        let mut state = make_state();
        // Sakashima the Impostor / Hulking Metamorph class: a printed body that
        // survives entering without a copy source, so CR 704.5f never fires.
        let spell_id = enter_as_copy_creature(
            &mut state,
            "Sakashima the Impostor",
            TargetFilter::Typed(TypedFilter::creature()),
            1,
        );

        let score = score_cast_candidate(&state, spell_id);

        assert!(
            score > -1.0,
            "A bodied clone survives an un-copied entry, got {score}"
        );
    }

    #[test]
    fn body_double_with_only_battlefield_creatures_is_penalised() {
        let mut state = make_state();
        add_creature(&mut state, PlayerId(1), "Grizzly Bears", 2, 2);
        let mut graveyard_creature = TypedFilter::creature();
        graveyard_creature.properties.push(FilterProp::InZone {
            zone: Zone::Graveyard,
        });
        let spell_id = enter_as_copy_creature(
            &mut state,
            "Body Double",
            TargetFilter::Typed(graveyard_creature),
            0,
        );

        let score = score_cast_candidate(&state, spell_id);

        assert!(
            score < -5.0,
            "Body Double copies a creature card in a GRAVEYARD; a battlefield \
             creature is not a legal source, got {score}"
        );
    }

    #[test]
    fn mimeoplasm_shape_is_never_penalised() {
        let mut state = make_state();
        let spell_id = enter_as_copy_creature(
            &mut state,
            "The Mimeoplasm",
            TargetFilter::ExiledCardByIndex { index: 0 },
            0,
        );

        let score = score_cast_candidate(&state, spell_id);

        assert!(
            score > -1.0,
            "The Mimeoplasm's copy source only exists after its exile cost is \
             paid, so it can never be pre-judged a whiff, got {score}"
        );
    }

    #[test]
    fn beneficial_pump_prefers_own_creature() {
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let config = AiConfig::default();

        let effect = Effect::Pump {
            power: PtValue::Fixed(3),
            toughness: PtValue::Fixed(3),
            target: TargetFilter::Any,
        };

        // Score targeting own creature
        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect.clone(),
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(own_id)),
        );
        let ctx_own = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_own = AntiSelfHarmPolicy.score(&ctx_own);

        // Score targeting opponent's creature
        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(opp_id)),
        );
        let ctx_opp = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_opp = AntiSelfHarmPolicy.score(&ctx_opp);

        assert!(
            score_own > score_opp,
            "Pump +3/+3 should prefer own creature: own={score_own}, opp={score_opp}"
        );
        assert!(score_own > 0.0, "Own creature score should be positive");
        assert!(
            score_opp < 0.0,
            "Opponent creature score should be negative"
        );
    }

    #[test]
    fn undying_malice_prefers_own_creature() {
        // Undying Malice grants target creature "when this dies, return it to the
        // battlefield" — GenericEffect{ Continuous{ GrantTrigger{ dies →
        // ChangeZone→Battlefield } } }. Pre-fix `modification_polarity(GrantTrigger)`
        // fell to `Contextual`, so `player_impact`/`is_spell_beneficial` read the
        // spell as non-beneficial and `score_target_object` aimed it at an opponent
        // creature. The fix classifies the grant Beneficial (via the executed
        // ChangeZone→Battlefield), flipping the preference to the AI's own creature.
        // Reverting the named `GrantTrigger` arm makes `score_own < score_opp`.
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let config = AiConfig::default();

        let mut trigger = TriggerDefinition::new(TriggerMode::ChangesZone);
        trigger.execute = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: engine::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: engine::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        )));
        let effect = Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(TargetFilter::ParentTarget)
                .modifications(vec![ContinuousModification::GrantTrigger {
                    trigger: Box::new(trigger),
                }])],
            target: Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature))),
            duration: None,
            end_cost: None,
        };

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect.clone(),
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(own_id)),
        );
        let ctx_own = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_own = AntiSelfHarmPolicy.score(&ctx_own);

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(opp_id)),
        );
        let ctx_opp = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_opp = AntiSelfHarmPolicy.score(&ctx_opp);

        assert!(
            score_own > score_opp,
            "Undying grant should prefer own creature: own={score_own}, opp={score_opp}"
        );
        assert!(score_own > 0.0, "Own creature score should be positive");
        assert!(
            score_opp < 0.0,
            "Opponent creature score should be negative"
        );
    }

    #[test]
    fn strength_of_tajuru_prefers_own_creature() {
        // VERIFY-ONLY (expected to PASS on unmodified code): Strength of the Tajuru's
        // payoff leaf is `PutCounterAll{ +1/+1 }`, which `counter_sign_polarity`
        // already classifies Beneficial, so `is_spell_beneficial` is true and
        // `score_target_object` prefers the AI's own creature. No code change backs
        // this — it documents the reported "targets opponent" behavior as already
        // correct for the counter payoff (the empty `Typed` target mirrors the real
        // leaf AST). If this ever fails, it is a stop-and-return item, not a fix.
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let config = AiConfig::default();

        let effect = Effect::PutCounterAll {
            counter_type: CounterType::Plus1Plus1,
            count: QuantityExpr::Fixed { value: 2 },
            target: TargetFilter::Typed(TypedFilter::default()),
        };

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect.clone(),
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(own_id)),
        );
        let ctx_own = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_own = AntiSelfHarmPolicy.score(&ctx_own);

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(opp_id)),
        );
        let ctx_opp = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_opp = AntiSelfHarmPolicy.score(&ctx_opp);

        assert!(
            score_own > score_opp,
            "PutCounterAll{{+1/+1}} should prefer own creature: own={score_own}, opp={score_opp}"
        );
    }

    /// The shipped parse of a real card's Oracle text. Fixtures below assert
    /// against this rather than a hand-written AST, so a parser shape change
    /// fails them instead of leaving them green on a shape no card produces.
    fn parsed_abilities(
        card_name: &str,
        oracle_text: &str,
        keywords: &[&str],
        types: &[&str],
    ) -> Vec<AbilityDefinition> {
        let keywords: Vec<String> = keywords.iter().map(|k| (*k).to_string()).collect();
        let types: Vec<String> = types.iter().map(|t| (*t).to_string()).collect();
        parse_oracle_text(oracle_text, card_name, &keywords, &types, &[]).abilities
    }

    /// Stage `definition` at a target-selection prompt as an AI-controlled
    /// spell, keeping its object in Hand as the production cast pipeline does
    /// until `finalize_cast` moves it to Stack. Offer `legal_targets` at the
    /// current slot and return the policy verdict for `candidate_target`.
    fn target_verdict_for_definition(
        state: &mut GameState,
        card_name: &str,
        definition: &AbilityDefinition,
        legal_targets: Vec<TargetRef>,
        candidate_target: TargetRef,
    ) -> PolicyVerdict {
        let source_id = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            card_name.to_string(),
            Zone::Hand,
        );
        let card_id = state.objects[&source_id].card_id;
        let ability = build_resolved_from_def(definition, source_id, PlayerId(0));
        let (decision, candidate) = install_target_selection_ctx(
            state,
            ability,
            source_id,
            card_id,
            legal_targets,
            Some(candidate_target),
        );
        let config = AiConfig::default();
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        AntiSelfHarmPolicy.verdict(&ctx)
    }

    fn reject_kind(verdict: &PolicyVerdict) -> Option<&'static str> {
        match verdict {
            PolicyVerdict::Reject { reason } => Some(reason.kind),
            PolicyVerdict::Score { .. } => None,
        }
    }

    fn score_delta(verdict: &PolicyVerdict) -> f64 {
        match verdict {
            PolicyVerdict::Score { delta, .. } => *delta,
            PolicyVerdict::Reject { reason } => {
                panic!("expected a scoring verdict, got Reject({})", reason.kind)
            }
        }
    }

    const BEAST_WITHIN_ORACLE: &str =
        "Destroy target permanent. Its controller creates a 3/3 green Beast creature token.";

    const REQUISITION_RAID_ORACLE: &str = "Spree (Choose one or more additional costs.)\n\
         + {1} — Destroy target artifact.\n\
         + {1} — Destroy target enchantment.\n\
         + {1} — Put a +1/+1 counter on each creature target player controls.";

    const TAJURU_ORACLE: &str =
        "Multikicker {1} (You may pay an additional {1} any number of times as you cast this \
         spell.)\nChoose target creature, then choose another target creature for each time this \
         spell was kicked. Put X +1/+1 counters on each of them.";

    #[test]
    fn beast_within_own_land_rejected_when_opponent_permanent_is_legal() {
        let mut state = make_state();
        let own_forest = add_land(&mut state, PlayerId(0), "Forest", false);
        let opponent_creature = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let abilities = parsed_abilities("Beast Within", BEAST_WITHIN_ORACLE, &[], &["Instant"]);
        assert!(
            matches!(*abilities[0].effect, Effect::Destroy { .. }),
            "Beast Within must still parse as a Destroy: {:?}",
            abilities[0].effect
        );

        let verdict = target_verdict_for_definition(
            &mut state,
            "Beast Within",
            &abilities[0],
            vec![
                TargetRef::Object(own_forest),
                TargetRef::Object(opponent_creature),
            ],
            TargetRef::Object(own_forest),
        );

        assert_eq!(
            reject_kind(&verdict),
            Some("anti_self_harm_own_permanent_with_opponent_target"),
            "destroying our own Forest while an opponent's creature is legal in the same slot \
             must be vetoed, got {verdict:?}"
        );
    }

    #[test]
    fn own_permanent_allowed_when_it_is_the_only_legal_target() {
        let mut state = make_state();
        let own_forest = add_land(&mut state, PlayerId(0), "Forest", false);
        let abilities = parsed_abilities("Beast Within", BEAST_WITHIN_ORACLE, &[], &["Instant"]);

        let verdict = target_verdict_for_definition(
            &mut state,
            "Beast Within",
            &abilities[0],
            vec![TargetRef::Object(own_forest)],
            TargetRef::Object(own_forest),
        );

        assert_eq!(
            reject_kind(&verdict),
            None,
            "with no opponent-controlled object in the slot the veto must stand down — an \
             already-announced spell still has to pick something, got {verdict:?}"
        );
    }

    #[test]
    fn red_elemental_blast_own_blue_permanent_rejected() {
        let mut state = make_state();
        let own_commander = add_creature(&mut state, PlayerId(0), "Blue Commander", 3, 3);
        let opponent_permanent = add_creature(&mut state, PlayerId(1), "Blue Drake", 2, 2);
        for id in [own_commander, opponent_permanent] {
            state.objects.get_mut(&id).unwrap().color = vec![ManaColor::Blue];
        }
        let abilities = parsed_abilities(
            "Red Elemental Blast",
            "Choose one —\n• Counter target blue spell.\n• Destroy target blue permanent.",
            &[],
            &["Instant"],
        );
        let destroy_mode = abilities
            .iter()
            .find(|ability| matches!(*ability.effect, Effect::Destroy { .. }))
            .expect("Red Elemental Blast must parse a 'destroy target blue permanent' mode");

        let verdict = target_verdict_for_definition(
            &mut state,
            "Red Elemental Blast",
            destroy_mode,
            vec![
                TargetRef::Object(own_commander),
                TargetRef::Object(opponent_permanent),
            ],
            TargetRef::Object(own_commander),
        );

        assert_eq!(
            reject_kind(&verdict),
            Some("anti_self_harm_own_permanent_with_opponent_target"),
            "blasting our own blue permanent while an opponent's is legal must be vetoed, \
             got {verdict:?}"
        );
    }

    #[test]
    fn bouncing_our_own_creature_is_not_vetoed() {
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let abilities = parsed_abilities(
            "Unsummon",
            "Return target creature to its owner's hand.",
            &[],
            &["Instant"],
        );
        assert!(
            matches!(*abilities[0].effect, Effect::Bounce { .. }),
            "Unsummon must still parse as a Bounce: {:?}",
            abilities[0].effect
        );

        let verdict = target_verdict_for_definition(
            &mut state,
            "Unsummon",
            &abilities[0],
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            TargetRef::Object(own_id),
        );

        assert_eq!(
            reject_kind(&verdict),
            None,
            "returning our own creature (an ETB re-buy or a rescue in response to removal) is a \
             value play the veto must not categorically forbid, got {verdict:?}"
        );
    }

    #[test]
    fn flickering_our_own_permanent_is_not_vetoed() {
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let abilities = parsed_abilities(
            "Flicker",
            "Exile target nontoken permanent, then return it to the battlefield under its \
             owner's control.",
            &[],
            &["Instant"],
        );

        let verdict = target_verdict_for_definition(
            &mut state,
            "Flicker",
            &abilities[0],
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            TargetRef::Object(own_id),
        );

        assert_eq!(
            reject_kind(&verdict),
            None,
            "the exile leg of a flicker only looks harmful — the return leg makes our own \
             permanent the intended target, got {verdict:?}"
        );
    }

    #[test]
    fn own_land_removal_costs_at_least_the_land_card_value() {
        let mut state = make_state();
        let own_forest = add_land(&mut state, PlayerId(0), "Forest", false);
        let land_value = intrinsic_value(&state, own_forest);
        assert!(
            land_value > 0.0,
            "a land must carry a non-zero card value, got {land_value}"
        );
        let config = AiConfig::default();

        // Only our own land is legal, so the slot-local veto stands down and the
        // magnitude of the score itself is what is under test.
        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(own_forest)],
            Some(TargetRef::Object(own_forest)),
        );
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score = AntiSelfHarmPolicy.score(&ctx);

        assert!(
            score <= -land_value,
            "a land's mana value is 0 (CR 202.3), so destroying our own land must still \
             cost at least its card value ({land_value}), got {score}"
        );
    }

    #[test]
    fn strength_of_tajuru_real_parse_prefers_own_creature() {
        // Three-way trace on the real parse. The chain is
        // `TargetOnly{Creature}` -> `PutCounter{+1/+1, X, ParentTarget}`. Against
        // a battlefield creature only the `TargetOnly` marker matches (the payoff
        // is keyed to `ParentTarget`), and it is Contextual, so
        // `targeted_object_impact` is
        // `Some(0.0)` — inside the preference band and therefore NOT a signal.
        // Layer 2, the spell-level aggregate, is +1.0 from the `PutCounter` and
        // settles it as Beneficial. Reading `Some(0.0)` as "harmful" is what made
        // the AI hand the counters to an opponent.
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let abilities = parsed_abilities(
            "Strength of the Tajuru",
            TAJURU_ORACLE,
            &["Multikicker"],
            &["Sorcery"],
        );
        let chain = abilities
            .iter()
            .find(|ability| matches!(*ability.effect, Effect::TargetOnly { .. }))
            .expect("Strength of the Tajuru must parse a TargetOnly marker chain");
        assert!(
            ability_tree_any(chain, |effect| matches!(
                effect,
                Effect::PutCounter {
                    target: TargetFilter::ParentTarget,
                    ..
                }
            )),
            "the payoff leaf must still be a ParentTarget-keyed PutCounter: {chain:?}"
        );

        let legal = vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)];
        let own = target_verdict_for_definition(
            &mut state,
            "Strength of the Tajuru",
            chain,
            legal.clone(),
            TargetRef::Object(own_id),
        );
        let opponent = target_verdict_for_definition(
            &mut state,
            "Strength of the Tajuru",
            chain,
            legal,
            TargetRef::Object(opp_id),
        );

        let own_score = score_delta(&own);
        let opponent_score = score_delta(&opponent);
        assert!(
            own_score > opponent_score,
            "X +1/+1 counters must go on our own creature: own={own_score}, \
             opponent={opponent_score}"
        );
    }

    #[test]
    fn practiced_offense_rejected_without_a_friendly_creature_recipient() {
        let mut state = make_state();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        add_creature(&mut state, PlayerId(1), "Opponent Creature", 2, 2);

        let spell_id = create_object(
            &mut state,
            CardId(90_007),
            PlayerId(0),
            "Practiced Offense".to_string(),
            Zone::Hand,
        );
        let spell = state.objects.get_mut(&spell_id).unwrap();
        spell.card_types.core_types.push(CoreType::Sorcery);
        spell.mana_cost = ManaCost::zero();
        *Arc::make_mut(&mut spell.abilities) = parsed_abilities(
            "Practiced Offense",
            "Put a +1/+1 counter on each creature target player controls. Target creature gains \
             your choice of double strike or lifelink until end of turn.",
            &[],
            &["Sorcery"],
        );

        let candidate = engine::ai_support::candidate_actions(&state)
            .into_iter()
            .find(|candidate| {
                matches!(candidate.action, GameAction::CastSpell { object_id, .. } if object_id == spell_id)
            })
            .expect("the engine must offer the cast before the policy rejects it");
        let verdicts = shared_registry_verdicts_for(&state, &candidate);
        assert!(matches!(
            verdicts
                .iter()
                .find(|(id, _)| *id == PolicyId::AntiSelfHarm)
                .map(|(_, verdict)| verdict),
            Some(PolicyVerdict::Reject { reason })
                if reason.kind == "anti_self_harm_beneficial_creature_spell_no_friendly_recipient"
        ));

        add_creature(&mut state, PlayerId(0), "Friendly Creature", 2, 2);
        let verdicts = shared_registry_verdicts_for(&state, &candidate);
        assert!(matches!(
            verdicts
                .iter()
                .find(|(id, _)| *id == PolicyId::AntiSelfHarm)
                .map(|(_, verdict)| verdict),
            Some(PolicyVerdict::Score { .. })
        ));
    }

    /// AntiSelfHarm's verdict on P0 casting the spell `setup` places, with mana for it floating.
    fn cast_verdict(
        format: FormatConfig,
        players: u8,
        setup: impl FnOnce(&mut GameScenario) -> ObjectId,
    ) -> PolicyVerdict {
        let mut scenario = GameScenario::new_with_format(format, players, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let spell_id = setup(&mut scenario);
        let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
        scenario.with_mana_pool(
            PlayerId(0),
            vec![
                mana(ManaType::White),
                mana(ManaType::White),
                mana(ManaType::White),
                mana(ManaType::White),
                mana(ManaType::Green),
                mana(ManaType::Black),
            ],
        );
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let state = runner.state();
        let candidate = engine::ai_support::candidate_actions(state)
            .into_iter()
            .find(|candidate| {
                matches!(candidate.action, GameAction::CastSpell { object_id, .. } if object_id == spell_id)
            })
            .expect("the engine offers the cast");
        shared_registry_verdicts_for(state, &candidate)
            .into_iter()
            .find_map(|(id, verdict)| (id == PolicyId::AntiSelfHarm).then_some(verdict))
            .expect("AntiSelfHarm judges the cast")
    }

    /// `cast_verdict` in Two-Headed Giant for the real `spell`, with the teammate controlling
    /// Grizzly Bears and P0 controlling Grizzly Bears too when `own_bears`.
    fn two_headed_giant_cast_verdict(spell: &str, own_bears: bool) -> PolicyVerdict {
        cast_verdict(FormatConfig::two_headed_giant(), 4, |scenario| {
            let db = crate::test_support::shared_integration_card_db();
            scenario.add_real_card(PlayerId(1), "Grizzly Bears", Zone::Battlefield, db);
            if own_bears {
                scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Battlefield, db);
            }
            scenario.add_real_card(PlayerId(0), spell, Zone::Hand, db)
        })
    }

    /// A creature-benefit spell needs a creature of the AI's own: with only the teammate's Grizzly
    /// Bears, Silverflame Ritual and Giant Growth are refused; with its own, Silverflame is not.
    #[test]
    fn a_beneficial_creature_spell_needs_a_creature_of_the_ais_own() {
        let reason = |verdict: PolicyVerdict| match verdict {
            PolicyVerdict::Reject { reason } => Some(reason.kind),
            PolicyVerdict::Score { .. } => None,
        };
        assert_eq!(
            reason(two_headed_giant_cast_verdict("Silverflame Ritual", false)),
            Some("anti_self_harm_beneficial_creature_spell_no_friendly_recipient")
        );
        assert_eq!(
            reason(two_headed_giant_cast_verdict("Silverflame Ritual", true)),
            None
        );
        assert_eq!(
            reason(two_headed_giant_cast_verdict("Giant Growth", false)),
            Some("anti_self_harm_beneficial_creature_spell_no_friendly_recipient")
        );
    }

    /// Zombify's target is a creature card in the graveyard, not a creature on the battlefield, so
    /// the cast is not refused, with or without a creature of P0's own on the battlefield.
    #[test]
    fn a_reanimation_spell_is_not_refused_for_want_of_a_battlefield_recipient() {
        for (format, players) in [
            (FormatConfig::standard(), 2),
            (FormatConfig::two_headed_giant(), 4),
        ] {
            for own_bears in [true, false] {
                let verdict = cast_verdict(format.clone(), players, |scenario| {
                    let db = crate::test_support::shared_integration_card_db();
                    if own_bears {
                        scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Battlefield, db);
                    }
                    scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Graveyard, db);
                    scenario.add_real_card(PlayerId(0), "Zombify", Zone::Hand, db)
                });
                assert!(
                    matches!(verdict, PolicyVerdict::Score { .. }),
                    "{players} players, own Bears {own_bears}: {verdict:?}"
                );
            }
        }
    }

    const ANIMATE_LAND: &str =
        "Until end of turn, target land becomes a 3/3 creature that's still a land.";

    /// Animate Land's recipient is a land, not a creature: beside its own Grizzly Bears, the AI
    /// casts it at its own Forest, which becomes a 3/3 creature land.
    #[test]
    fn a_land_animation_is_cast_at_the_ais_own_land() {
        let db = crate::test_support::shared_integration_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Battlefield, db);
        let forests = [
            scenario.add_real_card(PlayerId(0), "Forest", Zone::Battlefield, db),
            scenario.add_real_card(PlayerId(0), "Forest", Zone::Battlefield, db),
        ];
        let spell = scenario
            .add_spell_to_hand_from_oracle(PlayerId(0), "Animate Land", true, ANIMATE_LAND)
            .with_mana_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Green],
            })
            .id();
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let candidate = engine::ai_support::candidate_actions(runner.state())
            .into_iter()
            .find(|candidate| {
                matches!(candidate.action, GameAction::CastSpell { object_id, .. } if object_id == spell)
            })
            .expect("the engine offers the cast");
        let verdict = shared_registry_verdicts_for(runner.state(), &candidate)
            .into_iter()
            .find_map(|(id, verdict)| (id == PolicyId::AntiSelfHarm).then_some(verdict));
        assert!(
            matches!(verdict, Some(PolicyVerdict::Score { .. })),
            "{verdict:?}"
        );

        runner.act(candidate.action).unwrap();
        let config = AiConfig::default();
        let mut rng = rand_chacha::ChaCha20Rng::seed_from_u64(0);
        let target = crate::search::choose_action(runner.state(), PlayerId(0), &config, &mut rng)
            .expect("the AI chooses a target");
        let GameAction::ChooseTarget {
            target: Some(TargetRef::Object(forest)),
        } = target
        else {
            panic!("unexpected target choice {target:?}");
        };
        assert!(forests.contains(&forest));
        runner.act(target).unwrap();
        while !runner.state().stack.is_empty() {
            runner.act(GameAction::PassPriority).unwrap();
        }
        let forest = &runner.state().objects[&forest];
        assert!(forest.card_types.core_types.contains(&CoreType::Creature));
        assert!(forest.card_types.core_types.contains(&CoreType::Land));
        assert_eq!(
            (
                forest.power(Reader::Outside),
                forest.toughness(Reader::Outside)
            ),
            (Some(3), Some(3))
        );
    }

    const PLEDGE_OF_UNITY: &str = "Put a +1/+1 counter on each creature you control. You gain 1 life for each creature you control.";

    /// Pledge of Unity with only the teammate's Grizzly Bears is charged as a wasted cast; with the
    /// AI's own Grizzly Bears it is not.
    #[test]
    fn a_you_control_pump_with_only_a_teammates_creature_is_a_wasted_cast() {
        let delta = |own_bears: bool| {
            let verdict = cast_verdict(FormatConfig::two_headed_giant(), 4, |scenario| {
                let db = crate::test_support::shared_integration_card_db();
                scenario.add_real_card(PlayerId(1), "Grizzly Bears", Zone::Battlefield, db);
                if own_bears {
                    scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Battlefield, db);
                }
                scenario
                    .add_spell_to_hand_from_oracle(
                        PlayerId(0),
                        "Pledge of Unity",
                        true,
                        PLEDGE_OF_UNITY,
                    )
                    .with_mana_cost(ManaCost::Cost {
                        generic: 1,
                        shards: vec![ManaCostShard::Green, ManaCostShard::White],
                    })
                    .id()
            });
            match verdict {
                PolicyVerdict::Score { delta, .. } => delta,
                PolicyVerdict::Reject { reason } => panic!("rejected: {}", reason.kind),
            }
        };
        let (teammate_only, own) = (delta(false), delta(true));
        assert!(teammate_only < 0.0, "{teammate_only}");
        assert!(teammate_only < own, "{teammate_only} vs {own}");
    }

    #[test]
    fn requisition_raid_counter_player_slot_prefers_self() {
        let mut state = make_state();
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let abilities = parsed_abilities(
            "Requisition Raid",
            REQUISITION_RAID_ORACLE,
            &["Spree"],
            &["Sorcery"],
        );
        assert_eq!(
            abilities.len(),
            3,
            "Requisition Raid must parse three Spree modes: {abilities:?}"
        );
        assert!(
            matches!(
                &*abilities[2].effect,
                Effect::PutCounterAll {
                    target: TargetFilter::Typed(typed),
                    ..
                } if typed.controller == Some(ControllerRef::TargetPlayer)
            ),
            "the counter mode must still be scoped to the chosen player's creatures: {:?}",
            abilities[2].effect
        );

        // All three Spree modes chosen. The engine linearises selected modes into a
        // single sub-ability chain, so both Destroy modes sit in `ctx.effects()`
        // beside the counter mode and drag the spell-level aggregate negative. Only
        // the per-player impact of the `TargetPlayer`-scoped counter mode can tell
        // the AI that the PLAYER slot is the beneficial one.
        let mut chain = abilities[1].clone();
        chain.sub_ability = Some(Box::new(abilities[2].clone()));
        let mut all_modes = abilities[0].clone();
        all_modes.sub_ability = Some(Box::new(chain));

        let legal = vec![
            TargetRef::Player(PlayerId(0)),
            TargetRef::Player(PlayerId(1)),
        ];
        let self_verdict = target_verdict_for_definition(
            &mut state,
            "Requisition Raid",
            &all_modes,
            legal.clone(),
            TargetRef::Player(PlayerId(0)),
        );
        let opponent_verdict = target_verdict_for_definition(
            &mut state,
            "Requisition Raid",
            &all_modes,
            legal,
            TargetRef::Player(PlayerId(1)),
        );

        assert_eq!(
            reject_kind(&self_verdict),
            None,
            "putting the +1/+1 counters on our own creatures must be allowed, got {self_verdict:?}"
        );
        assert_eq!(
            reject_kind(&opponent_verdict),
            Some("anti_self_harm_wrong_player_target"),
            "handing an opponent a +1/+1 counter on each of their creatures must be vetoed, \
             got {opponent_verdict:?}"
        );
    }

    #[test]
    fn mutate_target_prefers_own_creature() {
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let config = AiConfig::default();
        let context = crate::context::AiContext::empty(&config.weights);

        let (decision, candidate) = make_mutate_target_selection_ctx(
            &mut state,
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(own_id)),
        );
        let ctx_own = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_own = AntiSelfHarmPolicy.score(&ctx_own);

        let (decision, candidate) = make_mutate_target_selection_ctx(
            &mut state,
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(opp_id)),
        );
        let ctx_opp = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_opp = AntiSelfHarmPolicy.score(&ctx_opp);

        assert!(
            score_own > score_opp,
            "Mutate should prefer own creature: own={score_own}, opp={score_opp}"
        );
    }

    #[test]
    fn negative_pump_prefers_opponent_creature() {
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let config = AiConfig::default();

        let effect = Effect::Pump {
            power: PtValue::Fixed(-3),
            toughness: PtValue::Fixed(-3),
            target: TargetFilter::Any,
        };

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect.clone(),
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(own_id)),
        );
        let ctx_own = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_own = AntiSelfHarmPolicy.score(&ctx_own);

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(opp_id)),
        );
        let ctx_opp = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_opp = AntiSelfHarmPolicy.score(&ctx_opp);

        assert!(
            score_opp > score_own,
            "Pump -3/-3 should prefer opponent creature: own={score_own}, opp={score_opp}"
        );
    }

    #[test]
    fn harmful_destroy_prefers_opponent_creature() {
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let config = AiConfig::default();

        let effect = Effect::Destroy {
            target: TargetFilter::Any,
            cant_regenerate: false,
        };

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect.clone(),
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(own_id)),
        );
        let ctx_own = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_own = AntiSelfHarmPolicy.score(&ctx_own);

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(opp_id)),
        );
        let ctx_opp = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_opp = AntiSelfHarmPolicy.score(&ctx_opp);

        assert!(
            score_opp > score_own,
            "Destroy should prefer opponent creature: own={score_own}, opp={score_opp}"
        );
    }

    #[test]
    fn beneficial_player_target_prefers_self() {
        let mut state = make_state();
        let config = AiConfig::default();

        let effect = Effect::Pump {
            power: PtValue::Fixed(3),
            toughness: PtValue::Fixed(3),
            target: TargetFilter::Any,
        };

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect.clone(),
            vec![
                TargetRef::Player(PlayerId(0)),
                TargetRef::Player(PlayerId(1)),
            ],
            Some(TargetRef::Player(PlayerId(0))),
        );
        let ctx_self = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_self = AntiSelfHarmPolicy.score(&ctx_self);

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![
                TargetRef::Player(PlayerId(0)),
                TargetRef::Player(PlayerId(1)),
            ],
            Some(TargetRef::Player(PlayerId(1))),
        );
        let ctx_opp = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_opp = AntiSelfHarmPolicy.score(&ctx_opp);

        assert!(
            score_self > score_opp,
            "Beneficial spell targeting player should prefer self: self={score_self}, opp={score_opp}"
        );
    }

    #[test]
    fn discard_then_draw_player_target_prefers_self() {
        let state = make_state();
        let config = AiConfig::default();
        let sub = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 2 },
                target: engine::types::ability::TargetFilter::Controller,
            },
            Vec::new(),
            ObjectId(100),
            PlayerId(0),
        );
        let ability = ResolvedAbility::new(
            Effect::DiscardCard {
                count: 1,
                target: TargetFilter::Any,
            },
            Vec::new(),
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(sub);
        let legal_targets = vec![
            TargetRef::Player(PlayerId(0)),
            TargetRef::Player(PlayerId(1)),
        ];
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::TargetSelection {
                player: PlayerId(0),
                pending_cast: Box::new(PendingCast::new(
                    ObjectId(100),
                    CardId(100),
                    ability.clone(),
                    ManaCost::zero(),
                )),
                target_slots: vec![TargetSelectionSlot {
                    legal_targets: legal_targets.clone(),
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
        let self_candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Player(PlayerId(0))),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let self_ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &self_candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let opp_candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Player(PlayerId(1))),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let opp_ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &opp_candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let self_score = AntiSelfHarmPolicy.score(&self_ctx);
        let opp_score = AntiSelfHarmPolicy.score(&opp_ctx);
        assert!(
            self_score > opp_score,
            "Net card-positive discard/draw should prefer self: self={self_score}, opp={opp_score}"
        );
    }

    #[test]
    fn draw_then_parent_target_discard_prefers_opponent() {
        let mut state = make_state();
        let discard = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Discard {
                count: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::ParentTarget,
                selection: CardSelectionMode::Chosen,
                unless_filter: None,
                filter: None,
                min_count: 0,
            },
        );
        let definition = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Player,
            },
        )
        .sub_ability(discard);
        cast_live_targeting_definition(&mut state, CardId(100), "Draw then discard", definition);
        for (player, is_self) in [(PlayerId(0), true), (PlayerId(1), false)] {
            for bulk in [false, true] {
                let action = if bulk {
                    GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(player)],
                    }
                } else {
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(player)),
                    }
                };
                let verdict = live_target_verdict(&state, action.clone());
                if is_self {
                    assert_eq!(
                        reject_kind(&verdict),
                        Some("anti_self_harm_wrong_player_target"),
                        "the real cast's Draw/ParentTarget Discard chain rejects self for {action:?}"
                    );
                } else {
                    assert_eq!(
                        score_delta(&verdict),
                        4.8,
                        "the real cast's Draw/ParentTarget Discard chain keeps its exact opponent score for {action:?}"
                    );
                }
                assert_live_target_action_advances(&state, action);
            }
        }
    }

    #[test]
    fn exact_zero_player_targets_score_zero_for_choose_and_bulk() {
        let mut state = make_state();
        let definition = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 0 },
                target: TargetFilter::Player,
            },
        );
        cast_live_targeting_definition(&mut state, CardId(101), "Zero draw", definition);

        for action in [
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(PlayerId(0))),
            },
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(PlayerId(1))),
            },
            GameAction::SelectTargets {
                targets: vec![TargetRef::Player(PlayerId(0))],
            },
            GameAction::SelectTargets {
                targets: vec![TargetRef::Player(PlayerId(1))],
            },
        ] {
            let verdict = live_target_verdict(&state, action.clone());
            assert!(matches!(
                verdict,
                PolicyVerdict::Score { delta, ref reason }
                    if delta == 0.0 && reason.kind == "anti_self_harm_score"
            ));
            assert_live_target_action_advances(&state, action);
        }
    }

    #[test]
    fn exact_dynamic_draw_and_chosen_discard_cover_actions_and_reducer() {
        for (name, effect, expect_self_reject) in [
            (
                "draw",
                Effect::Draw {
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(TypedFilter::creature()),
                        },
                    },
                    target: TargetFilter::Player,
                },
                false,
            ),
            (
                "discard",
                Effect::Discard {
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(TypedFilter::creature()),
                        },
                    },
                    target: TargetFilter::Player,
                    filter: None,
                    selection: CardSelectionMode::Chosen,
                    unless_filter: None,
                    min_count: 0,
                },
                true,
            ),
        ] {
            for creature_count in [0, 1] {
                let mut state = make_state();
                if creature_count == 1 {
                    let creature =
                        add_creature(&mut state, PlayerId(0), "counted reach guard", 1, 1);
                    assert!(state.battlefield.contains(&creature));
                }
                let definition = AbilityDefinition::new(AbilityKind::Spell, effect.clone());
                cast_live_targeting_definition(
                    &mut state,
                    CardId(10_100 + creature_count),
                    &format!("dynamic {name}"),
                    definition,
                );
                for (target, is_self) in [(PlayerId(0), true), (PlayerId(1), false)] {
                    for bulk in [false, true] {
                        let action = if bulk {
                            GameAction::SelectTargets {
                                targets: vec![TargetRef::Player(target)],
                            }
                        } else {
                            GameAction::ChooseTarget {
                                target: Some(TargetRef::Player(target)),
                            }
                        };
                        let verdict = live_target_verdict(&state, action.clone());
                        if creature_count == 0 {
                            assert!(
                                matches!(
                                    verdict,
                                    PolicyVerdict::Score { delta, ref reason }
                                        if delta == 0.0 && reason.kind == "anti_self_harm_score"
                                ),
                                "{name} zero {action:?} must take the exact neutral path"
                            );
                        } else if is_self == expect_self_reject {
                            assert!(
                                matches!(
                                    verdict,
                                    PolicyVerdict::Reject { ref reason }
                                        if reason.kind == "anti_self_harm_wrong_player_target"
                                ),
                                "{name} positive {action:?} must reject its harmful recipient"
                            );
                        } else {
                            let expected = if name == "draw" {
                                LIVE_CAST_SELF_TARGET_WITH_ONE_CREATURE_BAND
                            } else {
                                4.8
                            };
                            assert_eq!(
                                score_delta(&verdict),
                                expected,
                                "{name} positive {action:?} must retain the exact directional score"
                            );
                            assert!(matches!(
                                verdict,
                                PolicyVerdict::Score { ref reason, .. }
                                    if reason.kind == "anti_self_harm_score"
                            ));
                        }
                        assert_live_target_action_advances(&state, action);
                    }
                }
            }
        }
    }

    #[test]
    fn exact_small_signed_impact_ignores_controller_rider_in_both_action_forms() {
        let mut state = make_state();
        let rider = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            },
        );
        let definition = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 1 },
                target: Some(TargetFilter::Player),
            },
        )
        .sub_ability(rider);
        cast_live_targeting_definition(
            &mut state,
            CardId(10_200),
            "controller rider source",
            definition,
        );
        for (target, is_self) in [(PlayerId(0), true), (PlayerId(1), false)] {
            for bulk in [false, true] {
                let action = if bulk {
                    GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(target)],
                    }
                } else {
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(target)),
                    }
                };
                let verdict = live_target_verdict(&state, action.clone());
                if is_self {
                    assert_eq!(
                        reject_kind(&verdict),
                        Some("anti_self_harm_wrong_player_target")
                    );
                } else {
                    assert_eq!(score_delta(&verdict), 4.8);
                    assert!(matches!(
                        verdict,
                        PolicyVerdict::Score { ref reason, .. }
                            if reason.kind == "anti_self_harm_score"
                    ));
                }
                assert_live_target_action_advances(&state, action);
            }
        }
    }

    #[test]
    fn exact_unavailable_cases_keep_legacy_player_verdicts_for_both_action_forms() {
        let assert_fallback = |name: &str, definition: AbilityDefinition, harmful: bool| {
            for (player, is_self) in [(PlayerId(0), true), (PlayerId(1), false)] {
                for bulk in [false, true] {
                    let mut state = make_state();
                    cast_live_targeting_definition(
                        &mut state,
                        CardId(10_300),
                        &format!("legacy fallback {name}"),
                        definition.clone(),
                    );
                    let action = if bulk {
                        GameAction::SelectTargets {
                            targets: vec![TargetRef::Player(player)],
                        }
                    } else {
                        GameAction::ChooseTarget {
                            target: Some(TargetRef::Player(player)),
                        }
                    };
                    assert_eq!(
                        live_exact_target_impact(&state, TargetRef::Player(player)),
                        None,
                        "{name} must be unavailable to the exact-impact classifier"
                    );
                    let verdict = live_target_verdict(&state, action.clone());
                    let should_reject = is_self == harmful;
                    assert!(
                        matches!(verdict, PolicyVerdict::Reject { ref reason }
                            if reason.kind == "anti_self_harm_wrong_player_target")
                            == should_reject,
                        "{name} {action:?} must retain the legacy recipient direction"
                    );
                    if !should_reject {
                        let expected = if is_self {
                            LIVE_CAST_SELF_TARGET_BAND
                        } else {
                            4.8
                        };
                        assert_eq!(
                            score_delta(&verdict),
                            expected,
                            "{name} retains the probed fallback band"
                        );
                    }
                    assert_live_target_action_advances(&state, action);
                }
            }
        };
        let unknown_draw = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Player,
            },
        );
        let unknown_discard = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Discard {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Player,
                filter: None,
                selection: CardSelectionMode::Chosen,
                unless_filter: None,
                min_count: 0,
            },
        );
        assert_fallback("unknown Draw", unknown_draw.clone(), false);
        assert_fallback("unknown Discard", unknown_discard.clone(), true);
        for (name, filter, unless_filter, selection) in [
            (
                "filtered Discard",
                Some(TargetFilter::Any),
                None,
                CardSelectionMode::Chosen,
            ),
            (
                "unless-filtered Discard",
                None,
                Some(TargetFilter::Any),
                CardSelectionMode::Chosen,
            ),
            ("non-Chosen Discard", None, None, CardSelectionMode::Random),
        ] {
            assert_fallback(
                name,
                AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::Discard {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Player,
                        filter,
                        selection,
                        unless_filter,
                        min_count: 0,
                    },
                ),
                true,
            );
        }
        let controller_rider = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
        );
        assert_fallback(
            "unknown Draw plus Controller",
            unknown_draw.clone().sub_ability(controller_rider),
            false,
        );
        let mut otherwise = unknown_draw.clone();
        otherwise.else_ability = Some(Box::new(unknown_draw.clone()));
        assert_fallback("otherwise branch", otherwise, false);

        let mut state = make_state();
        cast_live_targeting_definition(
            &mut state,
            CardId(10_300),
            "legacy fallback multiple slots",
            unknown_draw,
        );
        let WaitingFor::TargetSelection { target_slots, .. } = &mut state.waiting_for else {
            unreachable!("the real cast installs target selection");
        };
        target_slots.push(target_slots[0].clone());
        for (player, is_self) in [(PlayerId(0), true), (PlayerId(1), false)] {
            let choose = GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            };
            assert_eq!(
                live_exact_target_impact(&state, TargetRef::Player(player)),
                None,
                "multiple slots must be unavailable to the exact-impact classifier"
            );
            let verdict = live_target_verdict(&state, choose.clone());
            if is_self {
                assert_eq!(
                    score_delta(&verdict),
                    LIVE_CAST_SELF_TARGET_BAND,
                    "multiple slots retain the beneficial self fallback"
                );
            } else {
                assert_eq!(
                    reject_kind(&verdict),
                    Some("anti_self_harm_wrong_player_target"),
                    "multiple slots retain the beneficial opponent rejection"
                );
            }
            assert_live_target_action_advances(&state, choose);

            let bulk = GameAction::SelectTargets {
                targets: vec![TargetRef::Player(player)],
            };
            let bulk_verdict = live_target_verdict(&state, bulk.clone());
            if is_self {
                assert_eq!(score_delta(&bulk_verdict), LIVE_CAST_SELF_TARGET_BAND);
            } else {
                assert_eq!(
                    reject_kind(&bulk_verdict),
                    Some("anti_self_harm_wrong_player_target")
                );
            }
            let error = engine::game::apply_as_current(&mut state.clone(), bulk)
                .expect_err("one bulk target cannot satisfy two required target slots");
            assert!(
                matches!(error, engine::game::EngineError::InvalidAction(ref message)
                    if message == "Expected between 2 and 2 targets, got 1"),
                "the real reducer must reject an incomplete bulk declaration: {error:?}"
            );
        }
    }

    #[test]
    fn unbound_parent_target_does_not_rebind_an_already_selected_root_for_later_slot() {
        let mut state = make_state();
        let later = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Player,
            },
        );
        let discard = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Discard {
                count: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::ParentTarget,
                filter: None,
                selection: CardSelectionMode::Chosen,
                unless_filter: None,
                min_count: 0,
            },
        );
        let definition = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Player,
            },
        )
        .sub_ability(discard);
        cast_live_targeting_definition(
            &mut state,
            CardId(10_301),
            "later independent target source",
            definition,
        );
        let WaitingFor::TargetSelection {
            pending_cast,
            target_slots,
            selection,
            ..
        } = &mut state.waiting_for
        else {
            unreachable!("the real cast installs target selection");
        };
        let mut sibling = build_resolved_from_def(&later, pending_cast.object_id, PlayerId(0));
        sibling.sub_link = engine::types::ability::SubAbilityLink::SequentialSibling;
        pending_cast
            .ability
            .sub_ability
            .as_mut()
            .expect("the full definition carries the ParentTarget child")
            .sub_ability = Some(Box::new(sibling));
        target_slots.push(target_slots[0].clone());
        selection.current_slot = 1;
        selection
            .selected_slots
            .push(Some(TargetRef::Player(PlayerId(1))));
        let (unbound, incorrectly_bound) = live_targeted_impacts(&state, PlayerId(0));
        assert_eq!(
            unbound,
            Some(1.4),
            "the later slot remains unbound: Draw(1) plus independent GainLife(1)"
        );
        assert_eq!(
            incorrectly_bound,
            Some(-1.6),
            "temporarily binding ParentTarget would reverse the later-slot direction"
        );
        for (player, is_self) in [(PlayerId(0), true), (PlayerId(1), false)] {
            let choose = GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            };
            assert_eq!(
                live_exact_target_impact(&state, TargetRef::Player(player)),
                None,
                "the selected root and later independent slot must be unavailable to exact impact"
            );
            let verdict = live_target_verdict(&state, choose.clone());
            if is_self {
                assert_eq!(score_delta(&verdict), LIVE_CAST_SELF_TARGET_BAND);
            } else {
                assert_eq!(
                    reject_kind(&verdict),
                    Some("anti_self_harm_wrong_player_target")
                );
            }
            assert_live_target_action_advances(&state, choose);

            let bulk = GameAction::SelectTargets {
                targets: vec![TargetRef::Player(player)],
            };
            let bulk_verdict = live_target_verdict(&state, bulk.clone());
            if is_self {
                assert_eq!(score_delta(&bulk_verdict), LIVE_CAST_SELF_TARGET_BAND);
            } else {
                assert_eq!(
                    reject_kind(&bulk_verdict),
                    Some("anti_self_harm_wrong_player_target")
                );
            }
            // CR 115.1 + CR 601.2c: slot 0 is already announced, so a flat list
            // is rejected at the one-slot-at-a-time gate before the target count
            // is ever checked. The fresh-prompt count rejection for the same
            // incomplete list is covered by
            // `exact_unavailable_cases_keep_legacy_player_verdicts_for_both_action_forms`.
            let error = engine::game::apply_as_current(&mut state.clone(), bulk)
                .expect_err("bulk input cannot answer an in-progress announcement");
            let engine::game::EngineError::InvalidAction(message) = error else {
                panic!("the real reducer must reject the bulk declaration as an invalid action");
            };
            assert_eq!(
                message, "An in-progress target announcement must be answered one slot at a time",
                "the real reducer must reject bulk input while an earlier slot is answered"
            );
        }
    }

    #[test]
    fn opponent_discards_and_you_draw_prefers_opponent() {
        let state = make_state();
        let config = AiConfig::default();
        let sub = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: engine::types::ability::TargetFilter::Controller,
            },
            Vec::new(),
            ObjectId(100),
            PlayerId(0),
        );
        let ability = ResolvedAbility::new(
            Effect::DiscardCard {
                count: 1,
                target: TargetFilter::Any,
            },
            Vec::new(),
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(sub);
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::TargetSelection {
                player: PlayerId(0),
                pending_cast: Box::new(PendingCast::new(
                    ObjectId(100),
                    CardId(100),
                    ability,
                    ManaCost::zero(),
                )),
                target_slots: vec![TargetSelectionSlot {
                    legal_targets: vec![
                        TargetRef::Player(PlayerId(0)),
                        TargetRef::Player(PlayerId(1)),
                    ],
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
        let self_candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Player(PlayerId(0))),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let self_ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &self_candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let opp_candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Player(PlayerId(1))),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let opp_ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &opp_candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let self_score = AntiSelfHarmPolicy.score(&self_ctx);
        let opp_score = AntiSelfHarmPolicy.score(&opp_ctx);
        assert!(
            opp_score > self_score,
            "Targeted discard plus untargeted draw should still prefer opponent: self={self_score}, opp={opp_score}"
        );
    }

    #[test]
    fn plus_counter_is_beneficial() {
        let effect = Effect::PutCounter {
            counter_type: CounterType::Plus1Plus1,
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
        };
        assert_eq!(effect_polarity(&effect), EffectPolarity::Beneficial);
    }

    #[test]
    fn minus_counter_is_harmful() {
        let effect = Effect::PutCounter {
            counter_type: CounterType::Minus1Minus1,
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
        };
        assert_eq!(effect_polarity(&effect), EffectPolarity::Harmful);
    }

    #[test]
    fn generic_positive_pt_counter_is_beneficial() {
        let effect = Effect::PutCounter {
            counter_type: CounterType::Generic("+0/+1".to_string()),
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
        };
        assert_eq!(effect_polarity(&effect), EffectPolarity::Beneficial);
    }

    #[test]
    fn generic_negative_pt_counter_is_harmful() {
        let effect = Effect::PutCounter {
            counter_type: CounterType::Generic("-0/-1".to_string()),
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
        };
        assert_eq!(effect_polarity(&effect), EffectPolarity::Harmful);
    }

    /// Regression: Katsumasa, the Animator upkeep trigger uses `Effect::PutCounter`
    /// with a `+1/+1` counter. Prior to the classifier fix, `effect_polarity`
    /// fell through to the default `Contextual` arm, flipping the AI's
    /// anti-self-harm preference and making it target opponents' artifacts.
    #[test]
    fn put_counter_plus_is_beneficial() {
        let effect = Effect::PutCounter {
            counter_type: CounterType::Plus1Plus1,
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
        };
        assert_eq!(effect_polarity(&effect), EffectPolarity::Beneficial);
    }

    #[test]
    fn put_counter_all_minus_is_harmful() {
        let effect = Effect::PutCounterAll {
            counter_type: CounterType::Minus1Minus1,
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
        };
        assert_eq!(effect_polarity(&effect), EffectPolarity::Harmful);
    }

    #[test]
    fn proliferate_is_contextual_before_target_selection() {
        assert_eq!(
            effect_polarity(&Effect::Proliferate),
            EffectPolarity::Contextual
        );
    }

    /// CR 122.1: Removing a +1/+1 counter harms its bearer; removing a
    /// -1/-1 counter helps it (Hexcaster's Mark, Vampire Hexmage). Prior
    /// to the fix RemoveCounter was lumped under the catch-all "harmful"
    /// arm, inverting AI target preference for -1/-1 removal.
    #[test]
    fn remove_plus_counter_is_harmful() {
        let effect = Effect::RemoveCounter {
            counter_type: Some(CounterType::Plus1Plus1),
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
            scope: engine::types::ability::CounterRemovalScope::Single,
        };
        assert_eq!(effect_polarity(&effect), EffectPolarity::Harmful);
    }

    #[test]
    fn remove_minus_counter_is_beneficial() {
        let effect = Effect::RemoveCounter {
            counter_type: Some(CounterType::Minus1Minus1),
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
            scope: engine::types::ability::CounterRemovalScope::Single,
        };
        assert_eq!(effect_polarity(&effect), EffectPolarity::Beneficial);
    }

    #[test]
    fn unknown_effect_defaults_to_contextual() {
        let effect = Effect::GenericEffect {
            static_abilities: Vec::new(),
            target: None,
            duration: None,
            end_cost: None,
        };
        assert_eq!(effect_polarity(&effect), EffectPolarity::Contextual);
    }

    /// Regression: AI should not cast a pump spell when it has no creatures,
    /// since the only targets would be opponent creatures.
    #[test]
    fn pre_cast_penalises_duplicate_legendary() {
        let mut state = make_state();

        // AI already controls a legendary creature on the battlefield
        let existing = create_object(
            &mut state,
            CardId(200),
            PlayerId(0),
            "Thalia".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&existing).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.supertypes.push(Supertype::Legendary);
        obj.set_power(Some(2));
        obj.set_toughness(Some(1));

        // AI tries to cast a second copy from hand
        let spell_id = create_object(
            &mut state,
            CardId(201),
            PlayerId(0),
            "Thalia".to_string(),
            Zone::Hand,
        );
        let obj2 = state.objects.get_mut(&spell_id).unwrap();
        obj2.card_types.core_types.push(CoreType::Creature);
        obj2.card_types.supertypes.push(Supertype::Legendary);
        obj2.set_power(Some(2));
        obj2.set_toughness(Some(1));
        obj2.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
            engine::types::ability::AbilityKind::Spell,
            Effect::Draw {
                count: engine::types::ability::QuantityExpr::Fixed { value: 0 },
                target: engine::types::ability::TargetFilter::Controller,
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(201),
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score < -5.0,
            "Casting a duplicate legendary should be heavily penalised, got {score}"
        );
    }

    #[test]
    fn pre_cast_allows_first_legendary() {
        let mut state = make_state();

        // No existing legendary on battlefield — casting should be fine
        let spell_id = create_object(
            &mut state,
            CardId(202),
            PlayerId(0),
            "Thalia".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&spell_id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.supertypes.push(Supertype::Legendary);
        obj.set_power(Some(2));
        obj.set_toughness(Some(1));
        obj.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
            engine::types::ability::AbilityKind::Spell,
            Effect::Draw {
                count: engine::types::ability::QuantityExpr::Fixed { value: 0 },
                target: engine::types::ability::TargetFilter::Controller,
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(202),
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score >= -1.0,
            "Casting first copy of a legendary should not be penalised, got {score}"
        );
    }

    /// CR 704.5j: A "legend rule doesn't apply" exemption (Mirror Gallery's
    /// global static, Sakashima/Sliver Gravemother's scoped variants) means a
    /// second same-name legendary is legal and will NOT be put into the
    /// graveyard. The anti-self-harm legend penalty must defer to the engine's
    /// exemption predicate and apply no penalty when an exemption covers the
    /// controlled copy.
    #[test]
    fn pre_cast_does_not_penalise_duplicate_legendary_under_global_exemption() {
        let mut state = make_state();

        // AI already controls a legendary creature on the battlefield.
        let existing = create_object(
            &mut state,
            CardId(200),
            PlayerId(0),
            "Thalia".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&existing).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.supertypes.push(Supertype::Legendary);
        obj.set_power(Some(2));
        obj.set_toughness(Some(1));

        // A Mirror-Gallery-class permanent grants a GLOBAL legend-rule exemption
        // (affected = None => applies to every legendary permanent).
        let gallery = create_object(
            &mut state,
            CardId(210),
            PlayerId(0),
            "Mirror Gallery".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&gallery)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::RuleModExemption {
                action: RuleModExemptionAction::LegendRule,
            }));

        // AI tries to cast a second copy from hand.
        let spell_id = create_object(
            &mut state,
            CardId(201),
            PlayerId(0),
            "Thalia".to_string(),
            Zone::Hand,
        );
        let obj2 = state.objects.get_mut(&spell_id).unwrap();
        obj2.card_types.core_types.push(CoreType::Creature);
        obj2.card_types.supertypes.push(Supertype::Legendary);
        obj2.set_power(Some(2));
        obj2.set_toughness(Some(1));
        obj2.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
            engine::types::ability::AbilityKind::Spell,
            Effect::Draw {
                count: engine::types::ability::QuantityExpr::Fixed { value: 0 },
                target: engine::types::ability::TargetFilter::Controller,
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(201),
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert_eq!(
            score, 0.0,
            "Legend-rule exemption must zero the duplicate-legendary penalty, got {score}"
        );
    }

    #[test]
    fn pre_cast_penalises_pump_with_no_friendly_creatures() {
        let mut state = make_state();
        // Only opponent has a creature — AI has none.
        add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);

        // Put Giant Growth in AI's hand so source_object() finds it.
        let spell_id = create_object(
            &mut state,
            CardId(300),
            PlayerId(0),
            "Giant Growth".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&spell_id).unwrap();
        obj.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
            engine::types::ability::AbilityKind::Spell,
            Effect::Pump {
                power: PtValue::Fixed(3),
                toughness: PtValue::Fixed(3),
                target: TargetFilter::Typed(engine::types::ability::TypedFilter::new(
                    TypeFilter::Creature,
                )),
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(300),
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score < -5.0,
            "Casting pump with no friendly creatures should be heavily penalised, got {score}"
        );
    }

    #[test]
    fn pre_cast_penalises_bounce_with_only_friendly_targets() {
        let mut state = make_state();
        add_creature(&mut state, PlayerId(0), "Otter", 1, 1);

        let spell_id = create_object(
            &mut state,
            CardId(301),
            PlayerId(0),
            "Boomerang Basics".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&spell_id).unwrap();
        obj.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
            engine::types::ability::AbilityKind::Spell,
            Effect::Bounce {
                target: TargetFilter::Typed(
                    engine::types::ability::TypedFilter::new(TypeFilter::Permanent)
                        .with_type(TypeFilter::Non(Box::new(TypeFilter::Land))),
                ),
                destination: None,
                selection: BounceSelection::Targeted,
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(301),
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score < -5.0,
            "Casting bounce with only friendly targets should be heavily penalised, got {score}"
        );
    }

    #[test]
    fn pre_cast_allows_explicit_self_bounce_patterns() {
        let mut state = make_state();
        add_creature(&mut state, PlayerId(0), "Otter", 1, 1);

        let spell_id = create_object(
            &mut state,
            CardId(302),
            PlayerId(0),
            "Deputy of Acquittals".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&spell_id).unwrap();
        obj.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
            engine::types::ability::AbilityKind::Spell,
            Effect::Bounce {
                target: TargetFilter::Typed(
                    engine::types::ability::TypedFilter::new(TypeFilter::Creature)
                        .controller(engine::types::ability::ControllerRef::You),
                ),
                destination: None,
                selection: BounceSelection::Targeted,
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(302),
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score >= 0.0,
            "Explicit self-bounce patterns should not be treated as self-harm, got {score}"
        );
    }

    /// When the AI controls at least one creature, the pre-cast check should
    /// not penalise casting a pump spell.
    #[test]
    fn pre_cast_allows_pump_with_friendly_creatures() {
        let mut state = make_state();
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);

        let spell_id = create_object(
            &mut state,
            CardId(300),
            PlayerId(0),
            "Giant Growth".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&spell_id).unwrap();
        obj.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
            engine::types::ability::AbilityKind::Spell,
            Effect::Pump {
                power: PtValue::Fixed(3),
                toughness: PtValue::Fixed(3),
                target: TargetFilter::Typed(engine::types::ability::TypedFilter::new(
                    TypeFilter::Creature,
                )),
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(300),
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score >= 0.0,
            "Casting pump with own creatures should not be penalised, got {score}"
        );
    }

    /// Casting a creature-only destruction spell when only the AI's own
    /// creatures exist should be penalised (symmetric to the pump check).
    #[test]
    fn pre_cast_penalises_destroy_with_no_opponent_creatures() {
        let mut state = make_state();
        // Only AI has a creature — opponent has none.
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2);

        let spell_id = create_object(
            &mut state,
            CardId(400),
            PlayerId(0),
            "Murder".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&spell_id).unwrap();
        obj.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
            engine::types::ability::AbilityKind::Spell,
            Effect::Destroy {
                target: TargetFilter::Typed(engine::types::ability::TypedFilter::new(
                    TypeFilter::Creature,
                )),
                cant_regenerate: false,
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(400),
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score < -5.0,
            "Casting destroy with only own creatures should be penalised, got {score}"
        );
    }

    /// Burn spells with TargetFilter::Any can still target the opponent player,
    /// so they should NOT be penalised even when no opponent creatures exist.
    #[test]
    fn pre_cast_allows_burn_with_any_target_and_no_opponent_creatures() {
        let mut state = make_state();
        // Only AI has creatures — but burn can go face.
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2);

        let spell_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&spell_id).unwrap();
        obj.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
            engine::types::ability::AbilityKind::Spell,
            Effect::DealDamage {
                amount: engine::types::ability::QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(500),
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score >= 0.0,
            "Burn with Any target should not be penalised (can go face), got {score}"
        );
    }

    fn add_aura(state: &mut GameState, owner: PlayerId, name: &str) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.keywords
            .push(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
                TypeFilter::Creature,
            ))));
        // Rancor-style: enchanted creature gets +2/+0 and has trample
        obj.static_definitions.push(
            StaticDefinition::continuous()
                .affected(TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Creature)
                        .properties(vec![FilterProp::EnchantedBy]),
                ))
                .modifications(vec![
                    ContinuousModification::AddPower { value: 2 },
                    ContinuousModification::AddToughness { value: 0 },
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Trample,
                    },
                ]),
        );
        id
    }

    /// Regression: AI should enchant its own creatures with beneficial auras,
    /// not opponent creatures. Rancor (+2/+0 and trample) is beneficial.
    #[test]
    fn beneficial_aura_prefers_own_creature() {
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let aura_id = add_aura(&mut state, PlayerId(0), "Rancor");
        let config = AiConfig::default();

        let score_own = score_aura_target(&mut state, &config, aura_id, own_id, opp_id, own_id);
        let score_opp = score_aura_target(&mut state, &config, aura_id, own_id, opp_id, opp_id);

        assert!(
            score_own > score_opp,
            "Beneficial aura should prefer own creature: own={score_own}, opp={score_opp}"
        );
        assert!(score_own > 0.0, "Own creature score should be positive");
        assert!(
            score_opp <= 0.0,
            "Opponent creature score should not be positive"
        );

        let (decision, candidate) = make_aura_target_selection_ctx(
            &mut state,
            aura_id,
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(opp_id)),
        );
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        assert!(matches!(
            AntiSelfHarmPolicy.verdict(&ctx),
            PolicyVerdict::Reject { reason }
                if reason.kind == "anti_self_harm_beneficial_aura_opponent_target"
        ));
    }

    #[test]
    fn rewind_land_targets_use_untap_clause_polarity() {
        let mut state = make_state();
        let own_land = add_land(&mut state, PlayerId(0), "Island", true);
        let opp_land = add_land(&mut state, PlayerId(1), "Plains", true);
        let rewind_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Rewind".to_string(),
            Zone::Hand,
        );
        let mut rewind = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::StackSpell,
                source_rider: None,
                countered_spell_zone: None,
            },
            Vec::new(),
            rewind_id,
            PlayerId(0),
        );
        rewind.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::Typed(TypedFilter::new(TypeFilter::Land)),
                scope: EffectScope::Single,
                state: TapStateChange::Untap,
            },
            Vec::new(),
            rewind_id,
            PlayerId(0),
        )));
        let pending_cast = PendingCast::new(rewind_id, CardId(500), rewind, ManaCost::zero());
        let config = AiConfig::default();

        let score_own = score_rewind_land_target(&state, &config, &pending_cast, own_land);
        let score_opp = score_rewind_land_target(&state, &config, &pending_cast, opp_land);

        assert!(
            score_own > score_opp,
            "Rewind should prefer untapping own land: own={score_own}, opp={score_opp}"
        );
        assert!(
            score_opp < 0.0,
            "Untapping opponent land should be penalised, got {score_opp}"
        );
    }

    fn score_rewind_land_target(
        state: &GameState,
        config: &AiConfig,
        pending_cast: &PendingCast,
        target_id: ObjectId,
    ) -> f64 {
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::TargetSelection {
                player: PlayerId(0),
                pending_cast: Box::new(pending_cast.clone()),
                target_slots: vec![TargetSelectionSlot {
                    legal_targets: vec![TargetRef::Object(target_id)],
                    optional: true,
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
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        AntiSelfHarmPolicy.score(&ctx)
    }

    fn score_aura_target(
        state: &mut GameState,
        config: &AiConfig,
        aura_id: ObjectId,
        own_id: ObjectId,
        opp_id: ObjectId,
        target_id: ObjectId,
    ) -> f64 {
        let (decision, candidate) = make_aura_target_selection_ctx(
            state,
            aura_id,
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(target_id)),
        );
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        AntiSelfHarmPolicy.score(&ctx)
    }

    /// Pre-cast check: AI should not cast a beneficial aura when it has no creatures.
    #[test]
    fn pre_cast_penalises_beneficial_aura_with_no_friendly_creatures() {
        let mut state = make_state();
        add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let aura_id = add_aura(&mut state, PlayerId(0), "Rancor");
        let card_id = state.objects[&aura_id].card_id;
        let config = AiConfig::default();

        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: aura_id,
                card_id,
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score < -5.0,
            "Casting beneficial aura with no friendly creatures should be penalised, got {score}"
        );
    }

    /// The policy's score for an action `ai_player` may take at priority.
    fn priority_action_score(state: &GameState, ai_player: PlayerId, action: GameAction) -> f64 {
        let config = AiConfig::default();
        AntiSelfHarmPolicy.score(&PolicyContext {
            state,
            decision: &AiDecisionContext {
                waiting_for: WaitingFor::Priority { player: ai_player },
                candidates: Vec::new(),
            },
            candidate: &CandidateAction {
                action,
                metadata: ActionMetadata::for_actor(Some(ai_player), TacticalClass::Spell),
            },
            ai_player,
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        })
    }

    /// The cast score of an Aura in P0's hand, with a Forest on P1's board and
    /// whatever `opposing` adds there.
    fn aura_cast_score(
        name: &str,
        oracle: &str,
        enchant: TargetFilter,
        opposing: impl FnOnce(&mut engine::game::scenario::GameScenario),
    ) -> f64 {
        use engine::game::scenario::{GameScenario, P0, P1};
        let mut scenario = GameScenario::new();
        scenario.add_creature(P0, "Grizzly Bears", 2, 2);
        scenario.add_basic_land(P1, engine::types::mana::ManaColor::Green);
        opposing(&mut scenario);
        let aura = scenario
            .add_enchantment_to_hand_from_oracle(P0, name, oracle)
            .with_subtypes(vec!["Aura"])
            .with_keyword(Keyword::Enchant(enchant))
            .id();
        let runner = scenario.build();
        let state = runner.state();
        priority_action_score(
            state,
            P0,
            GameAction::CastSpell {
                object_id: aura,
                card_id: state.objects[&aura].card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
        )
    }

    /// The untap is aimed at the attacker, so the AI needs no creature it may target.
    #[test]
    fn maze_of_ith_is_not_priced_as_wasted_against_an_attacker() {
        use engine::game::combat::AttackTarget;
        use engine::game::scenario::{GameScenario, P0, P1};
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let attacker = scenario.add_creature(P0, "Colossal Dreadmaw", 6, 6).id();
        scenario.add_creature(P1, "Grizzly Bears", 2, 2);
        let maze = scenario
            .add_land_from_oracle(P1, "Maze of Ith", "{T}: Untap target attacking creature. Prevent all combat damage that would be dealt to and dealt by that creature this turn.")
            .id();
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
            .expect("the attack is legal");
        runner.act(GameAction::PassPriority).expect("P0 passes");
        assert_eq!(runner.state().phase, Phase::DeclareAttackers);
        let activate = GameAction::ActivateAbility {
            source_id: maze,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        };
        assert!(engine::ai_support::legal_actions(runner.state()).contains(&activate));
        assert_eq!(priority_action_score(runner.state(), P1, activate), 0.0);
    }

    /// The destroy mode is worth the card without a suspected creature.
    #[test]
    fn deadly_complication_is_not_priced_as_wasted_without_a_suspected_creature() {
        use engine::game::scenario::{GameScenario, P0, P1};
        use engine::types::mana::ManaColor;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for color in [ManaColor::Black, ManaColor::Black, ManaColor::Red] {
            scenario.add_basic_land(P0, color);
        }
        let own = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        scenario.add_creature(P1, "Colossal Dreadmaw", 6, 6);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Deadly Complication", false, "Choose one or both —\n• Destroy target creature.\n• Put a +1/+1 counter on target suspected creature you control. You may have it become no longer suspected.")
            .with_mana_cost(ManaCost::Cost {
                generic: 1,
                shards: vec![ManaCostShard::Black, ManaCostShard::Red],
            })
            .id();
        let runner = scenario.build();
        let state = runner.state();
        assert!(!state.objects[&own].is_suspected);
        let cast = GameAction::CastSpell {
            object_id: spell,
            card_id: state.objects[&spell].card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        };
        assert!(engine::ai_support::legal_actions(state).contains(&cast));
        assert_eq!(priority_action_score(state, P0, cast), 0.0);
    }

    #[test]
    fn a_control_aura_needs_an_opposing_host_of_any_type() {
        let annex = "Enchant land (Target a land as you cast this. This card enters attached to that land.)\nYou control enchanted land.";
        let steal_artifact = "Enchant artifact\nYou control enchanted artifact.";
        let of = |t| TargetFilter::Typed(TypedFilter::new(t));

        assert_eq!(
            aura_cast_score("Annex", annex, of(TypeFilter::Land), |_| {}),
            0.0,
            "the opposing Forest is worth taking"
        );
        assert!(
            aura_cast_score(
                "Steal Artifact",
                steal_artifact,
                of(TypeFilter::Artifact),
                |_| {}
            ) < -5.0,
            "no opposing artifact to take"
        );
    }

    #[test]
    fn a_removal_aura_still_needs_an_opposing_creature() {
        let text = "Enchant artifact, creature, or planeswalker\nEnchanted permanent can't attack or block, and its activated abilities can't be activated.";
        let enchant = || TargetFilter::Or {
            filters: [
                TypeFilter::Artifact,
                TypeFilter::Creature,
                TypeFilter::Planeswalker,
            ]
            .into_iter()
            .map(|t| TargetFilter::Typed(TypedFilter::new(t)))
            .collect(),
        };

        assert!(aura_cast_score("Planar Disruption", text, enchant(), |_| {}) < -5.0);
        assert_eq!(
            aura_cast_score("Planar Disruption", text, enchant(), |scenario| {
                scenario.add_creature(engine::game::scenario::P1, "Colossal Dreadmaw", 6, 6);
            }),
            0.0
        );
    }

    fn add_harmful_aura(state: &mut GameState, owner: PlayerId, name: &str) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.keywords
            .push(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
                TypeFilter::Creature,
            ))));
        // Pacifism-style: enchanted creature can't attack or block
        obj.static_definitions
            .push(StaticDefinition::new(StaticMode::CantAttack).affected(TargetFilter::SelfRef));
        id
    }

    fn add_unblockable_aura(state: &mut GameState, owner: PlayerId, name: &str) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Enchantment);
        obj.card_types.subtypes.push("Aura".to_string());
        obj.keywords
            .push(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
                TypeFilter::Creature,
            ))));
        // Aqueous Form-style: enchanted creature can't be blocked
        obj.static_definitions
            .push(
                StaticDefinition::new(StaticMode::CantBeBlocked).affected(TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Creature)
                        .properties(vec![FilterProp::EnchantedBy]),
                )),
            );
        id
    }

    /// Harmful auras (Pacifism) should target opponent creatures, not own.
    #[test]
    fn harmful_aura_prefers_opponent_creature() {
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let aura_id = add_harmful_aura(&mut state, PlayerId(0), "Pacifism");
        let config = AiConfig::default();

        let score_own = score_aura_target(&mut state, &config, aura_id, own_id, opp_id, own_id);
        let score_opp = score_aura_target(&mut state, &config, aura_id, own_id, opp_id, opp_id);

        assert!(
            score_opp > score_own,
            "Harmful aura should prefer opponent creature: own={score_own}, opp={score_opp}"
        );
    }

    /// Beneficial non-modification auras (Aqueous Form: "can't be blocked")
    /// should target own creatures.
    #[test]
    fn beneficial_cant_be_blocked_aura_prefers_own_creature() {
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let aura_id = add_unblockable_aura(&mut state, PlayerId(0), "Aqueous Form");
        let config = AiConfig::default();

        let score_own = score_aura_target(&mut state, &config, aura_id, own_id, opp_id, own_id);
        let score_opp = score_aura_target(&mut state, &config, aura_id, own_id, opp_id, opp_id);

        assert!(
            score_own > score_opp,
            "CantBeBlocked aura should prefer own creature: own={score_own}, opp={score_opp}"
        );
        assert!(score_own > 0.0, "Own creature score should be positive");
    }

    /// Pre-cast: harmful aura (Pacifism) with only own creatures should be penalised.
    #[test]
    fn pre_cast_penalises_harmful_aura_with_no_opponent_creatures() {
        let mut state = make_state();
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let aura_id = add_harmful_aura(&mut state, PlayerId(0), "Pacifism");
        let card_id = state.objects[&aura_id].card_id;
        let config = AiConfig::default();

        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: aura_id,
                card_id,
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score < -5.0,
            "Casting harmful aura with only own creatures should be penalised, got {score}"
        );
    }

    /// Regression: harmful Auras have no active effects, so pre-cast targetability
    /// must come from the Enchant filter rather than the empty effect list.
    #[test]
    fn pre_cast_allows_harmful_aura_with_legal_opponent_creature() {
        let mut state = make_state();
        add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let aura_id = add_harmful_aura(&mut state, PlayerId(0), "Pacifism");

        let score = pre_cast_score_for_spell(&state, aura_id);
        assert!(
            score > -5.0,
            "Casting harmful aura with a legal opponent target should not get the no-target \
             penalty, got {score}"
        );
    }

    /// Helper to create a target selection context for an aura (no active effects).
    fn make_aura_target_selection_ctx(
        state: &mut GameState,
        aura_id: ObjectId,
        legal_targets: Vec<TargetRef>,
        candidate_target: Option<TargetRef>,
    ) -> (AiDecisionContext, CandidateAction) {
        // Auras have no active abilities — use a GenericEffect placeholder since
        // the policy should fall through to static_definitions for polarity.
        let ability = ResolvedAbility::new(
            Effect::GenericEffect {
                static_abilities: Vec::new(),
                target: None,
                duration: None,
                end_cost: None,
            },
            Vec::new(),
            aura_id,
            PlayerId(0),
        );
        let card_id = state.objects[&aura_id].card_id;
        install_target_selection_ctx(
            state,
            ability,
            aura_id,
            card_id,
            legal_targets,
            candidate_target,
        )
    }

    /// Fix 1: Pumping during opponent's combat when the only way to pay is by tapping
    /// a creature mana source (e.g., Llanowar Elves paying for Giant Growth) should be
    /// penalized — the tapped creature can't block, wasting the pump.
    #[test]
    fn pre_cast_penalizes_pump_when_creature_mana_source_must_tap() {
        use engine::types::ability::{AbilityCost, AbilityKind, ManaContribution, ManaProduction};
        use engine::types::mana::ManaColor;

        let mut state = make_state();
        state.active_player = PlayerId(1); // opponent's turn
        state.phase = Phase::DeclareAttackers;

        // AI has a creature mana source (Llanowar Elves) — no untapped lands.
        let dork_id = add_creature(&mut state, PlayerId(0), "Llanowar Elves", 1, 1);
        let dork_obj = state.objects.get_mut(&dork_id).unwrap();
        // Played on a previous turn — no summoning sickness.
        dork_obj.entered_battlefield_turn = Some(0);
        let mut mana_ability = engine::types::ability::AbilityDefinition::new(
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
        );
        mana_ability.cost = Some(AbilityCost::Tap);
        Arc::make_mut(&mut dork_obj.abilities).push(mana_ability);

        // Also add an opponent creature so the "no opponent creatures" penalty doesn't fire
        add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);

        // Pump spell in hand
        let spell_id = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Giant Growth".to_string(),
            Zone::Hand,
        );
        let spell_obj = state.objects.get_mut(&spell_id).unwrap();
        spell_obj.card_types.core_types.push(CoreType::Instant);
        spell_obj.mana_cost = ManaCost::Cost {
            shards: vec![engine::types::mana::ManaCostShard::Green],
            generic: 0,
        };
        spell_obj.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Pump {
                power: PtValue::Fixed(3),
                toughness: PtValue::Fixed(3),
                target: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(500),
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score < -4.0,
            "Should penalize pump spell that must tap creature blocker, got {score}"
        );
    }

    /// Row 15 — the F-1 migration, driven through the production policy seam.
    ///
    /// CR 701.21: a **Gold** token's mana ability sacrifices its own source, so it
    /// is NOT a renewable tier-1 rock and cannot spare a creature dork from being
    /// tapped. The local `ability_cost_requires_sacrifice` this replaced matched
    /// only a `Composite` cost, while Gold's cost is a **bare** `Sacrifice` — so
    /// Gold fell to the `_ => false` arm and was counted as tier-1, defeating the
    /// filter's own stated intent.
    ///
    /// Discrimination: with one dork, no lands, and a 1-mana pump, `shortfall`
    /// is `1`. Counting Gold gives `creatures_at_risk = 1 - 1 = 0` and the
    /// penalty never fires; excluding it gives `1 - 0 = 1` and the penalty does
    /// fire. The `score < -4.0` assertion therefore flips exactly on this
    /// migration.
    ///
    /// The paired positive (a Signet-shaped rock, bare `{T}`) proves the
    /// discriminator is the self-sacrifice clause and not merely the presence of
    /// a nonland artifact.
    #[test]
    fn gold_token_is_not_a_tier1_rock_but_a_signet_is() {
        use engine::game::effects::token::predefined_token_abilities;
        use engine::types::ability::{AbilityCost, AbilityKind, ManaContribution, ManaProduction};
        use engine::types::mana::ManaColor;

        /// Builds the shared fixture: opponent's combat, one non-sick creature
        /// mana dork, no lands, a `{G}` pump in hand, plus `extra_abilities` on a
        /// single untapped nonland artifact.
        fn score_with_artifact(
            extra_abilities: Vec<engine::types::ability::AbilityDefinition>,
        ) -> f64 {
            let mut state = make_state();
            state.active_player = PlayerId(1);
            state.phase = Phase::DeclareAttackers;

            let dork_id = add_creature(&mut state, PlayerId(0), "Llanowar Elves", 1, 1);
            let dork_obj = state.objects.get_mut(&dork_id).unwrap();
            dork_obj.entered_battlefield_turn = Some(0);
            let mut mana_ability = engine::types::ability::AbilityDefinition::new(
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
            );
            mana_ability.cost = Some(AbilityCost::Tap);
            Arc::make_mut(&mut dork_obj.abilities).push(mana_ability);

            let artifact_id = create_object(
                &mut state,
                CardId(600),
                PlayerId(0),
                "Artifact".to_string(),
                Zone::Battlefield,
            );
            let artifact = state.objects.get_mut(&artifact_id).unwrap();
            artifact.card_types.core_types.push(CoreType::Artifact);
            Arc::make_mut(&mut artifact.abilities).extend(extra_abilities);

            add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);

            let spell_id = create_object(
                &mut state,
                CardId(500),
                PlayerId(0),
                "Giant Growth".to_string(),
                Zone::Hand,
            );
            let spell_obj = state.objects.get_mut(&spell_id).unwrap();
            spell_obj.card_types.core_types.push(CoreType::Instant);
            spell_obj.mana_cost = ManaCost::Cost {
                shards: vec![engine::types::mana::ManaCostShard::Green],
                generic: 0,
            };
            spell_obj.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Pump {
                    power: PtValue::Fixed(3),
                    toughness: PtValue::Fixed(3),
                    target: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
                },
            )]);

            let config = AiConfig::default();
            let decision = AiDecisionContext {
                waiting_for: WaitingFor::Priority {
                    player: PlayerId(0),
                },
                candidates: Vec::new(),
            };
            let candidate = CandidateAction {
                action: GameAction::CastSpell {
                    object_id: spell_id,
                    card_id: CardId(500),
                    targets: Vec::new(),
                    payment_mode: CastPaymentMode::Auto,
                },
                metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
            };
            let ctx = PolicyContext {
                state: &state,
                decision: &decision,
                candidate: &candidate,
                ai_player: PlayerId(0),
                config: &config,
                context: &crate::context::AiContext::empty(&config.weights),
                cast_facts: None,
                search_depth: crate::policies::context::SearchDepth::Root,
            };
            AntiSelfHarmPolicy.score(&ctx)
        }

        // Verbatim production Gold ability — a BARE `Sacrifice(SelfRef)`.
        let gold = predefined_token_abilities("Gold");
        assert_eq!(gold.len(), 1);
        assert!(
            matches!(gold[0].cost, Some(AbilityCost::Sacrifice(_))),
            "reach-guard: Gold's cost must be a BARE Sacrifice, not a Composite — \
             if this ever changes, this row stops discriminating"
        );

        // A Signet-shaped renewable rock: bare `{T}`, no sacrifice.
        let mut signet = engine::types::ability::AbilityDefinition::new(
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
        );
        signet.cost = Some(AbilityCost::Tap);

        assert!(
            score_with_artifact(gold) < -4.0,
            "Gold self-sacrifices, so it cannot spare the dork — the penalty must fire"
        );
        assert!(
            score_with_artifact(vec![signet]) > -4.0,
            "a renewable Signet-shaped rock IS tier-1 and does spare the dork"
        );
    }

    /// Fix 1 counterpart: if there are enough lands to pay, no penalty should apply.
    #[test]
    fn pre_cast_no_penalty_when_lands_cover_pump_cost() {
        use engine::types::ability::{AbilityCost, AbilityKind, ManaContribution, ManaProduction};
        use engine::types::mana::ManaColor;

        let mut state = make_state();
        state.active_player = PlayerId(1); // opponent's turn
        state.phase = Phase::DeclareAttackers;

        // AI has a creature mana source AND an untapped land.
        let dork_id = add_creature(&mut state, PlayerId(0), "Llanowar Elves", 1, 1);
        let dork_obj = state.objects.get_mut(&dork_id).unwrap();
        dork_obj.entered_battlefield_turn = Some(0);
        let mut mana_ability = engine::types::ability::AbilityDefinition::new(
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
        );
        mana_ability.cost = Some(AbilityCost::Tap);
        Arc::make_mut(&mut dork_obj.abilities).push(mana_ability);

        // Add an untapped land (enough to pay for Giant Growth)
        let land_id = create_object(
            &mut state,
            CardId(501),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        let land_obj = state.objects.get_mut(&land_id).unwrap();
        land_obj.card_types.core_types.push(CoreType::Land);

        add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);

        // Pump spell in hand
        let spell_id = create_object(
            &mut state,
            CardId(502),
            PlayerId(0),
            "Giant Growth".to_string(),
            Zone::Hand,
        );
        let spell_obj = state.objects.get_mut(&spell_id).unwrap();
        spell_obj.card_types.core_types.push(CoreType::Instant);
        spell_obj.mana_cost = ManaCost::Cost {
            shards: vec![engine::types::mana::ManaCostShard::Green],
            generic: 0,
        };
        spell_obj.abilities = Arc::new(vec![engine::types::ability::AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Pump {
                power: PtValue::Fixed(3),
                toughness: PtValue::Fixed(3),
                target: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(502),
                targets: Vec::new(),

                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score >= -1.0,
            "Should not penalize when lands can cover cost, got {score}"
        );
    }

    /// Fix 3 counterpart: pumping a tapped creature that IS an attacker is fine.
    #[test]
    fn allows_pump_on_tapped_attacker_during_combat() {
        use engine::game::combat::{AttackerInfo, CombatState};

        let mut state = make_state();
        state.phase = Phase::DeclareBlockers;

        let attacker_id = add_creature(&mut state, PlayerId(0), "Attacker", 3, 3);
        let attacker = state.objects.get_mut(&attacker_id).unwrap();
        attacker.tapped = true;

        // Set up combat with this creature as an attacker
        let mut combat = CombatState::default();
        combat.attackers.push(AttackerInfo {
            object_id: attacker_id,
            defending_player: PlayerId(1),
            attack_target: engine::game::combat::AttackTarget::Player(PlayerId(1)),
            blocked: false,
            band_id: None,
        });
        state.combat = Some(combat);

        let config = AiConfig::default();
        let effect = Effect::Pump {
            power: PtValue::Fixed(3),
            toughness: PtValue::Fixed(3),
            target: TargetFilter::Any,
        };
        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![TargetRef::Object(attacker_id)],
            Some(TargetRef::Object(attacker_id)),
        );
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let score = AntiSelfHarmPolicy.score(&ctx);
        // The score should be positive (pump on own attacker) or at worst mildly negative
        // from other policies, but NOT the -6.0 tapped-creature penalty
        assert!(
            score > -4.0,
            "Should not heavily penalize pump on tapped attacker in combat, got {score}"
        );
    }

    #[test]
    fn trigger_target_prefers_creature_over_token() {
        let mut state = make_state();
        let creature = add_creature(&mut state, PlayerId(1), "Menace Bear", 2, 2);
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .keywords
            .push(Keyword::Menace);

        // Create a Map token (artifact, non-creature)
        let token_card_id = CardId(state.next_object_id);
        let token = create_object(
            &mut state,
            token_card_id,
            PlayerId(1),
            "Map".to_string(),
            Zone::Battlefield,
        );
        let token_obj = state.objects.get_mut(&token).unwrap();
        token_obj
            .card_types
            .core_types
            .push(engine::types::card_type::CoreType::Artifact);
        token_obj.is_token = true;

        // Set up pending trigger with exile effect (like Seam Rip)
        state.pending_trigger = Some(Box::new(engine::game::triggers::PendingTrigger {
            source_id: ObjectId(200),
            controller: PlayerId(0),
            condition: None,
            ability: Box::new(ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: engine::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Exile,
                    target: TargetFilter::Any,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: engine::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                Vec::new(),
                ObjectId(200),
                PlayerId(0),
            )),
            timestamp: 1,
            target_constraints: Vec::new(),
            distribute: None,
            trigger_event: None,
            modal: None,
            mode_abilities: vec![],
            description: None,
            may_trigger_origin: None,
            subject_match_count: None,
            damage_total: None,
            die_result: None,
            provenance: None,
        }));

        let config = AiConfig::default();
        let legal_targets = vec![TargetRef::Object(creature), TargetRef::Object(token)];
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::TriggerTargetSelection {
                player: PlayerId(0),
                trigger_controller: None,
                trigger_event: None,
                trigger_events: Vec::new(),
                target_slots: vec![TargetSelectionSlot {
                    legal_targets: legal_targets.clone(),
                    optional: false,
                    chooser: None,
                    effect_kind: EffectKind::NoOp,
                    effect_detail: TargetEffectDetail::None,
                }],
                mode_labels: Vec::new(),
                target_constraints: Vec::new(),
                selection: Default::default(),
                source_id: Some(ObjectId(200)),
                description: None,
            },
            candidates: Vec::new(),
        };

        // Score targeting the creature
        let creature_candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Object(creature)),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let creature_ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &creature_candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let creature_score = AntiSelfHarmPolicy.score(&creature_ctx);

        // Score targeting the token
        let token_candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Object(token)),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let token_ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &token_candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let token_score = AntiSelfHarmPolicy.score(&token_ctx);

        assert!(
            creature_score > token_score,
            "Should prefer exiling creature ({creature_score}) over token ({token_score})"
        );
        // Creature should score significantly higher (at least 2.0 gap)
        assert!(
            creature_score - token_score > 2.0,
            "Gap should be significant: creature={creature_score}, token={token_score}, gap={}",
            creature_score - token_score
        );
    }

    fn recruiter_target_selection_state(
        mut state: GameState,
        primary_target_controller: PlayerId,
        extra_target_controller: Option<PlayerId>,
        include_untap: bool,
        rider: Option<AbilityDefinition>,
        expected_target_slots: usize,
        configure_root: impl FnOnce(&mut AbilityDefinition),
    ) -> (GameState, ObjectId, ObjectId, Option<ObjectId>) {
        state.phase = Phase::Untap;
        let source = add_creature(&mut state, PlayerId(0), "Coercive Recruiter", 4, 4);
        let opponent = add_creature(&mut state, primary_target_controller, "Opponent Bear", 5, 5);
        let extra_target = extra_target_controller
            .map(|controller| add_creature(&mut state, controller, "Additional target", 3, 3));
        state.objects.get_mut(&source).unwrap().tapped = true;
        state.objects.get_mut(&opponent).unwrap().tapped = true;
        if let Some(extra_target) = extra_target {
            state.objects.get_mut(&extra_target).unwrap().tapped = true;
        }

        let creature = TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature));
        let mut recruiter = AbilityDefinition::new(
            AbilityKind::Database,
            Effect::GainControl { target: creature },
        );
        recruiter.duration = Some(Duration::UntilEndOfTurn);

        if include_untap {
            let mut untap = AbilityDefinition::new(
                AbilityKind::Database,
                Effect::SetTapState {
                    target: TargetFilter::ParentTarget,
                    scope: EffectScope::Single,
                    state: TapStateChange::Untap,
                },
            );
            untap.sub_link = SubAbilityLink::SequentialSibling;

            if let Some(mut rider) = rider {
                rider.sub_link = SubAbilityLink::SequentialSibling;
                untap.sub_ability = Some(Box::new(rider));
            }
            recruiter.sub_ability = Some(Box::new(untap));
        } else {
            assert!(rider.is_none(), "a root-only fixture has no rider");
        }
        configure_root(&mut recruiter);

        let trigger = TriggerDefinition::new(TriggerMode::Phase)
            .execute(recruiter)
            .phase(Phase::Upkeep)
            .constraint(TriggerConstraint::OnlyDuringYourTurn)
            .trigger_zones(vec![Zone::Battlefield]);
        let source_object = state.objects.get_mut(&source).unwrap();
        source_object.trigger_definitions.push(trigger.clone());
        Arc::make_mut(&mut source_object.base_trigger_definitions).push(trigger);
        source_object.materialize_base_trigger_definitions();
        let mut events = Vec::new();
        engine::game::turns::auto_advance(&mut state, &mut events);

        let WaitingFor::TriggerTargetSelection {
            target_slots,
            selection,
            ..
        } = &state.waiting_for
        else {
            panic!(
                "the engine must surface the Recruiter target prompt, got {:?}; phase={:?}; stack={}; trigger_defs={}; events={events:?}",
                state.waiting_for,
                state.phase,
                state.stack.len(),
                state.objects[&source].trigger_definitions.len(),
            );
        };
        assert_eq!(target_slots.len(), expected_target_slots);
        assert_eq!(selection.current_slot, 0);
        assert_eq!(target_slots[0].effect_kind, EffectKind::GainControl);

        let contract = AiDecisionContract::issue(&state, PlayerId(0));
        let friendly_action = GameAction::ChooseTarget {
            target: Some(TargetRef::Object(source)),
        };
        let opponent_action = GameAction::ChooseTarget {
            target: Some(TargetRef::Object(opponent)),
        };
        assert!(contract.contains_action(&state, &friendly_action));
        assert!(contract.contains_action(&state, &opponent_action));
        if let Some(extra_target) = extra_target {
            assert!(contract.contains_action(
                &state,
                &GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(extra_target)),
                },
            ));
        }

        (state, source, opponent, extra_target)
    }

    fn anti_self_harm_registry_verdict_for_target(
        state: &GameState,
        target: ObjectId,
    ) -> (bool, PolicyVerdict) {
        let config = AiConfig::default();
        let target_action = GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        };
        let decision =
            engine::ai_support::build_decision_context_for_semantic_owner(state, PlayerId(0));
        let candidate = decision
            .candidates
            .iter()
            .find(|candidate| candidate.action == target_action)
            .expect("the engine decision context carries the target action");
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let beneficial = is_spell_beneficial(&ctx);
        let verdict = PolicyRegistry::default()
            .verdicts(&ctx)
            .into_iter()
            .find_map(|(id, verdict)| (id == PolicyId::AntiSelfHarm).then_some(verdict))
            .expect("the registry reaches AntiSelfHarm for the target decision");
        (beneficial, verdict)
    }

    fn recruiter_haste_subtype_rider() -> AbilityDefinition {
        let mut rider = AbilityDefinition::new(
            AbilityKind::Database,
            Effect::GenericEffect {
                static_abilities: vec![StaticDefinition::continuous()
                    .affected(TargetFilter::ParentTarget)
                    .modifications(vec![
                        ContinuousModification::AddKeyword {
                            keyword: Keyword::Haste,
                        },
                        ContinuousModification::AddSubtype {
                            subtype: "Pirate".to_string(),
                        },
                    ])],
                duration: Some(Duration::UntilEndOfTurn),
                target: None,
                end_cost: None,
            },
        );
        rider.duration = Some(Duration::UntilEndOfTurn);
        rider
    }

    #[test]
    fn coercive_recruiter_public_chooser_exposes_pre_control_beneficiary_scoring() {
        let (state, source, opponent, _) = recruiter_target_selection_state(
            make_state(),
            PlayerId(1),
            None,
            true,
            Some(recruiter_haste_subtype_rider()),
            1,
            |_| {},
        );
        let friendly_action = GameAction::ChooseTarget {
            target: Some(TargetRef::Object(source)),
        };
        let opponent_action = GameAction::ChooseTarget {
            target: Some(TargetRef::Object(opponent)),
        };

        // The phase wrapper is only the engine-authoritative way to build the
        // trigger's push-first target prompt. It is a normalized scoring witness,
        // not a replay of the report's PreCombatMain board.
        let mut config = create_config(AiDifficulty::VeryEasy, Platform::Native);
        config.temperature = 0.01;
        let (beneficial, anti_self_harm) =
            anti_self_harm_registry_verdict_for_target(&state, opponent);
        assert!(beneficial);
        assert!(matches!(
            anti_self_harm,
            PolicyVerdict::Score { delta, .. } if delta > 0.0
        ));
        let session = AiSession::arc_from_game(&state);
        let mut rng = SmallRng::seed_from_u64(42);
        let selection = choose_action_with_session_diagnostic(
            &state,
            &config,
            &mut rng,
            &session,
            &AiDecisionContract::issue(&state, PlayerId(0)),
        );
        let receipt = selection
            .receipt
            .expect("the public chooser must retain its ranked target receipt");
        let friendly_candidate = receipt
            .candidates
            .iter()
            .find(|candidate| candidate.action == friendly_action)
            .expect("the engine issued the friendly Recruiter target");
        let opponent_candidate = receipt
            .candidates
            .iter()
            .find(|candidate| candidate.action == opponent_action)
            .expect("the engine issued the opponent Recruiter target");

        assert!(
            opponent_candidate.is_top_ranked,
            "the Recruiter chain must value its opponent target for the AI after control changes: friendly={friendly_candidate:?}, opponent={opponent_candidate:?}"
        );
        assert_eq!(selection.action, Some(opponent_action));
    }

    #[test]
    fn gain_control_with_an_empty_static_rider_takes_the_opposing_creature() {
        let empty_rider = AbilityDefinition::new(
            AbilityKind::Database,
            Effect::GenericEffect {
                static_abilities: Vec::new(),
                duration: Some(Duration::UntilEndOfTurn),
                target: None,
                end_cost: None,
            },
        );
        let (state, _, opponent, _) = recruiter_target_selection_state(
            make_state(),
            PlayerId(1),
            None,
            true,
            Some(empty_rider),
            1,
            |_| {},
        );

        let (beneficial, anti_self_harm) =
            anti_self_harm_registry_verdict_for_target(&state, opponent);
        assert!(
            beneficial,
            "the supported Untap prefix establishes polarity"
        );
        assert!(matches!(
            anti_self_harm,
            PolicyVerdict::Score { delta, .. } if delta > 0.0
        ));
    }

    #[test]
    fn gain_control_with_empty_static_modifications_takes_the_opposing_creature() {
        let empty_modifications = AbilityDefinition::new(
            AbilityKind::Database,
            Effect::GenericEffect {
                static_abilities: vec![
                    StaticDefinition::continuous().affected(TargetFilter::ParentTarget)
                ],
                duration: Some(Duration::UntilEndOfTurn),
                target: None,
                end_cost: None,
            },
        );
        let (state, _, opponent, _) = recruiter_target_selection_state(
            make_state(),
            PlayerId(1),
            None,
            true,
            Some(empty_modifications),
            1,
            |_| {},
        );

        let (beneficial, anti_self_harm) =
            anti_self_harm_registry_verdict_for_target(&state, opponent);
        assert!(
            beneficial,
            "the supported Untap prefix establishes polarity"
        );
        assert!(matches!(
            anti_self_harm,
            PolicyVerdict::Score { delta, .. } if delta > 0.0
        ));
    }

    #[test]
    fn gain_control_chooser_without_recipient_keeps_existing_opponent_score() {
        let (mut state, _, opponent, _) = recruiter_target_selection_state(
            make_state(),
            PlayerId(1),
            None,
            true,
            Some(recruiter_haste_subtype_rider()),
            1,
            |_| {},
        );
        state
            .pending_trigger
            .as_mut()
            .expect("the engine target prompt retains its pending trigger")
            .ability
            .original_controller = Some(PlayerId(1));

        let (beneficial, anti_self_harm) =
            anti_self_harm_registry_verdict_for_target(&state, opponent);
        assert!(
            beneficial,
            "the slot polarity is independent of the recipient"
        );
        assert!(matches!(
            anti_self_harm,
            PolicyVerdict::Score { delta, .. } if delta < 0.0
        ));
    }

    #[test]
    fn gain_control_with_a_second_target_slot_takes_the_opposing_creature() {
        let mut rider = recruiter_haste_subtype_rider();
        let mut second_target = AbilityDefinition::new(
            AbilityKind::Database,
            Effect::GainControl {
                target: TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)),
            },
        );
        second_target.sub_link = SubAbilityLink::SequentialSibling;
        rider.sub_ability = Some(Box::new(second_target));
        let (state, _, opponent, _) = recruiter_target_selection_state(
            make_state(),
            PlayerId(1),
            None,
            true,
            Some(rider),
            2,
            |_| {},
        );

        let (beneficial, anti_self_harm) =
            anti_self_harm_registry_verdict_for_target(&state, opponent);
        assert!(beneficial);
        assert!(matches!(
            anti_self_harm,
            PolicyVerdict::Score { delta, .. } if delta > 0.0
        ));
    }

    #[test]
    fn gain_control_alternate_branch_keeps_existing_opponent_score() {
        let (state, _, opponent, _) = recruiter_target_selection_state(
            make_state(),
            PlayerId(1),
            None,
            true,
            Some(recruiter_haste_subtype_rider()),
            1,
            |root| {
                root.else_ability = Some(Box::new(AbilityDefinition::new(
                    AbilityKind::Database,
                    Effect::NoOp,
                )));
            },
        );

        let (beneficial, anti_self_harm) =
            anti_self_harm_registry_verdict_for_target(&state, opponent);
        assert!(beneficial);
        assert!(matches!(
            anti_self_harm,
            PolicyVerdict::Score { delta, .. } if delta < 0.0
        ));
    }

    #[test]
    fn root_only_gain_control_keeps_existing_opponent_score() {
        let (state, _, opponent, _) = recruiter_target_selection_state(
            make_state(),
            PlayerId(1),
            None,
            false,
            None,
            1,
            |_| {},
        );

        let (beneficial, anti_self_harm) =
            anti_self_harm_registry_verdict_for_target(&state, opponent);
        assert!(
            !beneficial,
            "bare GainControl must retain its existing non-beneficial polarity"
        );
        assert!(matches!(
            anti_self_harm,
            PolicyVerdict::Score { delta, .. } if delta > 0.0
        ));
    }

    #[test]
    fn gain_control_team_target_only_corrects_actual_opponent() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.turn_number = 2;
        let (state, _, opponent, teammate) = recruiter_target_selection_state(
            state,
            PlayerId(2),
            Some(PlayerId(1)),
            true,
            Some(recruiter_haste_subtype_rider()),
            1,
            |_| {},
        );
        let teammate = teammate.expect("the engine issued the teammate target");
        assert!(engine::game::players::is_opponent(
            &state,
            PlayerId(0),
            PlayerId(2)
        ));
        assert!(!engine::game::players::is_opponent(
            &state,
            PlayerId(0),
            PlayerId(1)
        ));

        let (opponent_beneficial, opponent_verdict) =
            anti_self_harm_registry_verdict_for_target(&state, opponent);
        let (teammate_beneficial, teammate_verdict) =
            anti_self_harm_registry_verdict_for_target(&state, teammate);
        assert!(opponent_beneficial && teammate_beneficial);
        assert!(matches!(
            opponent_verdict,
            PolicyVerdict::Score { delta, .. } if delta > 0.0
        ));
        assert!(matches!(
            teammate_verdict,
            PolicyVerdict::Score { delta, .. } if delta < 0.0
        ));
    }

    #[test]
    fn gain_control_currently_ai_controlled_stolen_target_keeps_existing_score() {
        let (mut state, _, stolen, _) = recruiter_target_selection_state(
            make_state(),
            PlayerId(1),
            None,
            true,
            Some(recruiter_haste_subtype_rider()),
            1,
            |_| {},
        );
        let stolen_object = state.objects.get_mut(&stolen).unwrap();
        stolen_object.base_controller = Some(PlayerId(1));
        stolen_object.controller = PlayerId(0);
        assert_eq!(stolen_object.owner, PlayerId(1));
        assert_eq!(stolen_object.base_controller, Some(PlayerId(1)));
        assert_eq!(stolen_object.controller, PlayerId(0));

        let (beneficial, anti_self_harm) =
            anti_self_harm_registry_verdict_for_target(&state, stolen);
        assert!(beneficial);
        assert!(matches!(
            anti_self_harm,
            PolicyVerdict::Score { delta, .. } if delta > 0.0
        ));
    }

    #[test]
    fn gain_control_with_a_nonsequential_rider_takes_the_opposing_creature() {
        let (state, _, opponent, _) = recruiter_target_selection_state(
            make_state(),
            PlayerId(1),
            None,
            true,
            Some(recruiter_haste_subtype_rider()),
            1,
            |root| {
                root.sub_ability
                    .as_mut()
                    .expect("fixture has the ParentTarget rider")
                    .sub_link = SubAbilityLink::ContinuationStep;
            },
        );

        let (beneficial, anti_self_harm) =
            anti_self_harm_registry_verdict_for_target(&state, opponent);
        assert!(beneficial, "the ParentTarget Untap establishes polarity");
        assert!(matches!(
            anti_self_harm,
            PolicyVerdict::Score { delta, .. } if delta > 0.0
        ));
    }

    #[test]
    fn gain_control_with_a_conditional_root_takes_the_opposing_creature() {
        let (state, _, opponent, _) = recruiter_target_selection_state(
            make_state(),
            PlayerId(1),
            None,
            true,
            Some(recruiter_haste_subtype_rider()),
            1,
            |root| root.condition = Some(AbilityCondition::IsYourTurn),
        );

        let (beneficial, anti_self_harm) =
            anti_self_harm_registry_verdict_for_target(&state, opponent);
        assert!(beneficial);
        assert!(matches!(
            anti_self_harm,
            PolicyVerdict::Score { delta, .. } if delta > 0.0
        ));
    }

    #[test]
    fn noncreature_ward_target_scores_lower_than_unwarded_equivalent() {
        let mut state = make_state();

        // Two identical artifacts (non-creature): one bare, one with a small, payable,
        // nonlethal poison-counter Ward. Both owned by the opponent (PlayerId(1)) so removal
        // targeting them is non-beneficial from the AI's (PlayerId(0)) perspective.
        let bare_card_id = CardId(state.next_object_id);
        let bare_artifact = create_object(
            &mut state,
            bare_card_id,
            PlayerId(1),
            "Prophetic Prism".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bare_artifact)
            .unwrap()
            .card_types
            .core_types
            .push(engine::types::card_type::CoreType::Artifact);

        let warded_card_id = CardId(state.next_object_id);
        let warded_artifact = create_object(
            &mut state,
            warded_card_id,
            PlayerId(1),
            "Warded Relic".to_string(),
            Zone::Battlefield,
        );
        let warded_obj = state.objects.get_mut(&warded_artifact).unwrap();
        warded_obj
            .card_types
            .core_types
            .push(engine::types::card_type::CoreType::Artifact);
        warded_obj
            .keywords
            .push(Keyword::Ward(WardCost::GetPlayerCounters {
                counter_kind: engine::types::player::PlayerCounterKind::Poison,
                count: 2,
            }));

        // Set up pending trigger with a removal (exile) effect, matching
        // `trigger_target_prefers_creature_over_token` above.
        state.pending_trigger = Some(Box::new(engine::game::triggers::PendingTrigger {
            source_id: ObjectId(200),
            controller: PlayerId(0),
            condition: None,
            ability: Box::new(ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: engine::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Exile,
                    target: TargetFilter::Any,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: engine::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                Vec::new(),
                ObjectId(200),
                PlayerId(0),
            )),
            timestamp: 1,
            target_constraints: Vec::new(),
            distribute: None,
            trigger_event: None,
            modal: None,
            mode_abilities: vec![],
            description: None,
            may_trigger_origin: None,
            subject_match_count: None,
            damage_total: None,
            die_result: None,
            provenance: None,
        }));

        let config = AiConfig::default();
        let legal_targets = vec![
            TargetRef::Object(bare_artifact),
            TargetRef::Object(warded_artifact),
        ];
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::TriggerTargetSelection {
                player: PlayerId(0),
                trigger_controller: None,
                trigger_event: None,
                trigger_events: Vec::new(),
                target_slots: vec![TargetSelectionSlot {
                    legal_targets: legal_targets.clone(),
                    optional: false,
                    chooser: None,
                    effect_kind: EffectKind::NoOp,
                    effect_detail: TargetEffectDetail::None,
                }],
                mode_labels: Vec::new(),
                target_constraints: Vec::new(),
                selection: Default::default(),
                source_id: Some(ObjectId(200)),
                description: None,
            },
            candidates: Vec::new(),
        };

        // Score targeting the bare artifact
        let bare_candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bare_artifact)),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let bare_ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &bare_candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let bare_score = AntiSelfHarmPolicy.score(&bare_ctx);

        // Score targeting the warded artifact
        let warded_candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Object(warded_artifact)),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let warded_ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &warded_candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let warded_score = AntiSelfHarmPolicy.score(&warded_ctx);

        assert!(
            bare_score > warded_score,
            "Should prefer targeting the unwarded artifact ({bare_score}) over the poison-Ward artifact ({warded_score})"
        );
    }

    /// P0 casts a real Murder with Gev, Scaled Scorch ("Ward—Pay 2 life.") and
    /// Grizzly Bears on the battlefield; returns `AntiSelfHarmPolicy`'s score
    /// for targeting Gev as printed and with its ward stripped.
    fn murder_gev_scores(
        format: Option<FormatConfig>,
        gev_controller: PlayerId,
        bears_controller: PlayerId,
    ) -> (f64, f64) {
        let db = crate::test_support::shared_integration_card_db();
        let mut scenario = match format {
            Some(format) => GameScenario::new_with_format(format, 4, 7),
            None => GameScenario::new(),
        };
        scenario.at_phase(Phase::PreCombatMain);
        let gev =
            scenario.add_real_card(gev_controller, "Gev, Scaled Scorch", Zone::Battlefield, db);
        scenario.add_real_card(bears_controller, "Grizzly Bears", Zone::Battlefield, db);
        let murder = scenario.add_real_card(PlayerId(0), "Murder", Zone::Hand, db);
        let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
        scenario.with_mana_pool(
            PlayerId(0),
            vec![
                mana(ManaType::Black),
                mana(ManaType::Black),
                mana(ManaType::Colorless),
            ],
        );
        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = PlayerId(0);
            state.priority_player = PlayerId(0);
            state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };
        }
        let card_id = runner.state().objects[&murder].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: murder,
                card_id,
                targets: vec![],
                payment_mode: Default::default(),
            })
            .unwrap();
        let warded = runner.state().clone();
        assert!(matches!(
            warded.waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        let mut stripped = warded.clone();
        let stripped_gev = stripped.objects.get_mut(&gev).unwrap();
        let ward_count = stripped_gev.keywords.len();
        stripped_gev
            .keywords
            .retain(|keyword| !matches!(keyword, Keyword::Ward(_)));
        assert_eq!(stripped_gev.keywords.len() + 1, ward_count);

        let config = AiConfig::default();
        let candidate = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Object(gev)),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let score = |state: &GameState| {
            let decision = AiDecisionContext {
                waiting_for: state.waiting_for.clone(),
                candidates: engine::ai_support::candidate_actions(state),
            };
            let ctx = PolicyContext {
                state,
                decision: &decision,
                candidate: &candidate,
                ai_player: PlayerId(0),
                config: &config,
                context: &crate::context::AiContext::empty(&config.weights),
                cast_facts: None,
                search_depth: crate::policies::context::SearchDepth::Root,
            };
            assert!(!is_spell_beneficial(&ctx));
            AntiSelfHarmPolicy.score(&ctx)
        };
        (score(&warded), score(&stripped))
    }

    /// CR 702.21a: the AI's own spell never triggers its own ward, so the ward
    /// adds no penalty to targeting its own creature.
    #[test]
    fn own_ward_adds_no_target_penalty() {
        let (warded, stripped) = murder_gev_scores(None, PlayerId(0), PlayerId(0));
        assert_eq!(warded, stripped);
    }

    /// CR 702.21a + CR 102.3: a 2HG teammate's ward does not trigger for the
    /// AI's spell, so it adds no penalty.
    #[test]
    fn teammate_ward_adds_no_target_penalty() {
        let (warded, stripped) = murder_gev_scores(
            Some(FormatConfig::two_headed_giant()),
            PlayerId(1),
            PlayerId(2),
        );
        assert_eq!(warded, stripped);
    }

    /// CR 702.21a: an opponent's payable ward is still priced.
    #[test]
    fn opponent_ward_still_adds_target_penalty() {
        let (warded, stripped) = murder_gev_scores(None, PlayerId(1), PlayerId(1));
        assert!(warded < stripped, "{warded} vs {stripped}");
    }

    #[test]
    fn trigger_target_effects_are_extracted() {
        let mut state = make_state();
        state.pending_trigger = Some(Box::new(engine::game::triggers::PendingTrigger {
            source_id: ObjectId(200),
            controller: PlayerId(0),
            condition: None,
            ability: Box::new(ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: engine::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Exile,
                    target: TargetFilter::Any,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: engine::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                Vec::new(),
                ObjectId(200),
                PlayerId(0),
            )),
            timestamp: 1,
            target_constraints: Vec::new(),
            distribute: None,
            trigger_event: None,
            modal: None,
            mode_abilities: vec![],
            description: None,
            may_trigger_origin: None,
            subject_match_count: None,
            damage_total: None,
            die_result: None,
            provenance: None,
        }));

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::TriggerTargetSelection {
                player: PlayerId(0),
                trigger_controller: None,
                trigger_event: None,
                trigger_events: Vec::new(),
                target_slots: vec![],
                mode_labels: Vec::new(),
                target_constraints: Vec::new(),
                selection: Default::default(),
                source_id: Some(ObjectId(200)),
                description: None,
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::ChooseTarget { target: None },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let effects = ctx.effects();
        assert_eq!(
            effects.len(),
            1,
            "Should extract effects from pending trigger"
        );
        assert!(
            matches!(
                effects[0],
                Effect::ChangeZone {
                    destination: Zone::Exile,
                    ..
                }
            ),
            "Should see ChangeZone Exile effect"
        );
    }

    #[test]
    fn sacrifice_self_ability_penalizes_targeting_source() {
        // Mogg Fanatic pattern: "Sacrifice ~: ~ deals 1 damage to any target."
        // The AI must not target the source creature — it will be sacrificed as cost.
        let mut state = make_state();
        let fanatic_id = add_creature(&mut state, PlayerId(0), "Mogg Fanatic", 1, 1);
        let opp_creature = add_creature(&mut state, PlayerId(1), "Bear", 2, 2);
        let config = AiConfig::default();

        let effect = Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        };
        let ability = ResolvedAbility::new(effect, Vec::new(), fanatic_id, PlayerId(0));
        let mut pending_cast = PendingCast::new(fanatic_id, CardId(100), ability, ManaCost::zero());
        pending_cast.activation_cost = Some(AbilityCost::Composite {
            costs: vec![AbilityCost::Sacrifice(SacrificeCost::count(
                TargetFilter::SelfRef,
                1,
            ))],
        });

        let legal_targets = vec![
            TargetRef::Object(fanatic_id),
            TargetRef::Object(opp_creature),
            TargetRef::Player(PlayerId(1)),
        ];
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::TargetSelection {
                player: PlayerId(0),
                pending_cast: Box::new(pending_cast),
                target_slots: vec![TargetSelectionSlot {
                    legal_targets,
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

        // Score targeting the source (Mogg Fanatic itself)
        let candidate_self = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Object(fanatic_id)),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let ctx_self = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate_self,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let verdict_self = AntiSelfHarmPolicy.verdict(&ctx_self);

        // Score targeting opponent creature
        let candidate_opp = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Object(opp_creature)),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let ctx_opp = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate_opp,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_opp = AntiSelfHarmPolicy.score(&ctx_opp);

        // Score targeting opponent player
        let candidate_player = CandidateAction {
            action: GameAction::ChooseTarget {
                target: Some(TargetRef::Player(PlayerId(1))),
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Target),
        };
        let ctx_player = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate_player,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_player = AntiSelfHarmPolicy.score(&ctx_player);

        assert!(matches!(
            verdict_self,
            PolicyVerdict::Reject { reason }
                if reason.kind == "anti_self_harm_sacrificed_source_target"
        ));
        assert!(
            score_opp > 0.0,
            "Opponent creature should remain a viable target: opp={score_opp}"
        );
        assert!(
            score_player > 0.0,
            "Opponent player should remain a viable target: player={score_player}"
        );
    }

    /// Regression: Escape Tunnel's "target creature can't be blocked" is a GenericEffect
    /// with CantBeBlocked static. The AI must recognise this as beneficial and prefer
    /// its own creature, not grant unblockable to the opponent's creature.
    #[test]
    fn generic_effect_cant_be_blocked_prefers_own_creature() {
        let mut state = make_state();
        let own_id = add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        let config = AiConfig::default();

        let effect = Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::new(StaticMode::CantBeBlocked)
                .affected(TargetFilter::Typed(TypedFilter::creature()))],
            duration: Some(engine::types::ability::Duration::UntilEndOfTurn),
            target: Some(TargetFilter::Typed(TypedFilter::creature())),
            end_cost: None,
        };

        // Score targeting own creature
        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect.clone(),
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(own_id)),
        );
        let ctx_own = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_own = AntiSelfHarmPolicy.score(&ctx_own);

        // Score targeting opponent's creature
        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![TargetRef::Object(own_id), TargetRef::Object(opp_id)],
            Some(TargetRef::Object(opp_id)),
        );
        let ctx_opp = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_opp = AntiSelfHarmPolicy.score(&ctx_opp);

        assert!(
            score_own > score_opp,
            "GenericEffect CantBeBlocked should prefer own creature: own={score_own}, opp={score_opp}"
        );
        assert!(score_own > 0.0, "Own creature score should be positive");
        assert!(
            score_opp < 0.0,
            "Opponent creature score should be negative"
        );
    }

    /// Regression: AI burned an opponent's tapped creature pre-combat with non-lethal
    /// damage. Two compounding mistakes:
    /// 1. Tapped creature can't block — no combat lane to open
    /// 2. Non-lethal burn wastes the card entirely
    #[test]
    fn penalizes_non_lethal_burn_on_tapped_creature_pre_combat() {
        let mut state = make_state();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);

        add_creature(&mut state, PlayerId(0), "Attacker", 3, 3);
        let opp_id = add_creature(&mut state, PlayerId(1), "Defender", 4, 4);
        // Opponent's creature is tapped — can't block
        state.objects.get_mut(&opp_id).unwrap().tapped = true;
        let config = AiConfig::default();

        // 2 damage to a 4-toughness creature: non-lethal + tapped
        let effect = Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 2 },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        };

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect.clone(),
            vec![TargetRef::Object(opp_id), TargetRef::Player(PlayerId(1))],
            Some(TargetRef::Object(opp_id)),
        );
        let ctx_creature = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_creature = AntiSelfHarmPolicy.score(&ctx_creature);

        // Compare: burn to opponent's face
        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![TargetRef::Object(opp_id), TargetRef::Player(PlayerId(1))],
            Some(TargetRef::Player(PlayerId(1))),
        );
        let ctx_face = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score_face = AntiSelfHarmPolicy.score(&ctx_face);

        assert!(
            score_face > score_creature,
            "Going face should beat non-lethal burn on tapped creature: face={score_face}, creature={score_creature}"
        );
        assert!(
            score_creature < 0.0,
            "Non-lethal burn on tapped creature pre-combat should be negative, got {score_creature}"
        );
    }

    /// Lethal burn on a tapped creature should NOT be penalized — killing it
    /// removes a future threat that untaps next turn.
    #[test]
    fn lethal_burn_on_tapped_creature_not_penalized() {
        let mut state = make_state();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);

        let opp_id = add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);
        state.objects.get_mut(&opp_id).unwrap().tapped = true;
        let config = AiConfig::default();

        // 3 damage to a 2-toughness creature: lethal + tapped
        let effect = Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 3 },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        };

        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![TargetRef::Object(opp_id), TargetRef::Player(PlayerId(1))],
            Some(TargetRef::Object(opp_id)),
        );
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score = AntiSelfHarmPolicy.score(&ctx);

        assert!(
            score > 0.0,
            "Lethal burn on tapped creature should be positive (removing a threat), got {score}"
        );
    }

    /// Issue #1364: pinging an opponent's Spiteful-style sliver gives them free
    /// damage triggers — non-lethal damage should be strongly penalized.
    #[test]
    fn non_lethal_damage_on_opponent_spiteful_creature_penalized() {
        let mut state = make_state();
        let spiteful = add_creature(&mut state, PlayerId(1), "Sliver", 2, 3);
        let trigger = TriggerDefinition::new(TriggerMode::DamageReceived)
            .valid_card(TargetFilter::SelfRef)
            .execute(AbilityDefinition::new(
                AbilityKind::Database,
                Effect::DealDamage {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::EventContextAmount,
                    },
                    target: TargetFilter::Or {
                        filters: vec![
                            TargetFilter::Player,
                            TargetFilter::Typed(TypedFilter::new(TypeFilter::Planeswalker)),
                        ],
                    },
                    damage_source: None,
                    excess: None,
                },
            ));
        state
            .objects
            .get_mut(&spiteful)
            .unwrap()
            .trigger_definitions
            .push(trigger);

        let effect = Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        };
        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![TargetRef::Object(spiteful)],
            Some(TargetRef::Object(spiteful)),
        );
        let config = AiConfig::default();
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score <= -10.0,
            "Non-lethal damage on opponent spiteful creature should be heavily penalized, got {score}"
        );
    }

    /// Reflected damage with an unknown dynamic amount follows the shared threat
    /// signal; only a known fixed lethal amount receives the lethal preference.
    #[test]
    fn event_context_damage_prefers_threatening_opponent_in_multiplayer() {
        let mut state = GameState::new(engine::types::format::FormatConfig::free_for_all(), 3, 42);
        state.players[0].life = 20;
        state.players[1].life = 5;
        state.players[2].life = 14;
        for _ in 0..8 {
            let card_id = CardId(state.next_object_id);
            let creature = create_object(
                &mut state,
                card_id,
                PlayerId(2),
                "Threat".to_string(),
                Zone::Battlefield,
            );
            let object = state.objects.get_mut(&creature).unwrap();
            object.card_types.core_types.push(CoreType::Creature);
            object.set_power(Some(3));
            object.set_toughness(Some(3));
        }

        let effect = Effect::DealDamage {
            amount: QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            },
            target: TargetFilter::Player,
            damage_source: None,
            excess: None,
        };
        let config = AiConfig::default();

        let (decision, candidate_lowest) = make_target_selection_ctx(
            &mut state,
            effect.clone(),
            vec![
                TargetRef::Player(PlayerId(1)),
                TargetRef::Player(PlayerId(2)),
            ],
            Some(TargetRef::Player(PlayerId(1))),
        );
        let ctx_lowest = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate_lowest,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let lowest_score = AntiSelfHarmPolicy.score(&ctx_lowest);

        let (decision, candidate_other) = make_target_selection_ctx(
            &mut state,
            effect,
            vec![
                TargetRef::Player(PlayerId(1)),
                TargetRef::Player(PlayerId(2)),
            ],
            Some(TargetRef::Player(PlayerId(2))),
        );
        let ctx_other = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate_other,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let other_score = AntiSelfHarmPolicy.score(&ctx_other);

        assert!(
            other_score > lowest_score,
            "Dynamic reflected damage must prefer the stronger opponent: low-life={lowest_score}, threat={other_score}"
        );

        state.players[1].life = 3;
        let fixed = Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 3 },
            target: TargetFilter::Player,
            damage_source: None,
            excess: None,
        };
        let (decision, candidate) = make_target_selection_ctx(
            &mut state,
            fixed,
            vec![
                TargetRef::Player(PlayerId(1)),
                TargetRef::Player(PlayerId(2)),
            ],
            Some(TargetRef::Player(PlayerId(1))),
        );
        let fixed_ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        assert_eq!(
            AntiSelfHarmPolicy.score(&fixed_ctx),
            config.policy_penalties.lethal_burn_bonus,
            "known fixed lethal still overrides ordinary threat ranking"
        );
    }

    /// Build a white creature-only Destroy spell ("Murder"-style) in the AI's
    /// hand so `score_pre_cast` analyzes a harmful, creature-targeting cast.
    fn white_creature_destroy_spell(state: &mut GameState) -> ObjectId {
        use engine::types::mana::ManaColor;

        let id = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            "Murder".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Instant);
        // CR 105.2 + CR 702.16b: the spell's color is the quality a target's
        // "protection from white" checks against.
        obj.color = vec![ManaColor::White];
        obj.abilities = Arc::new(vec![AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Destroy {
                target: TargetFilter::Typed(TypedFilter::creature()),
                cant_regenerate: false,
            },
        )]);
        id
    }

    fn pre_cast_score_for_spell(state: &GameState, spell_id: ObjectId) -> f64 {
        let config = AiConfig::default();
        let (decision, candidate) = make_cast_spell_decision(state, spell_id);
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        AntiSelfHarmPolicy.score(&ctx)
    }

    fn pre_cast_verdict_for_spell(state: &GameState, spell_id: ObjectId) -> PolicyVerdict {
        let config = AiConfig::default();
        let (decision, candidate) = make_cast_spell_decision(state, spell_id);
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        AntiSelfHarmPolicy.verdict(&ctx)
    }

    fn extra_turn_spell(state: &mut GameState, self_loss: bool) -> ObjectId {
        extra_turn_spell_with_self_loss_phase(
            state,
            self_loss.then_some(DelayedTriggerCondition::AtBeginningOfGrantedTurn {
                phase: Phase::End,
                turn: None,
            }),
        )
    }

    fn extra_turn_spell_with_self_loss_phase(
        state: &mut GameState,
        self_loss_condition: Option<DelayedTriggerCondition>,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            "Extra Turn Test".to_string(),
            Zone::Hand,
        );
        let mut ability = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ExtraTurn {
                target: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 1 },
            },
        );
        if let Some(condition) = self_loss_condition {
            ability = ability.sub_ability(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::CreateDelayedTrigger {
                    condition,
                    effect: Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::LoseTheGame { target: None },
                    )),
                    uses_tracked_set: false,
                },
            ));
        }
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Instant);
        obj.abilities = Arc::new(vec![ability]);
        id
    }

    /// Mirrors the parser's Pact-cycle lowering: a separate spell ability
    /// creates a controller-scoped next-upkeep delayed trigger whose mandatory
    /// payment is followed by the failed-payment loss branch.
    fn next_upkeep_payment_or_loss_spell(
        state: &mut GameState,
        payment: AbilityCost,
        loss_condition: AbilityCondition,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            "Deferred payment specimen".to_string(),
            Zone::Hand,
        );
        let failure = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::LoseTheGame {
                target: Some(TargetFilter::Controller),
            },
        )
        .condition(loss_condition);
        let payment = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PayCost {
                cost: payment,
                scale: None,
                payer: TargetFilter::Controller,
            },
        )
        .sub_ability(failure);
        let delayed = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhaseForPlayer {
                    phase: Phase::Upkeep,
                    player: PlayerId(0),
                    gate: engine::types::ability::TurnGate::None,
                    binding: DelayedTriggerPlayerBinding::Controller,
                },
                effect: Box::new(payment),
                uses_tracked_set: false,
            },
        );
        state.objects.get_mut(&id).unwrap().abilities = Arc::new(vec![delayed]);
        id
    }

    fn mox_diamond_like_spell(state: &mut GameState) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            "Mox Diamond Test".to_string(),
            Zone::Hand,
        );
        let decline = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: engine::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Graveyard,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: engine::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: Vec::new(),
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        );
        let mut land_filter = TypedFilter::new(TypeFilter::Land);
        land_filter
            .properties
            .push(FilterProp::InZone { zone: Zone::Hand });
        let cost = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: Some(TargetFilter::Typed(land_filter)),
            selection: CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
        };
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.replacement_definitions
            .push(ReplacementDefinition::new(ReplacementEvent::Moved).mode(
                ReplacementMode::MayCost {
                    cost,
                    decline: Some(Box::new(decline)),
                },
            ));
        id
    }

    fn hand_land(state: &mut GameState) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            "Discardable Land".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        id
    }

    #[test]
    fn rejects_unpayable_self_etb_may_cost_spell() {
        let mut state = make_state();
        let spell_id = mox_diamond_like_spell(&mut state);

        assert!(matches!(
            pre_cast_verdict_for_spell(&state, spell_id),
            PolicyVerdict::Reject { reason }
                if reason.kind == "anti_self_harm_unpayable_etb_may_cost"
        ));
    }

    #[test]
    fn allows_self_etb_may_cost_spell_when_cost_is_payable() {
        let mut state = make_state();
        let spell_id = mox_diamond_like_spell(&mut state);
        hand_land(&mut state);

        assert!(matches!(
            pre_cast_verdict_for_spell(&state, spell_id),
            PolicyVerdict::Score { .. }
        ));
    }

    /// SYNTHETIC fixture, derived from Mox Diamond ("If this artifact would
    /// enter, you may discard a land card instead. If you do, put this
    /// artifact onto the battlefield. If you don't, put it into its owner's
    /// graveyard."). It keeps that replacement shape but substitutes "collect
    /// evidence `amount`" for the discard and gives the spell mana value 3 in
    /// P0's graveyard, plus `others` more mana value 3 graveyard cards. The
    /// substitution exists only to discriminate the payability role this
    /// caller uses (a spell being cast can't be its own evidence); it is not a
    /// printed-card support claim.
    fn graveyard_evidence_may_cost_spell(
        state: &mut GameState,
        amount: u32,
        others: usize,
    ) -> ObjectId {
        let template = mox_diamond_like_spell(state);
        let mut replacements = state.objects[&template].replacement_definitions.clone();
        let ReplacementMode::MayCost { cost, .. } = &mut replacements[0].mode else {
            unreachable!("mox_diamond_like_spell carries a MayCost replacement");
        };
        *cost = AbilityCost::CollectEvidence { amount };
        let id = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            "Graveyard Evidence Spell".to_string(),
            Zone::Graveyard,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.mana_cost = engine::types::mana::ManaCost::generic(3);
        obj.replacement_definitions = replacements;
        for i in 0..others {
            let card = create_object(
                state,
                CardId(state.next_object_id),
                PlayerId(0),
                format!("Evidence {i}"),
                Zone::Graveyard,
            );
            state.objects.get_mut(&card).unwrap().mana_cost =
                engine::types::mana::ManaCost::generic(3);
        }
        id
    }

    /// CR 601.2a + CR 701.59b: the cost is paid as the cast spell enters from
    /// the stack, so it can't count its own mana value toward the evidence;
    /// one other mana value 3 card isn't enough.
    #[test]
    fn rejects_graveyard_cast_whose_etb_evidence_counts_only_itself() {
        let mut state = make_state();
        let spell_id = graveyard_evidence_may_cost_spell(&mut state, 6, 1);
        assert_eq!(state.objects[&spell_id].zone, Zone::Graveyard);

        assert!(matches!(
            pre_cast_verdict_for_spell(&state, spell_id),
            PolicyVerdict::Reject { reason }
                if reason.kind == "anti_self_harm_unpayable_etb_may_cost"
        ));
    }

    /// Positive control: two other mana value 3 cards pay evidence 6. Reach
    /// guard on the same board: evidence 10 exceeds every mana value there
    /// (9, the spell included), and is rejected for this exact reason, so the
    /// Score verdict comes from the may-cost being evaluated and paid.
    #[test]
    fn allows_graveyard_cast_whose_etb_evidence_is_payable_without_itself() {
        let mut payable = make_state();
        let spell_id = graveyard_evidence_may_cost_spell(&mut payable, 6, 2);
        let mut unpayable = make_state();
        let unpayable_id = graveyard_evidence_may_cost_spell(&mut unpayable, 10, 2);

        assert!(matches!(
            pre_cast_verdict_for_spell(&unpayable, unpayable_id),
            PolicyVerdict::Reject { reason }
                if reason.kind == "anti_self_harm_unpayable_etb_may_cost"
        ));
        assert!(matches!(
            pre_cast_verdict_for_spell(&payable, spell_id),
            PolicyVerdict::Score { .. }
        ));
    }

    #[test]
    fn rejects_extra_turn_spell_with_delayed_self_loss() {
        let mut state = make_state();
        state.players[0].life = 38;
        let spell_id = extra_turn_spell(&mut state, true);

        assert!(matches!(
            pre_cast_verdict_for_spell(&state, spell_id),
            PolicyVerdict::Reject { reason }
                if reason.kind == "anti_self_harm_extra_turn_self_loss"
        ));
    }

    /// CR 500.7 + CR 603.7a: the production parse of Final Fortune ("At the
    /// beginning of that turn's end step, you lose the game") is rejected, and
    /// Time Warp's parse (no loss clause) is allowed.
    #[test]
    fn production_parsed_final_fortune_is_rejected_and_time_warp_allowed() {
        let parsed_spell = |state: &mut GameState, name: &str, text: &str| {
            let abilities = engine::parser::oracle::parse_oracle_text(
                text,
                name,
                &[],
                &["Instant".to_string()],
                &[],
            )
            .abilities;
            let id = create_object(
                state,
                CardId(state.next_object_id),
                PlayerId(0),
                name.to_string(),
                Zone::Hand,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
            obj.abilities = Arc::new(abilities);
            id
        };
        let mut state = make_state();
        state.players[0].life = 38;
        let final_fortune = parsed_spell(
            &mut state,
            "Final Fortune",
            "Take an extra turn after this one. At the beginning of that turn's end step, you lose the game.",
        );
        let time_warp = parsed_spell(
            &mut state,
            "Time Warp",
            "Target player takes an extra turn after this one.",
        );
        assert!(matches!(
            pre_cast_verdict_for_spell(&state, final_fortune),
            PolicyVerdict::Reject { reason }
                if reason.kind == "anti_self_harm_extra_turn_self_loss"
        ));
        assert!(matches!(
            pre_cast_verdict_for_spell(&state, time_warp),
            PolicyVerdict::Score { .. }
        ));
    }

    #[test]
    fn allows_extra_turn_spell_without_self_loss() {
        let mut state = make_state();
        let spell_id = extra_turn_spell(&mut state, false);

        assert!(matches!(
            pre_cast_verdict_for_spell(&state, spell_id),
            PolicyVerdict::Score { .. }
        ));
    }

    #[test]
    fn allows_extra_turn_spell_with_non_end_step_delayed_self_loss() {
        let mut state = make_state();
        let spell_id = extra_turn_spell_with_self_loss_phase(
            &mut state,
            Some(DelayedTriggerCondition::AtNextPhaseForPlayer {
                phase: Phase::Upkeep,
                player: PlayerId(0),
                gate: engine::types::ability::TurnGate::None,
                binding: DelayedTriggerPlayerBinding::Controller,
            }),
        );

        assert!(matches!(
            pre_cast_verdict_for_spell(&state, spell_id),
            PolicyVerdict::Score { .. }
        ));
    }

    #[test]
    fn rejects_cast_creating_next_upkeep_mana_payment_or_loss_obligation() {
        let mut state = make_state();
        let spell_id = next_upkeep_payment_or_loss_spell(
            &mut state,
            AbilityCost::Mana {
                cost: ManaCost::generic(4),
            },
            AbilityCondition::Not {
                condition: Box::new(AbilityCondition::effect_performed()),
            },
        );

        assert!(matches!(
            pre_cast_verdict_for_spell(&state, spell_id),
            PolicyVerdict::Reject { reason }
                if reason.kind == "anti_self_harm_next_upkeep_mana_loss"
        ));
    }

    #[test]
    fn current_summoners_pact_parse_matches_the_structural_obligation() {
        let parsed = parse_oracle_text(
            "Search your library for a green creature card, reveal it, put it into your hand, then shuffle.\nAt the beginning of your next upkeep, pay {2}{G}{G}. If you don't, you lose the game.",
            "Summoner's Pact",
            &[],
            &["Instant".to_string()],
            &[],
        );

        assert!(
            parsed.abilities.iter().any(is_pact_payment_ability),
            "the current Pact Oracle parse must retain its deferred payment-or-loss structure"
        );
    }

    #[test]
    fn ignores_pact_shape_in_an_unchosen_modal_branch() {
        let mut state = make_state();
        let spell_id = next_upkeep_payment_or_loss_spell(
            &mut state,
            AbilityCost::Mana {
                cost: ManaCost::generic(4),
            },
            AbilityCondition::Not {
                condition: Box::new(AbilityCondition::effect_performed()),
            },
        );
        let pact_branch = state.objects[&spell_id].abilities[0].clone();
        let mut unchosen_modal = AbilityDefinition::new(AbilityKind::Spell, Effect::NoOp);
        unchosen_modal.mode_abilities.push(pact_branch);
        state.objects.get_mut(&spell_id).unwrap().abilities = Arc::new(vec![unchosen_modal]);

        assert!(matches!(
            pre_cast_verdict_for_spell(&state, spell_id),
            PolicyVerdict::Score { delta, .. } if delta == 0.0
        ));
    }

    #[test]
    fn leaves_non_mana_deferred_payment_obligation_neutral() {
        let mut state = make_state();
        let spell_id = next_upkeep_payment_or_loss_spell(
            &mut state,
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 4 },
            },
            AbilityCondition::Not {
                condition: Box::new(AbilityCondition::effect_performed()),
            },
        );

        assert!(matches!(
            pre_cast_verdict_for_spell(&state, spell_id),
            PolicyVerdict::Score { delta, .. } if delta == 0.0
        ));
    }

    #[test]
    fn leaves_ambiguous_next_upkeep_mana_loss_neutral() {
        let mut state = make_state();
        let spell_id = next_upkeep_payment_or_loss_spell(
            &mut state,
            AbilityCost::Mana {
                cost: ManaCost::generic(4),
            },
            AbilityCondition::effect_performed(),
        );

        assert!(matches!(
            pre_cast_verdict_for_spell(&state, spell_id),
            PolicyVerdict::Score { delta, .. } if delta == 0.0
        ));
    }

    /// CR 702.16b: An opponent creature with protection from white is not a
    /// legal target for a white removal spell, so casting it would fizzle.
    /// The engine-backed legality check must surface the no-target penalty —
    /// the old hand-rolled `!Hexproof && !Shroud` check ignored Protection.
    #[test]
    fn pre_cast_penalizes_white_removal_into_protection_from_white() {
        use engine::types::keywords::{Keyword, ProtectionTarget};
        use engine::types::mana::ManaColor;

        let mut state = make_state();
        let opp = add_creature(&mut state, PlayerId(1), "Guardian", 2, 2);
        state
            .objects
            .get_mut(&opp)
            .unwrap()
            .keywords
            .push(Keyword::Protection(ProtectionTarget::Color(
                ManaColor::White,
            )));
        let spell_id = white_creature_destroy_spell(&mut state);

        let score = pre_cast_score_for_spell(&state, spell_id);
        assert!(
            score <= -8.0,
            "White removal with only a protection-from-white target should be penalized, got {score}"
        );
    }

    /// CR 702.11d: An opponent creature with "hexproof from white" can't be
    /// targeted by the white removal spell either.
    #[test]
    fn pre_cast_penalizes_white_removal_into_hexproof_from_white() {
        use engine::types::keywords::{HexproofFilter, Keyword};
        use engine::types::mana::ManaColor;

        let mut state = make_state();
        let opp = add_creature(&mut state, PlayerId(1), "Warden", 2, 2);
        state
            .objects
            .get_mut(&opp)
            .unwrap()
            .keywords
            .push(Keyword::HexproofFrom(HexproofFilter::Color(
                ManaColor::White,
            )));
        let spell_id = white_creature_destroy_spell(&mut state);

        let score = pre_cast_score_for_spell(&state, spell_id);
        assert!(
            score <= -8.0,
            "White removal with only a hexproof-from-white target should be penalized, got {score}"
        );
    }

    /// A beneficial `ChangeZone` onto the battlefield draws its target from
    /// another zone, so controlling no creature is not a whiff for it. Its
    /// permissive `TargetFilter::Any` otherwise reads as "targets a creature"
    /// and collects the full `wasted_cast_penalty` on an empty board — which is
    /// what kept the AI from cracking a fetchland in the early game, and would
    /// equally mis-score a reanimation-shaped put.
    #[test]
    fn pre_cast_does_not_whiff_a_put_onto_the_battlefield_without_own_creatures() {
        let mut state = make_state();
        let card_id = CardId(state.next_object_id);
        let id = create_object(
            &mut state,
            card_id,
            PlayerId(0),
            "Put Onto Battlefield".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Sorcery);
        obj.abilities = Arc::new(vec![AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: engine::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::Any,
                owner_library: false,
                library_shuffle: Default::default(),
                enter_transformed: false,
                enters_under: Some(ControllerRef::You),
                enter_tapped: engine::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        )]);

        assert_eq!(
            pre_cast_score_for_spell(&state, id),
            0.0,
            "a put onto the battlefield must not be charged the no-own-creature whiff penalty"
        );
    }

    /// Control: the same opponent creature with no protection IS a legal
    /// target, so no no-target penalty applies.
    #[test]
    fn pre_cast_allows_white_removal_into_unprotected_creature() {
        let mut state = make_state();
        add_creature(&mut state, PlayerId(1), "Bear", 2, 2);
        let spell_id = white_creature_destroy_spell(&mut state);

        let score = pre_cast_score_for_spell(&state, spell_id);
        assert!(
            score > -8.0,
            "White removal with a legal unprotected target should not be penalized, got {score}"
        );
    }

    // --- Optional-effect life-cost self-harm guard ---------------------------

    /// Build an object on the battlefield carrying an Optional replacement whose
    /// life payment lives in the given branch of the execute ability tree.
    fn make_optional_lose_life_source(
        state: &mut GameState,
        amount: QuantityExpr,
        branch: LifeCostBranch,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            "Painful Passage".to_string(),
            Zone::Battlefield,
        );

        let lose_life = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::LoseLife {
                amount,
                target: None,
            },
        );
        // A benign primary effect; the life cost sits in a non-primary branch so
        // the test exercises the full tree walk, not just the root effect.
        let benign = || {
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 0 },
                    target: TargetFilter::Controller,
                },
            )
        };
        let mut execute = benign();
        match branch {
            LifeCostBranch::Sub => execute = execute.sub_ability(lose_life),
            LifeCostBranch::Else => execute.else_ability = Some(Box::new(lose_life)),
            LifeCostBranch::Modal => execute.mode_abilities = vec![benign(), lose_life],
        }

        state
            .objects
            .get_mut(&id)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::Moved)
                    .mode(ReplacementMode::Optional { decline: None })
                    .execute(execute),
            );
        id
    }

    #[derive(Clone, Copy)]
    enum LifeCostBranch {
        Sub,
        Else,
        Modal,
    }

    fn optional_effect_accept_verdict(state: &GameState) -> PolicyVerdict {
        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::DecideOptionalEffect { accept: true },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Replacement),
        };
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        AntiSelfHarmPolicy.verdict(&ctx)
    }

    #[test]
    fn registry_rejects_the_generated_accepted_optional_life_cost_and_reducer_pays_it() {
        let (mut state, candidate) = live_additional_cost_candidate(optional_life_cost(), true);
        let verdicts = shared_registry_verdicts_for(&state, &candidate);
        assert!(verdicts.into_iter().any(|(id, verdict)| {
            id == PolicyId::AntiSelfHarm
                && matches!(
                    verdict,
                    PolicyVerdict::Reject { reason }
                        if reason.kind == "anti_self_harm_lethal_life_commitment"
                            && reason.facts == [("before", 2), ("after", 0), ("committed", 2)]
                )
        }));

        engine::game::apply_as_current(&mut state, candidate.action)
            .expect("the exact generated accept action must remain reducer-legal");
        assert_eq!(state.players[0].life, 0);
    }

    #[test]
    fn registry_rejects_the_generated_queued_repeatable_optional_life_cost() {
        let (mut state, candidate) = live_queued_repeatable_life_candidate();
        assert!(shared_registry_verdicts_for(&state, &candidate)
            .into_iter()
            .any(|(id, verdict)| {
                id == PolicyId::AntiSelfHarm
                    && matches!(
                        verdict,
                        PolicyVerdict::Reject { reason }
                            if reason.kind == "anti_self_harm_lethal_life_commitment"
                                && reason.facts
                                    == [("before", 2), ("after", 0), ("committed", 2)]
                    )
            }));

        engine::game::apply_as_current(&mut state, candidate.action)
            .expect("the exact queued repeatable accept action must remain reducer-legal");
        assert_eq!(state.players[0].life, 0);
    }

    #[test]
    fn registry_binds_generated_defiler_candidates_to_the_live_offer_and_receipt() {
        let (mut lethal_state, lethal_accept) = live_defiler_candidate(2, true);
        assert!(shared_registry_verdicts_for(&lethal_state, &lethal_accept)
            .into_iter()
            .any(|(id, verdict)| {
                id == PolicyId::AntiSelfHarm
                    && matches!(
                        verdict,
                        PolicyVerdict::Reject { reason }
                            if reason.kind == "anti_self_harm_lethal_life_commitment"
                                && reason.facts
                                    == [("before", 2), ("after", 0), ("committed", 2)]
                    )
            }));
        engine::game::apply_as_current(&mut lethal_state, lethal_accept.action)
            .expect("the exact generated Defiler accept action must remain reducer-legal");
        assert_eq!(lethal_state.players[0].life, 0);

        let (decline_state, decline) = live_defiler_candidate(2, false);
        assert!(shared_registry_verdicts_for(&decline_state, &decline)
            .into_iter()
            .all(|(id, verdict)| {
                id != PolicyId::AntiSelfHarm
                    || !matches!(
                        verdict,
                        PolicyVerdict::Reject { reason }
                            if reason.kind == "anti_self_harm_lethal_life_commitment"
                    )
            }));

        let (nonlethal_state, nonlethal_accept) = live_defiler_candidate(3, true);
        assert!(
            shared_registry_verdicts_for(&nonlethal_state, &nonlethal_accept)
                .into_iter()
                .all(|(id, verdict)| {
                    id != PolicyId::AntiSelfHarm
                        || !matches!(
                            verdict,
                            PolicyVerdict::Reject { reason }
                                if reason.kind == "anti_self_harm_lethal_life_commitment"
                        )
                })
        );

        let (stale_state, mut stale_accept) = live_defiler_candidate(2, true);
        stale_accept.metadata.tactical_class = TacticalClass::Utility;
        assert_eq!(
            preview_candidate_life_safety(&stale_state, &stale_accept),
            CandidateLifeSafety::NotUnsafe,
            "a candidate whose full generated provenance no longer matches is neutral"
        );
    }

    #[test]
    fn registry_uses_the_replacement_adjusted_defiler_receipt() {
        let (mut state, candidate) = live_defiler_candidate(3, true);
        install_life_loss_replacements(
            &mut state,
            vec![ReplacementDefinition::new(ReplacementEvent::LoseLife)
                .quantity_modification(QuantityModification::DOUBLE)],
        );

        assert!(shared_registry_verdicts_for(&state, &candidate)
            .into_iter()
            .any(|(id, verdict)| {
                id == PolicyId::AntiSelfHarm
                    && matches!(
                        verdict,
                        PolicyVerdict::Reject { reason }
                            if reason.kind == "anti_self_harm_lethal_life_commitment"
                                && reason.facts
                                    == [("before", 3), ("after", -1), ("committed", 4)]
                    )
            }));

        engine::game::apply_as_current(&mut state, candidate.action)
            .expect("the replacement-adjusted generated Defiler action must remain reducer-legal");
        assert_eq!(state.players[0].life, -1);
    }

    #[test]
    fn preview_handles_real_replacement_carriers_without_fabricated_probe_state() {
        let (mut deferred_state, deferred_candidate) = live_defiler_candidate(3, true);
        install_life_loss_replacements(
            &mut deferred_state,
            vec![
                ReplacementDefinition::new(ReplacementEvent::LoseLife)
                    .quantity_modification(QuantityModification::DOUBLE),
                ReplacementDefinition::new(ReplacementEvent::LoseLife)
                    .quantity_modification(QuantityModification::Plus { value: 1 }),
            ],
        );
        assert_eq!(
            preview_candidate_life_safety(&deferred_state, &deferred_candidate),
            CandidateLifeSafety::NotUnsafe,
            "a real replacement-ordering continuation with no life edit is neutral"
        );
        engine::game::apply_as_current(&mut deferred_state, deferred_candidate.action)
            .expect("the generated Defiler decision must reach its real replacement continuation");
        assert_eq!(deferred_state.players[0].life, 3);
        assert!(matches!(
            deferred_state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));

        let (mut receipt_state, receipt_candidate) = live_defiler_candidate_with_mana_cost(
            2,
            true,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Green, ManaCostShard::Green],
                generic: 0,
            },
        );
        install_life_loss_replacements(
            &mut receipt_state,
            vec![post_mutation_life_loss_modifier()],
        );
        assert_eq!(
            preview_candidate_life_safety(&receipt_state, &receipt_candidate),
            CandidateLifeSafety::Unsafe {
                before: 2,
                after: 0,
                committed: 2,
            },
            "a real post-edit mana-payment continuation retains its bound receipt"
        );
        engine::game::apply_as_current(&mut receipt_state, receipt_candidate.action)
            .expect("the generated Defiler decision must remain reducer-legal at lethal life");
        assert_eq!(receipt_state.players[0].life, 0);
        // CR 704.3 + CR 601.2h: no one gets priority mid-cast, so the lethal
        // Defiler payment leaves the cast in progress; the spell is cast, then
        // the game ends at the next priority check.
        assert!(
            matches!(receipt_state.waiting_for, WaitingFor::ManaPayment { .. }),
            "a lethal Defiler payment must not end the game mid-cast, got {:?}",
            receipt_state.waiting_for
        );
        let spell = receipt_state
            .pending_cast
            .as_ref()
            .expect("the cast is still pending")
            .object_id;
        receipt_state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(90_099),
            false,
            Vec::new(),
        ));
        let result = engine::game::apply_as_current(&mut receipt_state, GameAction::PassPriority)
            .expect("the remaining {G} is payable from the pool");
        assert!(
            result.events.iter().any(|event| matches!(
                event,
                engine::types::events::GameEvent::SpellCast { object_id, .. } if *object_id == spell
            )),
            "the spell must become cast before the game ends: {:?}",
            result.events
        );
        assert!(
            matches!(
                receipt_state.waiting_for,
                WaitingFor::GameOver {
                    winner: Some(PlayerId(1))
                }
            ),
            "the game must end at the priority check after the cast, got {:?}",
            receipt_state.waiting_for
        );
    }

    #[test]
    fn registry_keeps_optional_life_cost_decline_neutral() {
        let (mut state, candidate) = live_additional_cost_candidate(optional_life_cost(), false);
        let verdicts = shared_registry_verdicts_for(&state, &candidate);
        assert!(verdicts.into_iter().all(|(id, verdict)| {
            id != PolicyId::AntiSelfHarm
                || !matches!(
                    verdict,
                    PolicyVerdict::Reject { reason }
                        if reason.kind == "anti_self_harm_lethal_life_commitment"
                )
        }));

        engine::game::apply_as_current(&mut state, candidate.action)
            .expect("the exact generated decline action must remain reducer-legal");
        assert_eq!(state.players[0].life, 2);
    }

    #[test]
    fn registry_binds_choice_cost_to_the_selected_direct_life_branch() {
        let life = AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 2 },
        };
        let mana = AbilityCost::Mana {
            cost: ManaCost::zero(),
        };
        let (mut accepted_state, accepted) =
            live_additional_cost_candidate(AdditionalCost::Choice(vec![life, mana]), true);
        assert!(shared_registry_verdicts_for(&accepted_state, &accepted)
            .into_iter()
            .any(|(id, verdict)| {
                id == PolicyId::AntiSelfHarm
                    && matches!(
                        verdict,
                        PolicyVerdict::Reject { reason }
                            if reason.kind == "anti_self_harm_lethal_life_commitment"
                    )
            }));
        engine::game::apply_as_current(&mut accepted_state, accepted.action)
            .expect("the generated preferred-choice action must remain reducer-legal");
        assert_eq!(accepted_state.players[0].life, 0);

        let (mut fallback_state, fallback) = live_additional_cost_candidate(
            AdditionalCost::Choice(vec![
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 2 },
                },
                AbilityCost::Mana {
                    cost: ManaCost::zero(),
                },
            ]),
            false,
        );
        assert!(shared_registry_verdicts_for(&fallback_state, &fallback)
            .into_iter()
            .all(|(id, verdict)| {
                id != PolicyId::AntiSelfHarm
                    || !matches!(
                        verdict,
                        PolicyVerdict::Reject { reason }
                            if reason.kind == "anti_self_harm_lethal_life_commitment"
                    )
            }));
        engine::game::apply_as_current(&mut fallback_state, fallback.action)
            .expect("the generated fallback-choice action must remain reducer-legal");
        assert_eq!(fallback_state.players[0].life, 2);
    }

    #[test]
    fn real_combat_tax_phyrexian_life_continuation_never_routes_through_cast_cost_veto() {
        let mut state = make_state();
        state.phase = Phase::DeclareAttackers;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.players[0].life = 2;
        let attacker = add_creature(&mut state, PlayerId(0), "Taxed attacker", 2, 2);
        install_norns_annex_style_tax(&mut state);
        state.waiting_for = WaitingFor::DeclareAttackers {
            player: PlayerId(0),
            valid_attacker_ids: vec![attacker],
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: vec![AttackTarget::Player(PlayerId(1))],
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };

        engine::game::apply_as_current(
            &mut state,
            GameAction::DeclareAttackers {
                attacks: vec![(attacker, AttackTarget::Player(PlayerId(1)))],
                bands: Vec::new(),
            },
        )
        .expect("the real taxed attack must enter CombatTaxPayment");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::CombatTaxPayment { .. }
        ));

        let candidate = engine::ai_support::candidate_actions(&state)
            .into_iter()
            .find(|candidate| matches!(candidate.action, GameAction::PayCombatTax { accept: true }))
            .expect("combat tax accept must be generated from its real waiting state");
        assert_eq!(
            preview_candidate_life_safety(&state, &candidate),
            CandidateLifeSafety::NotUnsafe
        );
        assert!(shared_registry_verdicts_for(&state, &candidate)
            .into_iter()
            .all(|(id, verdict)| {
                id != PolicyId::AntiSelfHarm
                    || !matches!(
                        verdict,
                        PolicyVerdict::Reject { reason }
                            if reason.kind == "anti_self_harm_lethal_life_commitment"
                    )
            }));
        engine::game::apply_as_current(&mut state, candidate.action)
            .expect("the generated combat-tax acceptance must reach its real payment continuation");
        assert_eq!(
            state.players[0].life, 0,
            "the Norn's-Annex-style tax reaches its Phyrexian life-payment continuation"
        );
    }

    /// `OptionalEffectChoice` routes through `DecisionKind::ActivateAbility`, so
    /// the registry must still invoke `AntiSelfHarmPolicy` for the production
    /// candidate path rather than only when tests call `score()` directly.
    #[test]
    fn optional_life_cost_accept_is_scored_by_policy_registry() {
        let mut state = make_state();
        let source_id = make_optional_lose_life_source(
            &mut state,
            QuantityExpr::Fixed { value: 5 },
            LifeCostBranch::Else,
        );
        state.players[0].life = 5;
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id,
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::DecideOptionalEffect { accept: true },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Replacement),
        };
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };

        let verdicts = crate::policies::registry::PolicyRegistry::shared().verdicts(&ctx);
        let anti_self_harm_reject = verdicts.into_iter().any(|(id, verdict)| {
            id == PolicyId::AntiSelfHarm
                && matches!(
                    verdict,
                    PolicyVerdict::Reject { reason }
                        if reason.kind == "anti_self_harm_lethal_life_cost"
                )
        });

        assert!(
            anti_self_harm_reject,
            "OptionalEffectChoice accept must be rejected by AntiSelfHarmPolicy"
        );
    }

    /// CR 119.6 / CR 704.5a: accepting an optional life payment that brings the AI
    /// to 0 or less is self-lethal. The guard must fire even when the `LoseLife`
    /// sits in a non-`sub_ability` branch (else / modal mode).
    #[test]
    fn optional_life_cost_in_else_branch_penalises_lethal_accept() {
        let mut state = make_state();
        let source_id = make_optional_lose_life_source(
            &mut state,
            QuantityExpr::Fixed { value: 5 },
            LifeCostBranch::Else,
        );
        state.players[0].life = 5;
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id,
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        assert!(matches!(
            optional_effect_accept_verdict(&state),
            PolicyVerdict::Reject { reason }
                if reason.kind == "anti_self_harm_lethal_life_cost"
        ));
    }

    #[test]
    fn optional_life_cost_in_modal_branch_penalises_lethal_accept() {
        let mut state = make_state();
        let source_id = make_optional_lose_life_source(
            &mut state,
            QuantityExpr::Fixed { value: 3 },
            LifeCostBranch::Modal,
        );
        state.players[0].life = 3;
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id,
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        assert!(matches!(
            optional_effect_accept_verdict(&state),
            PolicyVerdict::Reject { reason }
                if reason.kind == "anti_self_harm_lethal_life_cost"
        ));
    }

    #[test]
    fn optional_life_cost_with_ample_life_is_accepted() {
        let mut state = make_state();
        let source_id = make_optional_lose_life_source(
            &mut state,
            QuantityExpr::Fixed { value: 2 },
            LifeCostBranch::Else,
        );
        state.players[0].life = 20;
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id,
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        assert!(matches!(
            optional_effect_accept_verdict(&state),
            PolicyVerdict::Score { delta, .. } if delta == 0.0
        ));
    }

    /// Non-`Fixed` amount: "lose life equal to the number of creatures you control".
    /// Resolved against live game state via `resolve_quantity`; with N creatures and
    /// N life the payment is lethal and must trigger the guard even though the amount
    /// is not a literal constant.
    #[test]
    fn optional_life_cost_non_fixed_amount_resolves_and_penalises() {
        let mut state = make_state();
        // Three AI creatures makes "for each creature you control" resolve to 3.
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        add_creature(&mut state, PlayerId(0), "Bear", 2, 2);

        let mut creature_filter = TypedFilter::creature();
        creature_filter.controller = Some(ControllerRef::You);
        let amount = QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(creature_filter),
            },
        };
        let source_id = make_optional_lose_life_source(&mut state, amount, LifeCostBranch::Sub);
        state.players[0].life = 3;
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            source_id,
            source_display_name: Default::default(),
            decision_subject_id: None,
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        assert!(matches!(
            optional_effect_accept_verdict(&state),
            PolicyVerdict::Reject { reason }
                if reason.kind == "anti_self_harm_lethal_life_cost"
        ));
    }

    // Verbatim production shape of the Slash-of-Light gap: a targeted
    // creature-only DealDamage whose amount is dynamic (ObjectCount-based, not
    // a literal constant). `lethal_to_creature` returns `None` for a non-Fixed
    // amount, so `is_useful_removal_target` fails open as "useful" and the
    // sibling no-targetable-opponent-creature branch never fires. The
    // `removal_lethality::may_have_useful_creature_damage` gate must penalise
    // committing this when 1 damage is non-lethal to every legal opponent
    // creature.
    #[test]
    fn pre_cast_penalises_dynamic_damage_whiff_that_kills_no_opponent_creature() {
        let mut state = make_state();
        // AI's single creature makes "number of creatures you control" resolve
        // to 1.
        add_creature(&mut state, PlayerId(0), "My Bear", 2, 1);
        // Opponent's 3/3 that 1 damage cannot kill (CR 704.5g).
        add_creature(&mut state, PlayerId(1), "Opponent Bear", 3, 3);

        let spell_id = create_object(
            &mut state,
            CardId(90_000),
            PlayerId(0),
            "Slash of Light".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&spell_id).unwrap();
        let mut my_filter = TypedFilter::creature();
        my_filter.controller = Some(ControllerRef::You);
        let amount = QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(my_filter),
            },
        };
        obj.abilities = Arc::new(vec![AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::DealDamage {
                amount,
                target: TargetFilter::Typed(TypedFilter::creature()),
                damage_source: None,
                excess: None,
            },
        )]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(90_000),
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score < -5.0,
            "Casting a dynamic burn whose 1 damage kills no opponent creature \
             should be penalised, got {score}"
        );
    }

    /// Cast-commit seam regression: a MIXED spell coupling a creature-only
    /// damage half with a `DestroyAll` wipe (CR 701.8) must NOT be charged the
    /// -8 no-target penalty when its ONLY opposing creature is HEXPROOF.
    /// Hexproof (`Keyword::Hexproof`) gates TARGETING only (CR 702.11b) — an
    /// affected object is not a target — while the wipe is NON-targeted and
    /// hits the battlefield POPULATION regardless (CR 115.10a). So
    /// `has_targetable_opponent_creature` is false here, but
    /// `removal_lethality::has_opposing_mass_population` is true, and
    /// `score_pre_cast` must consult the mass seam before charging the
    /// no-target penalty. Pre-fix, the ordering charged the -8 penalty — a
    /// false positive for a spell whose wipe genuinely clears the hexproof
    /// 3/3. The AI's OWN bear exists solely so the damage half is announceable
    /// (CR 601.2c); this test pins the PENALTY question, not castability.
    #[test]
    fn pre_cast_does_not_penalise_mixed_wipe_when_only_population_is_hexproof() {
        let mut state = make_state();
        // AI's own creature makes the dynamic ObjectCount amount resolve to 1.
        add_creature(&mut state, PlayerId(0), "My Bear", 2, 1);
        // The ONLY opposing creature is hexproof (un-targetable, CR 702.11b)
        // but is in the wipe's NON-targeted population (CR 115.10a).
        let hexproof_bear = add_creature(&mut state, PlayerId(1), "Hexproof Bear", 3, 3);
        state
            .objects
            .get_mut(&hexproof_bear)
            .unwrap()
            .keywords
            .push(Keyword::Hexproof);

        let spell_id = create_object(
            &mut state,
            CardId(90_001),
            PlayerId(0),
            "Hexproof-Proof Judgement".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&spell_id).unwrap();
        let mut my_filter = TypedFilter::creature();
        my_filter.controller = Some(ControllerRef::You);
        let amount = QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(my_filter),
            },
        };
        obj.abilities = Arc::new(vec![
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::DealDamage {
                    amount,
                    target: TargetFilter::Typed(TypedFilter::creature()),
                    damage_source: None,
                    excess: None,
                },
            ),
            // `None` is the serde default for `DestroyAll.target`; construct it
            // explicitly so the resolver's `None` -> all-creatures population
            // (destroy.rs `resolve_all`) is the point under test.
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::DestroyAll {
                    target: TargetFilter::None,
                    cant_regenerate: false,
                },
            ),
        ]);

        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority {
                player: PlayerId(0),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id: spell_id,
                card_id: CardId(90_001),
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Spell),
        };
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &crate::context::AiContext::empty(&config.weights),
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        let score = AntiSelfHarmPolicy.score(&ctx);
        assert!(
            score > -5.0,
            "A mixed deal-1 + destroy-all vs a hexproof-only opposing board \
             ({score:.3}) must NOT be charged the no-target penalty: the wipe is \
             NON-targeted (CR 115.10a) and hits the hexproof 3/3's population \
             (hexproof gates targeting only, CR 702.11b), so the mass seam \
             rescues the mixed spell from the wasted-cast penalty"
        );
    }
    const WITHERBLOOM_CHARM_ORACLE: &str = "Choose one —\n\
         • You may sacrifice a permanent. If you do, draw two cards.\n\
         • You gain 5 life.\n\
         • Destroy target nonland permanent with mana value 2 or less.";

    /// A battlefield artifact with a real mana value, so `Cmc` filter
    /// properties resolve against it.
    fn add_mana_rock(state: &mut GameState, owner: PlayerId, name: &str, generic: u32) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Battlefield,
        );
        let object = state.objects.get_mut(&id).unwrap();
        object.card_types.core_types.push(CoreType::Artifact);
        object.mana_cost = ManaCost::Cost {
            shards: Vec::new(),
            generic,
        };
        id
    }

    /// Put the real parse of `oracle` on the stack as an AI-controlled modal
    /// spell and score the `SelectModes { indices }` candidate. Mirrors
    /// production: `ModeChoice` carries the `PendingCast`, and the modes are the
    /// object's spell-kind abilities (`modal_spell_mode_ability_refs`).
    fn select_modes_score(
        state: &mut GameState,
        card_name: &str,
        modes: &[AbilityDefinition],
        indices: Vec<usize>,
    ) -> f64 {
        let source_id = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            card_name.to_string(),
            Zone::Stack,
        );
        let card_id = state.objects[&source_id].card_id;
        let object = state.objects.get_mut(&source_id).unwrap();
        object.card_types.core_types.push(CoreType::Instant);
        *Arc::make_mut(&mut object.abilities) = modes.to_vec();

        let resolved = build_resolved_from_def(&modes[0], source_id, PlayerId(0));
        let pending_cast = PendingCast::new(source_id, card_id, resolved, ManaCost::zero());
        state.waiting_for = WaitingFor::ModeChoice {
            player: PlayerId(0),
            modal: ModalChoice {
                min_choices: 1,
                max_choices: 1,
                mode_count: modes.len(),
                ..ModalChoice::default()
            },
            pending_cast: Box::new(pending_cast),
            unavailable_modes: Vec::new(),
        };
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::SelectModes { indices },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Selection),
        };
        let config = AiConfig::default();
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        AntiSelfHarmPolicy.score(&ctx)
    }

    fn witherbloom_charm_modes() -> Vec<AbilityDefinition> {
        let modes = parsed_abilities(
            "Witherbloom Charm",
            WITHERBLOOM_CHARM_ORACLE,
            &[],
            &["Instant"],
        );
        assert_eq!(modes.len(), 3, "three printed modes: {modes:?}");
        assert!(
            matches!(*modes[1].effect, Effect::GainLife { .. }),
            "mode 2 must still parse as the beneficial GainLife comparator: {:?}",
            modes[1].effect
        );
        assert!(
            matches!(*modes[2].effect, Effect::Destroy { .. }),
            "mode 3 must still parse as a Destroy: {:?}",
            modes[2].effect
        );
        modes
    }

    /// CR 601.2b + CR 700.2a: the reported Witherbloom Charm line. With the AI's
    /// own two-mana rock the only permanent matching "nonland permanent with
    /// mana value 2 or less", the Destroy mode can only blow up our own board,
    /// so it must score below the beneficial GainLife mode.
    #[test]
    fn witherbloom_destroy_mode_penalised_when_only_own_permanent_matches() {
        let mut state = make_state();
        add_mana_rock(&mut state, PlayerId(0), "Dimir Signet", 2);
        // The opponent's board is out of the filter's reach (mana value 4).
        add_mana_rock(&mut state, PlayerId(1), "Coalition Relic", 4);
        let modes = witherbloom_charm_modes();

        let destroy = select_modes_score(&mut state, "Witherbloom Charm", &modes, vec![2]);
        let gain_life = select_modes_score(&mut state, "Witherbloom Charm", &modes, vec![1]);

        assert_eq!(
            destroy,
            AiConfig::default().policy_penalties.wasted_cast_penalty,
            "a harmful mode whose filter reaches only our own board is a wasted mode"
        );
        assert_eq!(gain_life, 0.0, "the beneficial mode is not penalised");
        assert!(destroy < gain_life);
    }

    /// The mirror: one opponent-controlled permanent inside the filter and the
    /// arm stands down entirely — the mode is a real removal line and the AI
    /// must be free to take it.
    #[test]
    fn witherbloom_destroy_mode_unpenalised_when_an_opponent_permanent_matches() {
        let mut state = make_state();
        add_mana_rock(&mut state, PlayerId(0), "Dimir Signet", 2);
        add_mana_rock(&mut state, PlayerId(1), "Opposing Signet", 2);
        let modes = witherbloom_charm_modes();

        assert_eq!(
            select_modes_score(&mut state, "Witherbloom Charm", &modes, vec![2]),
            0.0,
            "an opponent's permanent inside the mode's own filter makes it a real removal mode"
        );
    }

    const ORZHOV_CHARM_ORACLE: &str = "Choose one —\n\
         • Return target creature you control and all Auras you control attached to it to their \
         owner's hand.\n\
         • Destroy target creature and you lose life equal to its toughness.\n\
         • Return target creature card with mana value 1 or less from your graveyard to the \
         battlefield.";

    /// A `controller: You` filter can never match an opponent's permanent, so
    /// "no opponent matched" is vacuously true and the mode would be penalised
    /// unconditionally. Orzhov Charm's self-bounce mode IS aimed at our own
    /// board by design (re-buy an ETB, dodge removal).
    ///
    /// The attached-set parse shape means this row now covers the shape (the
    /// head announces the self-scoped filter) rather than the
    /// `filter_can_reach_an_opponent` guard: `TargetOnly` is Contextual for the
    /// mode scan, so the guard's pre-existing `Effect::Bounce` coverage is
    /// pinned by `pre_cast_allows_explicit_self_bounce_patterns`. Teaching the
    /// policy the attached-set shape is a follow-up, deliberately not part of
    /// this PR after the review found that recognizing it here regressed
    /// self-bounce activations.
    #[test]
    fn self_scoped_harmful_mode_is_not_penalised() {
        let mut state = make_state();
        add_creature(&mut state, PlayerId(0), "Blood Artist", 0, 1);
        add_creature(&mut state, PlayerId(1), "Goblin", 2, 2);

        let modes = parsed_abilities("Orzhov Charm", ORZHOV_CHARM_ORACLE, &[], &["Instant"]);
        assert_eq!(modes.len(), 3, "three printed modes: {modes:?}");
        // The attached-set bounce family lowers as a `TargetOnly` head (the
        // announced creature) plus a mass child returning the host and its
        // attachments together. The head still carries the self-scoped filter
        // this fixture is about.
        let Effect::TargetOnly { target } = &*modes[0].effect else {
            panic!(
                "mode 1 must still announce its self-scoped target: {:?}",
                modes[0].effect
            );
        };
        assert!(
            matches!(
                target,
                TargetFilter::Typed(typed)
                    if matches!(typed.controller, Some(ControllerRef::You))
            ),
            "the fixture is only meaningful while mode 1 is self-scoped: {target:?}"
        );

        assert_eq!(
            select_modes_score(&mut state, "Orzhov Charm", &modes, vec![0]),
            0.0,
            "a mode that can only ever name our own permanents is the play, not a whiff"
        );
    }

    /// The scan is board-wide, so it is root-only: inside lookahead the
    /// resulting-state eval already prices the branch and the policy must be
    /// free (the documented `at_root` discipline for board-walking policies).
    #[test]
    fn select_modes_arm_is_root_only() {
        let mut state = make_state();
        add_mana_rock(&mut state, PlayerId(0), "Dimir Signet", 2);
        let modes = witherbloom_charm_modes();

        let card_id = CardId(state.next_object_id);
        let source_id = create_object(
            &mut state,
            card_id,
            PlayerId(0),
            "Witherbloom Charm".to_string(),
            Zone::Stack,
        );
        let object = state.objects.get_mut(&source_id).unwrap();
        object.card_types.core_types.push(CoreType::Instant);
        *Arc::make_mut(&mut object.abilities) = modes.clone();

        let resolved = build_resolved_from_def(&modes[0], source_id, PlayerId(0));
        let pending_cast = PendingCast::new(source_id, card_id, resolved, ManaCost::zero());
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::ModeChoice {
                player: PlayerId(0),
                modal: ModalChoice {
                    min_choices: 1,
                    max_choices: 1,
                    mode_count: 3,
                    ..ModalChoice::default()
                },
                pending_cast: Box::new(pending_cast),
                unavailable_modes: Vec::new(),
            },
            candidates: Vec::new(),
        };
        let candidate = CandidateAction {
            action: GameAction::SelectModes { indices: vec![2] },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Selection),
        };
        let config = AiConfig::default();
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state: &state,
            decision: &decision,
            candidate: &candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Lookahead,
        };
        assert_eq!(
            AntiSelfHarmPolicy.score(&ctx),
            0.0,
            "the battlefield scan must not run in lookahead"
        );
    }

    // ─── created-token placements (CR 608.2c + CR 111.1) ─────────────────────

    use crate::policies::tests::created_token_placement_parity::{
        effect_chain, imperative_token_then_placement, last_created_placement, self_etb_trigger,
        token_effect, x_quantity,
    };
    use engine::types::ability::{ConjureCard, ConjureSource};

    fn object_in_hand(
        state: &mut GameState,
        name: &str,
        core_type: CoreType,
        abilities: Vec<AbilityDefinition>,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            name.to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(core_type);
        obj.abilities = Arc::new(abilities);
        id
    }

    fn p1p1_on_last_created() -> Effect {
        last_created_placement(CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 1 })
    }

    fn conjure_walker() -> Effect {
        Effect::Conjure {
            cards: vec![ConjureCard {
                source: ConjureSource::Named {
                    name: "Hangarback Walker".to_string(),
                },
                count: QuantityExpr::Fixed { value: 1 },
            }],
            destination: Zone::Battlefield,
            tapped: false,
            library_position: None,
            library_players: None,
        }
    }

    /// The counters go on the token the same resolution creates, so a cast
    /// with no creature of ours is not a wasted beneficial-creature cast:
    /// Fractal Summoning's spell shape, a creature card whose activated ability
    /// is the created-token ability (Berta, cast), and Match the Odds's route
    /// shape. Opponent creatures are present so the board is not empty.
    #[test]
    fn created_token_placement_needs_no_creature_of_ours() {
        let shapes = [
            (
                CoreType::Sorcery,
                imperative_token_then_placement(
                    AbilityKind::Spell,
                    SubAbilityLink::ContinuationStep,
                    (0, 0),
                    CounterType::Plus1Plus1,
                    x_quantity(),
                ),
            ),
            (
                CoreType::Creature,
                imperative_token_then_placement(
                    AbilityKind::Activated,
                    SubAbilityLink::ContinuationStep,
                    (0, 0),
                    CounterType::Plus1Plus1,
                    x_quantity(),
                ),
            ),
            (
                CoreType::Sorcery,
                imperative_token_then_placement(
                    AbilityKind::Spell,
                    SubAbilityLink::SequentialSibling,
                    (1, 1),
                    CounterType::Plus1Plus1,
                    QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(
                                TypedFilter::creature().controller(ControllerRef::Opponent),
                            ),
                        },
                    },
                ),
            ),
        ];
        for (core_type, ability) in shapes {
            let mut state = make_state();
            add_creature(&mut state, PlayerId(1), "Bear", 2, 2);
            let id = object_in_hand(&mut state, "Token Maker", core_type, vec![ability]);
            assert_eq!(pre_cast_score_for_spell(&state, id), 0.0, "{core_type:?}");
        }
    }

    /// Hostiles that do not pair keep the no-own-creature penalty: a `Token`
    /// in one ability and the placement in another, a placement after a
    /// Conjure, and a placement in the "otherwise" leg of a root `Token`.
    #[test]
    fn unpaired_last_created_placements_keep_the_penalty() {
        let mut otherwise = AbilityDefinition::new(AbilityKind::Spell, token_effect(0, 0, vec![]));
        otherwise.condition = Some(AbilityCondition::IsYourTurn);
        otherwise.else_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            p1p1_on_last_created(),
        )));
        let hostiles = [
            vec![
                AbilityDefinition::new(AbilityKind::Spell, token_effect(0, 0, vec![])),
                AbilityDefinition::new(AbilityKind::Spell, p1p1_on_last_created()),
            ],
            vec![effect_chain(
                AbilityKind::Spell,
                SubAbilityLink::ContinuationStep,
                vec![conjure_walker(), p1p1_on_last_created()],
            )],
            vec![otherwise],
        ];
        for abilities in hostiles {
            let mut state = make_state();
            let id = object_in_hand(&mut state, "Hostile", CoreType::Sorcery, abilities);
            let score = pre_cast_score_for_spell(&state, id);
            assert!(
                score <= -8.0,
                "expected the wasted-cast penalty, got {score}"
            );
        }
    }

    /// Reach guard: a +1/+1 placement on a creature we control is still a
    /// beneficial creature-targeting spell with no recipient.
    #[test]
    fn placement_on_our_creature_with_none_is_still_penalised() {
        let mut state = make_state();
        let id = object_in_hand(
            &mut state,
            "Grow",
            CoreType::Sorcery,
            vec![AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Typed(
                        TypedFilter::creature().controller(ControllerRef::You),
                    ),
                },
            )],
        );
        let score = pre_cast_score_for_spell(&state, id);
        assert!(
            score <= -8.0,
            "expected the wasted-cast penalty, got {score}"
        );
    }

    fn etb_creature(state: &mut GameState, execute: AbilityDefinition) -> ObjectId {
        let id = object_in_hand(state, "ETB Creature", CoreType::Creature, Vec::new());
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .trigger_definitions
            .push(self_etb_trigger(execute));
        id
    }

    /// CR 115.10a: an ETB that creates a token and puts counters on it targets
    /// nothing, so an empty board is no ETB whiff (Manifestation Sage and The
    /// Bus Runner shapes).
    #[test]
    fn created_token_etb_is_not_an_etb_whiff() {
        let sage = imperative_token_then_placement(
            AbilityKind::Spell,
            SubAbilityLink::ContinuationStep,
            (0, 0),
            CounterType::Plus1Plus1,
            QuantityExpr::Ref {
                qty: QuantityRef::HandSize {
                    player: engine::types::ability::PlayerScope::Controller,
                },
            },
        );
        let bus_runner = effect_chain(
            AbilityKind::Spell,
            SubAbilityLink::SequentialSibling,
            vec![
                token_effect(4, 4, vec![]),
                last_created_placement(
                    CounterType::Generic("hour".to_string()),
                    QuantityExpr::Fixed { value: 8 },
                ),
                Effect::GenericEffect {
                    static_abilities: vec![],
                    duration: None,
                    target: Some(TargetFilter::LastCreated),
                    end_cost: None,
                },
            ],
        );
        for execute in [sage, bus_runner] {
            let mut state = make_state();
            let id = etb_creature(&mut state, execute);
            assert_eq!(pre_cast_score_for_spell(&state, id), 0.0);
        }
    }

    /// CR 115.1: Riftsweeper's printed ETB ("choose target face-up exiled card.
    /// Its owner shuffles it into their library.") declares its target on a
    /// `TargetOnly` node. With a face-up exiled card to choose there is no ETB
    /// whiff; with an empty exile zone the whiff stays.
    #[test]
    fn riftsweeper_etb_whiffs_only_without_an_exiled_card() {
        let execute = engine::parser::oracle_effect::parse_effect_chain(
            "Choose target face-up exiled card. Its owner shuffles it into their library.",
            AbilityKind::Spell,
        );
        assert!(
            matches!(execute.effect.as_ref(), Effect::TargetOnly { .. }),
            "reach guard: the root only declares the target"
        );

        let mut empty = make_state();
        let id = etb_creature(&mut empty, execute.clone());
        let score = pre_cast_score_for_spell(&empty, id);
        assert!(score <= -8.0, "expected the ETB whiff, got {score}");

        let mut with_card = make_state();
        let id = etb_creature(&mut with_card, execute);
        engine::game::zones::create_object(
            &mut with_card,
            engine::types::identifiers::CardId(9801),
            PlayerId(1),
            "Exiled Card".to_string(),
            Zone::Exile,
        );
        assert_eq!(pre_cast_score_for_spell(&with_card, id), 0.0);
    }

    /// Reach guards on the ETB whiff: a targeted +1/+1 ETB with no creature
    /// whiffs, and a placement after a Conjure keeps today's whiff
    /// (conservative default).
    #[test]
    fn targeted_and_conjure_etbs_keep_the_etb_whiff() {
        let targeted = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(TypedFilter::creature()),
            },
        );
        let conjure = effect_chain(
            AbilityKind::Spell,
            SubAbilityLink::ContinuationStep,
            vec![conjure_walker(), p1p1_on_last_created()],
        );
        for execute in [targeted, conjure] {
            let mut state = make_state();
            let id = etb_creature(&mut state, execute);
            let score = pre_cast_score_for_spell(&state, id);
            assert!(score <= -8.0, "expected the ETB whiff, got {score}");
        }
    }

    // CR 704.5j legend-rule entrant (issue #13266). Oracle text verbatim from MTGJSON.

    const GLARB: &str = "Deathtouch\nYou may look at the top card of your library any time.\n\
        You may play lands and cast spells with mana value 4 or greater from the top of your library.\n\
        {T}: Surveil 2.";
    const TRI_SENTINEL: &str = "Flying, menace, trample\n\
        When Tri-Sentinel enters, for each opponent, Tri-Sentinel deals 3 damage to up to one target creature that player controls.\n\
        Unearth {7} ({7}: Return this card from your graveyard to the battlefield. It gains haste. Exile it at the beginning of the next end step or if it would leave the battlefield. Unearth only as a sorcery.)";
    const TEMMET: &str = "At the beginning of combat on your turn, target creature token you control gets +1/+1 until end of turn and can't be blocked this turn.\n\
        Embalm {3}{W}{U} ({3}{W}{U}, Exile this card from your graveyard: Create a token that's a copy of it, except it's a white Zombie Human Cleric with no mana cost. Embalm only as a sorcery.)";
    const SAHEELI: &str = "Whenever you cast a noncreature spell, create a 1/1 colorless Servo artifact creature token.\n\
        [−2]: Target artifact you control becomes a copy of another target artifact or creature you control until end of turn, except it's an artifact in addition to its other types.";
    const OKO: &str = "[+1]: Put two +1/+1 counters on up to one target creature you control.\n\
        [0]: Until end of turn, Oko becomes a copy of target creature you control. Prevent all damage that would be dealt to him this turn.\n\
        [−7]: Until end of turn, each creature you control has base power and toughness 10/10 and gains trample.";
    const CAPTAIN_STORM: &str =
        "Whenever an artifact you control enters, put a +1/+1 counter on target Pirate you control.";
    const SEDRIS: &str = "Each creature card in your graveyard has unearth {2}{B}. ({2}{B}: Return the card to the battlefield. The creature gains haste. Exile it at the beginning of the next end step or if it would leave the battlefield. Unearth only as a sorcery.)";

    /// P0 holds priority in its own PreCombatMain with `mana` floating, on the board `setup` builds.
    fn legend_priority_state<T>(
        mana: &[ManaType],
        setup: impl FnOnce(&mut GameScenario) -> T,
    ) -> (GameState, T) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let built = setup(&mut scenario);
        scenario.with_mana_pool(
            PlayerId(0),
            mana.iter()
                .map(|&mana_type| ManaUnit::new(mana_type, ObjectId(0), false, vec![]))
                .collect(),
        );
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        (runner.state().clone(), built)
    }

    /// The index, in the engine's activation index space (printed abilities, then
    /// runtime-granted graveyard ones), of `source`'s activated ability that `pick` selects.
    fn legend_activation_index(
        state: &GameState,
        source: ObjectId,
        pick: impl Fn(&AbilityDefinition) -> bool,
    ) -> usize {
        engine::game::casting::activated_ability_definitions(state, source)
            .into_iter()
            .find_map(|(index, ability)| pick(&ability).then_some(index))
            .expect("the source has the activated ability")
    }

    /// The engine's offered candidate for `pick` among its legal actions (the legality reach-guard).
    fn offered_candidate(state: &GameState, pick: impl Fn(&GameAction) -> bool) -> CandidateAction {
        engine::ai_support::candidate_actions(state)
            .into_iter()
            .find(|candidate| pick(&candidate.action))
            .expect("the engine offers the action")
    }

    fn offered_activation(state: &GameState, source: ObjectId, index: usize) -> CandidateAction {
        offered_candidate(state, |action| {
            matches!(action, GameAction::ActivateAbility { source_id, ability_index, .. }
                if *source_id == source && *ability_index == index)
        })
    }

    fn anti_self_harm_registry_delta(state: &GameState, candidate: &CandidateAction) -> f64 {
        shared_registry_verdicts_for(state, candidate)
            .into_iter()
            .find_map(|(id, verdict)| (id == PolicyId::AntiSelfHarm).then(|| score_delta(&verdict)))
            .expect("AntiSelfHarm judges the candidate")
    }

    /// The registry-scaled legend-rule penalty: `wasted_cast_penalty` times AntiSelfHarm's activation.
    fn scaled_legend_penalty(state: &GameState) -> f64 {
        AiConfig::default().policy_penalties.wasted_cast_penalty
            * f64::from(
                turn_only(&DeckFeatures::default(), state).expect("AntiSelfHarm is always active"),
            )
    }

    fn assert_close(actual: f64, expected: f64, what: &str) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "{what}: expected {expected}, got {actual}"
        );
    }

    fn strip_legendary(state: &mut GameState, id: ObjectId) {
        let object = state.objects.get_mut(&id).unwrap();
        object
            .card_types
            .supertypes
            .retain(|s| *s != Supertype::Legendary);
        object
            .base_card_types
            .supertypes
            .retain(|s| *s != Supertype::Legendary);
    }

    fn is_root_change_zone_self(ability: &AbilityDefinition, to: Zone, transformed: bool) -> bool {
        matches!(
            &*ability.effect,
            Effect::ChangeZone {
                destination,
                target: TargetFilter::SelfRef,
                enter_transformed,
                ..
            } if *destination == to && *enter_transformed == transformed
        )
    }

    fn glarb_on_battlefield(scenario: &mut GameScenario) -> ObjectId {
        scenario
            .add_creature_from_oracle(PlayerId(0), "Glarb, Calamity's Augur", 2, 4, GLARB)
            .as_legendary()
            .id()
    }

    /// R1: Glarb's own `{T}: Surveil 2.` puts nothing onto the battlefield, so the legend rule
    /// never applies to it: the source matching itself is not a second same-name legend.
    #[test]
    fn a_legendary_permanents_own_activation_is_not_a_legend_rule_duplicate() {
        let (state, glarb) = legend_priority_state(&[], glarb_on_battlefield);
        let index = legend_activation_index(&state, glarb, |a| a.kind == AbilityKind::Activated);
        let candidate = offered_activation(&state, glarb, index);
        assert_eq!(
            anti_self_harm_registry_delta(&state, &candidate),
            0.0,
            "Glarb's surveil activation must not carry the legend-rule penalty"
        );
    }

    /// True when `ability` is an activated ability whose root walk transforms its own source
    /// (`Transform { SelfRef, Single }`): the parse-shape reach-guard of the self-transform rows.
    fn is_self_transform_activation(ability: &AbilityDefinition) -> bool {
        ability.kind == AbilityKind::Activated
            && collect_definition_effects_with(ability, ModeWalk::RootOnly)
                .iter()
                .any(|effect| {
                    matches!(
                        effect,
                        Effect::Transform {
                            target: TargetFilter::SelfRef,
                            scope: EffectScope::Single,
                        }
                    )
                })
    }

    /// Asserts `id` shows `name` as a legendary face (the board reach-guard for a transformed
    /// partner).
    fn assert_shows_legend(state: &GameState, id: ObjectId, name: &str) {
        let permanent = &state.objects[&id];
        assert_eq!(permanent.name, name);
        assert!(permanent
            .card_types
            .supertypes
            .contains(&Supertype::Legendary));
    }

    /// Asserts the face `id` does not show (its `back_face` slot) is the legendary `name`.
    fn assert_other_face_is_legend(state: &GameState, id: ObjectId, name: &str) {
        let other = state.objects[&id]
            .back_face
            .as_ref()
            .expect("the source stores its other face");
        assert_eq!(other.name, name);
        assert!(other.card_types.supertypes.contains(&Supertype::Legendary));
    }

    /// The second Kefka beside the Court Mage whose `{8}` the R2 rows judge.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum KefkaPartner {
        /// No second Kefka.
        None,
        /// A second Court Mage, transformed into Kefka, Ruler of Ruin.
        Ruler,
        /// That Ruler of Ruin, phased out, as Slip Out the Back's "It phases out." leaves it.
        PhasedOutRuler,
    }

    /// R2: real Kefka, Court Mage on P0's battlefield with 8 Islands for its `{8}`
    /// sacrifice-and-transform activation, beside `partner`; the AntiSelfHarm delta of the
    /// engine's offer of the activation, with the scaled legend penalty.
    fn kefka_transform_delta(partner: KefkaPartner) -> (f64, f64) {
        let db = crate::test_support::shared_integration_card_db();
        let (mut state, (kefka, partner_id)) = legend_priority_state(&[], |scenario| {
            for _ in 0..8 {
                scenario.add_basic_land(PlayerId(0), ManaColor::Blue);
            }
            let kefka =
                scenario.add_real_card(PlayerId(0), "Kefka, Court Mage", Zone::Battlefield, db);
            let partner_id = (partner != KefkaPartner::None).then(|| {
                scenario.add_real_card(PlayerId(0), "Kefka, Court Mage", Zone::Battlefield, db)
            });
            (kefka, partner_id)
        });
        if let Some(partner_id) = partner_id {
            // CR 701.27a: the engine's transform turns the second Court Mage into Ruler of Ruin.
            engine::game::transform::transform_permanent(&mut state, partner_id, &mut Vec::new())
                .unwrap();
            assert_shows_legend(&state, partner_id, "Kefka, Ruler of Ruin");
        }
        if let (KefkaPartner::PhasedOutRuler, Some(partner_id)) = (partner, partner_id) {
            // CR 702.26b: the engine's phase-out, the status Slip Out the Back's "It phases
            // out." sets.
            assert_eq!(
                engine::game::phasing::phase_out_object(
                    &mut state,
                    partner_id,
                    PhaseOutCause::Directly,
                    &mut Vec::new(),
                ),
                vec![partner_id]
            );
            // CR 702.26d: phasing doesn't move it, so the raw battlefield list still holds it.
            assert!(state.battlefield.contains(&partner_id));
            assert!(state.objects[&partner_id].is_phased_out());
            assert_shows_legend(&state, partner_id, "Kefka, Ruler of Ruin");
        }
        assert_other_face_is_legend(&state, kefka, "Kefka, Ruler of Ruin");
        let index = legend_activation_index(&state, kefka, is_self_transform_activation);
        let candidate = offered_activation(&state, kefka, index);
        (
            anti_self_harm_registry_delta(&state, &candidate),
            scaled_legend_penalty(&state),
        )
    }

    /// R2a: Kefka, Court Mage's `{8}` sacrifice-and-transform activation turns it into Kefka,
    /// Ruler of Ruin (CR 701.27a); with no other Ruler of Ruin controlled, the legend rule does
    /// not apply (CR 704.5j), so the AI keeps using the `{8}` (issue #13266).
    #[test]
    fn kefka_court_mages_transform_activation_is_not_a_legend_rule_duplicate() {
        let (delta, _) = kefka_transform_delta(KefkaPartner::None);
        assert_eq!(
            delta, 0.0,
            "Kefka's transform activation must not carry the legend-rule penalty"
        );
    }

    /// R2b: the same activation beside a controlled Kefka, Ruler of Ruin: the transform makes a
    /// second Ruler of Ruin, the same permanent under its other face (CR 701.27a + CR 701.27c),
    /// so the legend rule puts one into the graveyard (CR 704.5j).
    #[test]
    fn kefka_transforming_beside_a_controlled_ruler_of_ruin_is_a_legend_rule_duplicate() {
        let (delta, penalty) = kefka_transform_delta(KefkaPartner::Ruler);
        assert!(
            delta < 0.0,
            "the self-transform into a controlled legend is penalised"
        );
        assert_close(delta, penalty, "Kefka transforming beside Ruler of Ruin");
    }

    /// R2f: the same activation beside a Kefka, Ruler of Ruin that Slip Out the Back ("Put a
    /// +1/+1 counter on target creature. It phases out. (Treat it and anything attached to it
    /// as though they don't exist until its controller's next turn.)") phased out. A phased-out
    /// permanent is treated as though it does not exist (CR 702.26b), and the legend-rule SBA
    /// compares only the phased-in battlefield, so the transform makes no duplicate
    /// (CR 704.5j).
    #[test]
    fn kefka_transforming_beside_a_phased_out_ruler_of_ruin_is_not_a_duplicate() {
        let (delta, _) = kefka_transform_delta(KefkaPartner::PhasedOutRuler);
        assert_eq!(
            delta, 0.0,
            "a phased-out Ruler of Ruin is no legend-rule partner"
        );
    }

    /// R2c/R2d: real Aclazotz, Deepest Betrayal on P0's battlefield, transformed into Temple of
    /// the Dead, with {2}{B} floating and empty hands (so "a player has one or fewer cards in
    /// hand" holds), beside a second, front-face Aclazotz when `partner`; the AntiSelfHarm
    /// delta of the engine's offer of the Temple's transform, with the scaled legend penalty.
    fn temple_transform_delta(partner: bool) -> (f64, f64) {
        let db = crate::test_support::shared_integration_card_db();
        let (mut state, temple) = legend_priority_state(
            &[ManaType::Black, ManaType::Colorless, ManaType::Colorless],
            |scenario| {
                let temple = scenario.add_real_card(
                    PlayerId(0),
                    "Aclazotz, Deepest Betrayal",
                    Zone::Battlefield,
                    db,
                );
                if partner {
                    scenario.add_real_card(
                        PlayerId(0),
                        "Aclazotz, Deepest Betrayal",
                        Zone::Battlefield,
                        db,
                    );
                }
                temple
            },
        );
        // CR 701.27a: the engine's transform turns this Aclazotz into Temple of the Dead.
        engine::game::transform::transform_permanent(&mut state, temple, &mut Vec::new()).unwrap();
        let shown = &state.objects[&temple];
        assert_eq!(shown.name, "Temple of the Dead");
        assert!(!shown.card_types.supertypes.contains(&Supertype::Legendary));
        // The slot holds the front face once transformed (back → front).
        assert_other_face_is_legend(&state, temple, "Aclazotz, Deepest Betrayal");
        let index = legend_activation_index(&state, temple, is_self_transform_activation);
        let candidate = offered_activation(&state, temple, index);
        (
            anti_self_harm_registry_delta(&state, &candidate),
            scaled_legend_penalty(&state),
        )
    }

    /// R2c: Temple of the Dead transforms back to its front face, Aclazotz, Deepest Betrayal
    /// (CR 701.27a), beside a controlled Aclazotz: a legend-rule duplicate (CR 704.5j).
    #[test]
    fn temple_of_the_dead_transforming_beside_a_controlled_aclazotz_is_a_legend_rule_duplicate() {
        let (delta, penalty) = temple_transform_delta(true);
        assert!(
            delta < 0.0,
            "the back-to-front transform into a controlled legend is penalised"
        );
        assert_close(
            delta,
            penalty,
            "Temple of the Dead transforming beside Aclazotz",
        );
    }

    /// R2d: the same transform with no other Aclazotz controlled is no duplicate (CR 704.5j).
    #[test]
    fn temple_of_the_dead_transforming_with_no_other_aclazotz_is_not_a_duplicate() {
        let (delta, _) = temple_transform_delta(false);
        assert_eq!(delta, 0.0, "no other Aclazotz is controlled");
    }

    /// R2e: Azor's Gateway transforms only "if cards with five or more different mana values
    /// are exiled", decided at resolution (CR 608.2c), so its activation is not judged: a
    /// controlled Sanctum of the Sun (a second Gateway, transformed) changes nothing.
    #[test]
    fn azors_gateways_conditional_transform_is_not_judged() {
        let db = crate::test_support::shared_integration_card_db();
        let gateway_delta = |sanctum: bool| {
            let (mut state, (gateway, partner)) =
                legend_priority_state(&[ManaType::Colorless], |scenario| {
                    for _ in 0..2 {
                        scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Library, db);
                    }
                    let gateway = scenario.add_real_card(
                        PlayerId(0),
                        "Azor's Gateway",
                        Zone::Battlefield,
                        db,
                    );
                    let partner = sanctum.then(|| {
                        scenario.add_real_card(PlayerId(0), "Azor's Gateway", Zone::Battlefield, db)
                    });
                    (gateway, partner)
                });
            if let Some(partner) = partner {
                // CR 701.27a: the engine's transform turns the second Gateway into the Sanctum.
                engine::game::transform::transform_permanent(&mut state, partner, &mut Vec::new())
                    .unwrap();
                assert_shows_legend(&state, partner, "Sanctum of the Sun");
            }
            assert_other_face_is_legend(&state, gateway, "Sanctum of the Sun");
            let index = legend_activation_index(&state, gateway, |a| {
                is_self_transform_activation(a)
                    // Node reach-guard: the Transform node carries its own condition.
                    && collect_scoped_nodes(a, AbilityScope::Unconditional)
                        .iter()
                        .any(|node| {
                            matches!(
                                &*node.effect,
                                Effect::Transform {
                                    target: TargetFilter::SelfRef,
                                    scope: EffectScope::Single,
                                }
                            ) && node.condition.is_some()
                        })
            });
            let candidate = offered_activation(&state, gateway, index);
            anti_self_harm_registry_delta(&state, &candidate)
        };
        assert_eq!(
            gateway_delta(true),
            gateway_delta(false),
            "the conditional transform is not judged"
        );
    }

    /// True when `ability` is an activated ability whose root exiles its source and whose
    /// next node returns `returned` to the battlefield transformed with no controller of its
    /// own (the parse drops "under its owner's control"): the parse-shape reach-guard of the
    /// exile-and-return-transformed rows.
    fn is_exile_then_return_transformed(
        ability: &AbilityDefinition,
        returned: &TargetFilter,
    ) -> bool {
        ability.kind == AbilityKind::Activated
            && is_root_change_zone_self(ability, Zone::Exile, false)
            && ability.sub_ability.as_deref().is_some_and(|sub| {
                matches!(
                    &*sub.effect,
                    Effect::ChangeZone {
                        destination: Zone::Battlefield,
                        target,
                        enter_transformed: true,
                        enters_under: None,
                        ..
                    } if target == returned
                )
            })
    }

    /// R4: real `front` on the battlefield, owned by `owner` and controlled by P0, with `mana`
    /// floating for its activation that exiles it and returns it transformed, beside a second
    /// P0 `front` transformed into `back` when `partner`; the AntiSelfHarm delta of the engine's
    /// offer of the activation, with the scaled legend penalty.
    fn returned_transformed_delta(
        front: &str,
        back: &str,
        returned: TargetFilter,
        mana: &[ManaType],
        partner: bool,
        owner: PlayerId,
    ) -> (f64, f64) {
        let db = crate::test_support::shared_integration_card_db();
        let (mut state, (source, other)) = legend_priority_state(mana, |scenario| {
            let source = scenario.add_real_card(owner, front, Zone::Battlefield, db);
            let other =
                partner.then(|| scenario.add_real_card(PlayerId(0), front, Zone::Battlefield, db));
            (source, other)
        });
        state.objects.get_mut(&source).unwrap().controller = PlayerId(0);
        if let Some(other) = other {
            // CR 701.27a: the engine's transform turns the second card over to its back face.
            engine::game::transform::transform_permanent(&mut state, other, &mut Vec::new())
                .unwrap();
            assert_shows_legend(&state, other, back);
        }
        assert_shows_legend(&state, source, front);
        assert_other_face_is_legend(&state, source, back);
        let index = legend_activation_index(&state, source, |a| {
            is_exile_then_return_transformed(a, &returned)
        });
        let candidate = offered_activation(&state, source, index);
        (
            anti_self_harm_registry_delta(&state, &candidate),
            scaled_legend_penalty(&state),
        )
    }

    const TERRA_TRANCE_MANA: [ManaType; 6] = [
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ];

    const BOLAS_RETURN_MANA: [ManaType; 7] = [
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ];

    fn terra_trance_delta(partner: bool, owner: PlayerId) -> (f64, f64) {
        returned_transformed_delta(
            "Terra, Magical Adept",
            "Esper Terra",
            TargetFilter::SelfRef,
            &TERRA_TRANCE_MANA,
            partner,
            owner,
        )
    }

    fn bolas_return_delta(partner: bool) -> (f64, f64) {
        returned_transformed_delta(
            "Nicol Bolas, the Ravager",
            "Nicol Bolas, the Arisen",
            TargetFilter::ParentTarget,
            &BOLAS_RETURN_MANA,
            partner,
            PlayerId(0),
        )
    }

    /// R4a: Terra, Magical Adept's Trance exiles Terra and returns it transformed: a new object
    /// (CR 400.7) that enters back face up as Esper Terra (CR 712.11a). Beside a controlled
    /// Esper Terra that is a second legend with that name, so the legend rule puts one into the
    /// graveyard (CR 704.5j).
    #[test]
    fn terras_trance_beside_a_controlled_esper_terra_is_a_legend_rule_duplicate() {
        let (delta, penalty) = terra_trance_delta(true, PlayerId(0));
        assert!(
            delta < 0.0,
            "the return transformed into a controlled legend is penalised"
        );
        assert_close(delta, penalty, "Terra's Trance beside Esper Terra");
    }

    /// R4b: with no other Esper Terra controlled, the Trance makes no duplicate (CR 704.5j).
    #[test]
    fn terras_trance_with_no_other_esper_terra_is_not_a_duplicate() {
        let (delta, _) = terra_trance_delta(false, PlayerId(0));
        assert_eq!(delta, 0.0, "no other Esper Terra is controlled");
    }

    /// R4c: Nicol Bolas, the Ravager's `{4}{U}{B}{R}` exiles him, then returns "him" — the card
    /// its parent exiled, the ability's source (CR 608.2c) — transformed, as Nicol Bolas, the
    /// Arisen (CR 400.7 + CR 712.11a). Beside a controlled Arisen that is a legend-rule
    /// duplicate (CR 704.5j).
    #[test]
    fn nicol_bolas_returning_beside_a_controlled_arisen_is_a_legend_rule_duplicate() {
        let (delta, penalty) = bolas_return_delta(true);
        assert!(
            delta < 0.0,
            "the exiled source returned transformed into a controlled legend is penalised"
        );
        assert_close(delta, penalty, "Nicol Bolas returning beside the Arisen");
    }

    /// R4d: with no other Arisen controlled, the return makes no duplicate (CR 704.5j).
    #[test]
    fn nicol_bolas_returning_with_no_other_arisen_is_not_a_duplicate() {
        let (delta, _) = bolas_return_delta(false);
        assert_eq!(delta, 0.0, "no other Nicol Bolas, the Arisen is controlled");
    }

    /// The token-copy board: real `front` cards A and B on P0's battlefield, A transformed to
    /// `back` (CR 701.27a). P0 casts real Cackling Counterpart ("Create a token that's a copy
    /// of target creature you control.") on B; the token and B share a legendary name, so the
    /// legend rule (CR 704.5j) has P0 keep the token when `keep_token`, else B. Then `refill`
    /// floats for the kept permanent's activation and P0 holds priority. Returns the state, A
    /// and the kept permanent.
    fn counterpart_token_board(
        front: &str,
        back: &str,
        refill: &[ManaType],
        keep_token: bool,
    ) -> (GameState, ObjectId, ObjectId) {
        let db = crate::test_support::shared_integration_card_db();
        let (mut state, (a, b, counterpart)) = legend_priority_state(
            &[ManaType::Blue, ManaType::Blue, ManaType::Colorless],
            |scenario| {
                let a = scenario.add_real_card(PlayerId(0), front, Zone::Battlefield, db);
                let b = scenario.add_real_card(PlayerId(0), front, Zone::Battlefield, db);
                let counterpart =
                    scenario.add_real_card(PlayerId(0), "Cackling Counterpart", Zone::Hand, db);
                (a, b, counterpart)
            },
        );
        engine::game::transform::transform_permanent(&mut state, a, &mut Vec::new()).unwrap();
        assert_shows_legend(&state, a, back);
        let mut runner = GameRunner::from_state(state);
        runner.cast(counterpart).target_object(b).resolve();
        let state = runner.state();
        let token = state
            .battlefield
            .iter()
            .copied()
            .find(|id| state.objects[id].is_token && state.objects[id].name == front)
            .expect("Cackling Counterpart creates a token copy of B");
        // CR 704.5j: the token and B are two legends named `front`, so P0 keeps one.
        let WaitingFor::ChooseLegend {
            player, candidates, ..
        } = &state.waiting_for
        else {
            panic!(
                "the legend rule asks which {front} to keep: {:?}",
                state.waiting_for
            );
        };
        assert_eq!(*player, PlayerId(0));
        assert!(candidates.contains(&token) && candidates.contains(&b));
        let (kept, lost) = if keep_token { (token, b) } else { (b, token) };
        runner
            .act(GameAction::ChooseLegend { keep: kept })
            .expect("the engine takes the legend choice");
        runner.advance_until_stack_empty();
        let mut state = runner.state().clone();
        assert!(state.stack.is_empty());
        assert!(state.battlefield.contains(&kept) && !state.battlefield.contains(&lost));
        if keep_token {
            assert_eq!(state.objects[&b].zone, Zone::Graveyard);
        }
        for &mana_type in refill {
            state.add_mana_to_pool(
                PlayerId(0),
                ManaUnit::new(mana_type, ObjectId(0), false, vec![]),
            );
        }
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        (state, a, kept)
    }

    /// R4g: a Cackling Counterpart token copy of Nicol Bolas, the Ravager is a double-faced
    /// token (CR 707.8a), but his `{4}{U}{B}{R}` ("Exile Nicol Bolas, then return him to the
    /// battlefield transformed under his owner's control.") only exiles it: a token that has
    /// left the battlefield can't come back onto it (CR 111.8: "A token that has left the
    /// battlefield can't move to another zone or come back onto the battlefield."). Nothing
    /// enters, so a controlled Arisen is no duplicate (CR 704.5j).
    #[test]
    fn a_token_copy_of_nicol_bolas_cannot_return_beside_a_controlled_arisen() {
        let (state, arisen, token) = counterpart_token_board(
            "Nicol Bolas, the Ravager",
            "Nicol Bolas, the Arisen",
            &BOLAS_RETURN_MANA,
            true,
        );
        assert!(state.objects[&token].is_token);
        assert_shows_legend(&state, token, "Nicol Bolas, the Ravager");
        assert_other_face_is_legend(&state, token, "Nicol Bolas, the Arisen");
        assert_shows_legend(&state, arisen, "Nicol Bolas, the Arisen");
        let index = legend_activation_index(&state, token, |a| {
            is_exile_then_return_transformed(a, &TargetFilter::ParentTarget)
        });
        let candidate = offered_activation(&state, token, index);
        assert_eq!(
            anti_self_harm_registry_delta(&state, &candidate),
            0.0,
            "the token copy stays in exile, so nothing enters beside the Arisen"
        );
    }

    /// R4h: on the same board the legend choice keeps the card B instead: the card returns
    /// transformed (CR 400.7 + CR 712.11a) beside the controlled Arisen, a duplicate
    /// (CR 704.5j).
    #[test]
    fn the_card_nicol_bolas_beside_the_token_path_is_still_penalised() {
        let (state, arisen, card) = counterpart_token_board(
            "Nicol Bolas, the Ravager",
            "Nicol Bolas, the Arisen",
            &BOLAS_RETURN_MANA,
            false,
        );
        assert!(!state.objects[&card].is_token);
        assert_shows_legend(&state, card, "Nicol Bolas, the Ravager");
        assert_shows_legend(&state, arisen, "Nicol Bolas, the Arisen");
        let index = legend_activation_index(&state, card, |a| {
            is_exile_then_return_transformed(a, &TargetFilter::ParentTarget)
        });
        let candidate = offered_activation(&state, card, index);
        let delta = anti_self_harm_registry_delta(&state, &candidate);
        assert!(delta < 0.0, "the card returns beside the Arisen");
        assert_close(
            delta,
            scaled_legend_penalty(&state),
            "the card Nicol Bolas returning beside the Arisen",
        );
    }

    /// R2g: a Cackling Counterpart token copy of Kefka, Court Mage is a double-faced token
    /// (CR 707.8a) and can transform (CR 701.27a; the Court Mage ruling: "It can transform if
    /// instructed to do so."), so its `{8}` ("… Transform Kefka.") makes a second Kefka, Ruler
    /// of Ruin beside a controlled one (CR 704.5j).
    #[test]
    fn a_token_copy_of_kefka_transforming_beside_a_ruler_of_ruin_is_a_duplicate() {
        let (state, ruler, token) = counterpart_token_board(
            "Kefka, Court Mage",
            "Kefka, Ruler of Ruin",
            &[ManaType::Colorless; 8],
            true,
        );
        assert!(state.objects[&token].is_token);
        assert_other_face_is_legend(&state, token, "Kefka, Ruler of Ruin");
        assert_shows_legend(&state, ruler, "Kefka, Ruler of Ruin");
        let index = legend_activation_index(&state, token, is_self_transform_activation);
        let candidate = offered_activation(&state, token, index);
        let delta = anti_self_harm_registry_delta(&state, &candidate);
        assert!(delta < 0.0, "the token transforms into a controlled legend");
        assert_close(
            delta,
            scaled_legend_penalty(&state),
            "a token Kefka transforming beside Ruler of Ruin",
        );
    }

    /// R4e: an opponent-owned Terra the AI controls returns "under its owner's control"
    /// (CR 110.2), so the Esper Terra that enters is the opponent's and the AI's own Esper
    /// Terra is no duplicate (CR 704.5j).
    #[test]
    fn an_opponent_owned_terras_trance_returns_it_to_its_owner() {
        let (delta, _) = terra_trance_delta(true, PlayerId(1));
        assert_eq!(delta, 0.0, "the returned Esper Terra is its owner's");
    }

    /// R4f: Jace, Vryn's Prodigy exiles and returns himself only "if there are five or more
    /// cards in your graveyard", decided at resolution (CR 608.2c), so the activation is not
    /// judged: a controlled Jace, Telepath Unbound changes nothing.
    #[test]
    fn jace_vryns_prodigys_conditional_return_is_not_judged() {
        let db = crate::test_support::shared_integration_card_db();
        let jace_delta = |telepath: bool| {
            let (mut state, (jace, partner)) = legend_priority_state(&[], |scenario| {
                scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Library, db);
                let jace = scenario.add_real_card(
                    PlayerId(0),
                    "Jace, Vryn's Prodigy",
                    Zone::Battlefield,
                    db,
                );
                let partner = telepath.then(|| {
                    scenario.add_real_card(
                        PlayerId(0),
                        "Jace, Vryn's Prodigy",
                        Zone::Battlefield,
                        db,
                    )
                });
                (jace, partner)
            });
            if let Some(partner) = partner {
                // CR 701.27a: the engine's transform turns the second Jace into the Telepath.
                engine::game::transform::transform_permanent(&mut state, partner, &mut Vec::new())
                    .unwrap();
                assert_shows_legend(&state, partner, "Jace, Telepath Unbound");
            }
            assert_other_face_is_legend(&state, jace, "Jace, Telepath Unbound");
            let index = legend_activation_index(&state, jace, |a| {
                a.kind == AbilityKind::Activated
                    // Node reach-guard: the ParentTarget return transformed carries its own
                    // condition.
                    && collect_scoped_nodes(a, AbilityScope::Unconditional)
                        .iter()
                        .any(|node| {
                            matches!(
                                &*node.effect,
                                Effect::ChangeZone {
                                    destination: Zone::Battlefield,
                                    target: TargetFilter::ParentTarget,
                                    enter_transformed: true,
                                    ..
                                }
                            ) && node.condition.is_some()
                        })
            });
            let candidate = offered_activation(&state, jace, index);
            anti_self_harm_registry_delta(&state, &candidate)
        };
        assert_eq!(
            jace_delta(true),
            jace_delta(false),
            "the conditional return is not judged"
        );
    }

    /// R3: casting a second Glarb while one is on the battlefield is still a wasted card
    /// (CR 608.3a + CR 704.5j); with no Glarb on the battlefield the cast is unpenalised.
    #[test]
    fn casting_a_second_copy_of_a_controlled_legend_is_still_penalised() {
        let cast_delta = |controls_glarb: bool| {
            let (state, spell) = legend_priority_state(
                &[ManaType::Black, ManaType::Green, ManaType::Blue],
                |scenario| {
                    if controls_glarb {
                        glarb_on_battlefield(scenario);
                    }
                    scenario
                        .add_creature_to_hand_from_oracle(
                            PlayerId(0),
                            "Glarb, Calamity's Augur",
                            2,
                            4,
                            GLARB,
                        )
                        .as_legendary()
                        .with_mana_cost(ManaCost::Cost {
                            generic: 0,
                            shards: vec![
                                ManaCostShard::Black,
                                ManaCostShard::Green,
                                ManaCostShard::Blue,
                            ],
                        })
                        .id()
                },
            );
            let candidate = offered_candidate(
                &state,
                |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
            );
            (
                anti_self_harm_registry_delta(&state, &candidate),
                scaled_legend_penalty(&state),
            )
        };
        let (duplicate, penalty) = cast_delta(true);
        assert!(duplicate < 0.0, "a duplicate legend cast is penalised");
        assert_close(duplicate, penalty, "duplicate Glarb cast");
        let (first, _) = cast_delta(false);
        assert_eq!(first, 0.0, "the first Glarb cast is not penalised");
    }

    /// R4: Boseiju's Channel ability is activated from hand and puts nothing onto the
    /// battlefield, so a Boseiju already on the battlefield is no collision partner.
    #[test]
    fn channeling_a_legend_from_hand_is_not_a_legend_rule_duplicate() {
        let db = crate::test_support::shared_integration_card_db();
        // {1}{G} pays the Channel cost.
        let (state, hand_boseiju) =
            legend_priority_state(&[ManaType::Green, ManaType::Colorless], |scenario| {
                scenario.add_real_card(PlayerId(0), "Boseiju, Who Endures", Zone::Battlefield, db);
                scenario.add_real_card(PlayerId(1), "Sol Ring", Zone::Battlefield, db);
                scenario.add_real_card(PlayerId(0), "Boseiju, Who Endures", Zone::Hand, db)
            });
        let index = legend_activation_index(&state, hand_boseiju, |a| {
            a.activation_zone == Some(Zone::Hand)
        });
        let candidate = offered_activation(&state, hand_boseiju, index);
        assert_eq!(
            anti_self_harm_registry_delta(&state, &candidate),
            0.0,
            "channeling Boseiju is not a legend duplicate"
        );
    }

    /// Runs `judge` on a root `PolicyContext` for `candidate`, built as the Niko row builds it.
    fn with_root_ctx<R>(
        state: &GameState,
        candidate: &CandidateAction,
        judge: impl FnOnce(&PolicyContext<'_>) -> R,
    ) -> R {
        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: engine::ai_support::candidate_actions(state),
        };
        let context = crate::context::AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        judge(&ctx)
    }

    /// T7: `PolicyContext::activated_ability_slot` reads the R4 board's printed Channel slot in
    /// place, and resolves the R12 board's Sedris-granted unearth through the engine's
    /// activation index space. Both equal `effective_activated_ability`.
    #[test]
    fn activated_ability_slot_borrows_a_printed_slot_and_resolves_a_granted_one() {
        let db = crate::test_support::shared_integration_card_db();
        let (state, hand_boseiju) =
            legend_priority_state(&[ManaType::Green, ManaType::Colorless], |scenario| {
                scenario.add_real_card(PlayerId(0), "Boseiju, Who Endures", Zone::Battlefield, db);
                scenario.add_real_card(PlayerId(1), "Sol Ring", Zone::Battlefield, db);
                scenario.add_real_card(PlayerId(0), "Boseiju, Who Endures", Zone::Hand, db)
            });
        let index = legend_activation_index(&state, hand_boseiju, |a| {
            a.activation_zone == Some(Zone::Hand)
        });
        let channel = offered_activation(&state, hand_boseiju, index);
        with_root_ctx(&state, &channel, |ctx| {
            let slot = ctx.activated_ability_slot();
            assert!(
                matches!(slot, Some(std::borrow::Cow::Borrowed(_))),
                "a printed slot is read in place"
            );
            assert_eq!(slot.as_deref(), ctx.effective_activated_ability().as_ref());
        });

        let (state, glarb_card) = legend_priority_state(&[ManaType::Black; 3], |scenario| {
            scenario
                .add_creature_from_oracle(PlayerId(0), "Sedris, the Traitor King", 5, 5, SEDRIS)
                .as_legendary();
            glarb_on_battlefield(scenario);
            scenario
                .add_creature_to_graveyard(PlayerId(0), "Glarb, Calamity's Augur", 2, 4)
                .from_oracle_text(GLARB)
                .as_legendary()
                .id()
        });
        let printed = state.objects[&glarb_card].abilities.len();
        let index = legend_activation_index(&state, glarb_card, |a| {
            is_root_change_zone_self(a, Zone::Battlefield, false)
        });
        assert!(index >= printed, "the unearth is runtime-granted");
        let unearth = offered_activation(&state, glarb_card, index);
        with_root_ctx(&state, &unearth, |ctx| {
            let slot = ctx.activated_ability_slot();
            assert!(
                matches!(slot, Some(std::borrow::Cow::Owned(_))),
                "a granted slot comes from the engine's enumeration"
            );
            assert!(slot.is_some());
            assert_eq!(slot.as_deref(), ctx.effective_activated_ability().as_ref());
        });
    }

    /// `judge` applied to the engine's offer of `source`'s `pick` activation, with and without
    /// its Legendary supertype.
    fn judge_legendary_and_nonlegendary<T, R>(
        mana: &[ManaType],
        setup: impl Fn(&mut GameScenario) -> T,
        source: impl Fn(&T) -> ObjectId,
        pick: impl Fn(&AbilityDefinition) -> bool,
        judge: impl Fn(&GameState, &CandidateAction) -> R,
    ) -> (R, R) {
        let (legendary, built) = legend_priority_state(mana, &setup);
        let id = source(&built);
        let index = legend_activation_index(&legendary, id, &pick);
        let mut nonlegendary = legendary.clone();
        strip_legendary(&mut nonlegendary, id);
        let judged = |state: &GameState| judge(state, &offered_activation(state, id, index));
        (judged(&legendary), judged(&nonlegendary))
    }

    /// The AntiSelfHarm verdict on the engine's offer of `source`'s `pick` activation, with and
    /// without its Legendary supertype: `Ok(delta)` for a score, `Err(kind)` for a rejection.
    fn legendary_and_nonlegendary_verdicts<T>(
        mana: &[ManaType],
        setup: impl Fn(&mut GameScenario) -> T,
        source: impl Fn(&T) -> ObjectId,
        pick: impl Fn(&AbilityDefinition) -> bool,
    ) -> (Result<f64, &'static str>, Result<f64, &'static str>) {
        judge_legendary_and_nonlegendary(mana, setup, source, pick, |state, candidate| {
            let verdict = shared_registry_verdicts_for(state, candidate)
                .into_iter()
                .find_map(|(id, verdict)| (id == PolicyId::AntiSelfHarm).then_some(verdict))
                .expect("AntiSelfHarm judges the candidate");
            match reject_kind(&verdict) {
                Some(kind) => Err(kind),
                None => Ok(score_delta(&verdict)),
            }
        })
    }

    /// AntiSelfHarm's unclamped pre-rejection score (the `score_pre_cast` contribution for a
    /// cast or activation), which a rejection verdict would otherwise hide.
    fn anti_self_harm_pre_rejection_score(state: &GameState, candidate: &CandidateAction) -> f64 {
        let config = AiConfig::default();
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: engine::ai_support::candidate_actions(state),
        };
        let context = crate::context::AiContext::empty(&config.weights);
        AntiSelfHarmPolicy.score(&PolicyContext {
            state,
            decision: &decision,
            candidate,
            ai_player: PlayerId(0),
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        })
    }

    /// R5: Sheoldred's `{4}{B}` exile-and-return-transformed is a battlefield self-blink; the
    /// returned permanent is a new object (CR 400.7) that never coexists with itself.
    #[test]
    fn a_legends_battlefield_self_blink_is_not_a_legend_rule_duplicate() {
        let db = crate::test_support::shared_integration_card_db();
        // Reach-guard on the parse shape: a root exile of SelfRef, then a SelfRef return
        // transformed (`legend_activation_index` panics if no ability has this shape).
        let blink = |a: &AbilityDefinition| {
            is_root_change_zone_self(a, Zone::Exile, false)
                && a.sub_ability
                    .as_ref()
                    .is_some_and(|sub| is_root_change_zone_self(sub, Zone::Battlefield, true))
        };
        // {4}{B} pays the cost; an opponent with eight graveyard cards meets the restriction.
        let (legendary, nonlegendary) = legendary_and_nonlegendary_verdicts(
            &[
                ManaType::Black,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
            |scenario| {
                for _ in 0..8 {
                    scenario.add_real_card(PlayerId(1), "Grizzly Bears", Zone::Graveyard, db);
                }
                scenario.add_real_card(PlayerId(0), "Sheoldred", Zone::Battlefield, db)
            },
            |id| *id,
            blink,
        );
        assert_eq!(
            legendary, nonlegendary,
            "Sheoldred's self-blink scores as if she were not legendary"
        );
        assert_eq!(
            legendary,
            Ok(0.0),
            "Sheoldred's self-blink is not penalised"
        );
    }

    /// R5c: Stenn's delayed self-blink returns at the next end step; it is not a legend duplicate.
    #[test]
    fn a_legends_delayed_self_blink_is_not_a_legend_rule_duplicate() {
        let db = crate::test_support::shared_integration_card_db();
        let blink = |a: &AbilityDefinition| {
            a.kind == AbilityKind::Activated && is_root_change_zone_self(a, Zone::Exile, false)
        };
        let mana = [ManaType::White, ManaType::Blue, ManaType::Colorless];
        let stenn = |scenario: &mut GameScenario| {
            scenario.add_real_card(
                PlayerId(0),
                "Stenn, Paranoid Partisan",
                Zone::Battlefield,
                db,
            )
        };
        let (legendary, nonlegendary) =
            legendary_and_nonlegendary_verdicts(&mana, stenn, |id| *id, blink);
        assert_eq!(
            legendary, nonlegendary,
            "Stenn's delayed self-blink is judged as if he were not legendary"
        );
        // The verdict above is a rejection either way, which hides the legend-rule penalty;
        // compare the pre-rejection score, where that penalty would land.
        let (legendary, nonlegendary) = judge_legendary_and_nonlegendary(
            &mana,
            stenn,
            |id| *id,
            blink,
            anti_self_harm_pre_rejection_score,
        );
        assert_eq!(
            legendary, nonlegendary,
            "Stenn's delayed self-blink scores as if he were not legendary"
        );
        assert_eq!(
            legendary, 0.0,
            "Stenn's delayed self-blink is not penalised"
        );
    }

    /// A legend `oracle` card on P0's battlefield (when `controls_one`) and in P0's graveyard,
    /// with `mana` floating and, when `opposing` names one, that real card on P1's
    /// battlefield: the AntiSelfHarm delta of the engine's offer of the graveyard card's
    /// graveyard-zone activation, and the scaled legend penalty.
    #[allow(clippy::too_many_arguments)]
    fn graveyard_legend_activation_delta(
        name: &str,
        (power, toughness): (i32, i32),
        keywords: &[&str],
        oracle: &str,
        mana: &[ManaType],
        controls_one: bool,
        opposing: Option<&str>,
        pick: impl Fn(&AbilityDefinition) -> bool,
    ) -> (f64, f64) {
        let db = crate::test_support::shared_integration_card_db();
        let (state, graveyard_card) = legend_priority_state(mana, |scenario| {
            if let Some(opposing) = opposing {
                scenario.add_real_card(PlayerId(1), opposing, Zone::Battlefield, db);
            }
            if controls_one {
                scenario
                    .add_creature(PlayerId(0), name, power, toughness)
                    .from_oracle_text_with_keywords(keywords, oracle)
                    .as_legendary();
            }
            scenario
                .add_creature_to_graveyard(PlayerId(0), name, power, toughness)
                .from_oracle_text_with_keywords(keywords, oracle)
                .as_legendary()
                .id()
        });
        let index = legend_activation_index(&state, graveyard_card, |a| {
            a.activation_zone == Some(Zone::Graveyard) && pick(a)
        });
        let candidate = offered_activation(&state, graveyard_card, index);
        (
            anti_self_harm_registry_delta(&state, &candidate),
            scaled_legend_penalty(&state),
        )
    }

    /// R5b: unearthing Tri-Sentinel (CR 702.84a) while another Tri-Sentinel is on the
    /// battlefield puts a second same-name legend onto it (CR 704.5j).
    #[test]
    fn unearthing_a_controlled_legend_is_a_legend_rule_duplicate() {
        let unearth = |controls_one| {
            graveyard_legend_activation_delta(
                "Tri-Sentinel, Act of Vengeance",
                (7, 7),
                &["Flying", "Menace", "Trample", "Unearth"],
                TRI_SENTINEL,
                &[ManaType::Colorless; 7],
                controls_one,
                None,
                |a| is_root_change_zone_self(a, Zone::Battlefield, false),
            )
        };
        let (duplicate, penalty) = unearth(true);
        assert_close(duplicate, penalty, "unearthing a duplicate legend");
        assert_eq!(unearth(false).0, 0.0, "unearthing the only Tri-Sentinel");
    }

    /// T5: the R5b unearth under an opposing Containment Priest ("If a nontoken creature would
    /// enter and it wasn't cast, exile it instead."). The graveyard card was not cast, so the
    /// entry is replaced and never happens (CR 614.6): no second Tri-Sentinel enters.
    #[test]
    fn unearthing_a_controlled_legend_under_an_opposing_containment_priest_is_not_a_duplicate() {
        let (delta, penalty) = graveyard_legend_activation_delta(
            "Tri-Sentinel, Act of Vengeance",
            (7, 7),
            &["Flying", "Menace", "Trample", "Unearth"],
            TRI_SENTINEL,
            &[ManaType::Colorless; 7],
            true,
            Some("Containment Priest"),
            |a| is_root_change_zone_self(a, Zone::Battlefield, false),
        );
        assert!(penalty < 0.0, "the legend penalty is live on this board");
        assert_eq!(delta, 0.0, "the unearthed Tri-Sentinel is exiled instead");
    }

    /// R6: embalming Temmet makes a legendary token copy of it (CR 702.128a + CR 707.2).
    #[test]
    fn embalming_a_controlled_legend_is_a_legend_rule_duplicate() {
        let embalm = |controls_one| {
            graveyard_legend_activation_delta(
                "Temmet, Vizier of Naktamun",
                (2, 2),
                &["Embalm"],
                TEMMET,
                &[
                    ManaType::White,
                    ManaType::Blue,
                    ManaType::Colorless,
                    ManaType::Colorless,
                    ManaType::Colorless,
                ],
                controls_one,
                None,
                |a| {
                    matches!(
                        &*a.effect,
                        Effect::CopyTokenOf {
                            target: TargetFilter::SelfRef,
                            ..
                        }
                    )
                },
            )
        };
        let (duplicate, penalty) = embalm(true);
        assert_close(duplicate, penalty, "embalming a duplicate legend");
        assert_eq!(embalm(false).0, 0.0, "embalming the only Temmet");
    }

    /// T6: the R6 embalm under an opposing Containment Priest ("If a nontoken creature would
    /// enter and it wasn't cast, exile it instead."). An Embalm token is a token
    /// (CR 702.128a), so Priest does not apply and the token copy still collides (CR 704.5j).
    #[test]
    fn embalming_a_controlled_legend_under_an_opposing_containment_priest_is_still_penalised() {
        let (delta, penalty) = graveyard_legend_activation_delta(
            "Temmet, Vizier of Naktamun",
            (2, 2),
            &["Embalm"],
            TEMMET,
            &[
                ManaType::White,
                ManaType::Blue,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
            true,
            Some("Containment Priest"),
            |a| {
                matches!(
                    &*a.effect,
                    Effect::CopyTokenOf {
                        target: TargetFilter::SelfRef,
                        ..
                    }
                )
            },
        );
        assert_close(delta, penalty, "embalming Temmet under Containment Priest");
    }

    /// R10: real Garland, Knight of Cornelia in P0's graveyard with {3}{B}{B}{R}{R} floating, a
    /// second real Garland on P0's battlefield (transformed to Chaos, the Endless when
    /// `chaos`), and the AntiSelfHarm delta of the engine's offer of the graveyard Garland's
    /// return, with the scaled legend penalty.
    fn garland_return_delta(chaos: bool) -> (f64, f64) {
        let (state, _, _, candidate) = garland_return_board(chaos, None);
        (
            anti_self_harm_registry_delta(&state, &candidate),
            scaled_legend_penalty(&state),
        )
    }

    /// The R10 board, with the real `opposing` card on P1's battlefield when it names one:
    /// the state, the graveyard Garland, its return's activation index, and the engine's
    /// offer of that return.
    fn garland_return_board(
        chaos: bool,
        opposing: Option<&str>,
    ) -> (GameState, ObjectId, usize, CandidateAction) {
        let db = crate::test_support::shared_integration_card_db();
        let (mut state, (garland, battlefield)) = legend_priority_state(
            &[
                ManaType::Black,
                ManaType::Black,
                ManaType::Red,
                ManaType::Red,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
            |scenario| {
                let battlefield = scenario.add_real_card(
                    PlayerId(0),
                    "Garland, Knight of Cornelia",
                    Zone::Battlefield,
                    db,
                );
                let garland = scenario.add_real_card(
                    PlayerId(0),
                    "Garland, Knight of Cornelia",
                    Zone::Graveyard,
                    db,
                );
                if let Some(opposing) = opposing {
                    scenario.add_real_card(PlayerId(1), opposing, Zone::Battlefield, db);
                }
                (garland, battlefield)
            },
        );
        if chaos {
            // CR 701.27a: the engine's transform turns the battlefield Garland into Chaos.
            engine::game::transform::transform_permanent(&mut state, battlefield, &mut Vec::new())
                .unwrap();
        }
        let expected = if chaos {
            "Chaos, the Endless"
        } else {
            "Garland, Knight of Cornelia"
        };
        let permanent = &state.objects[&battlefield];
        assert_eq!(permanent.name, expected);
        assert!(permanent
            .card_types
            .supertypes
            .contains(&Supertype::Legendary));
        assert_eq!(
            state.objects[&garland]
                .back_face
                .as_ref()
                .map(|back| back.name.as_str()),
            Some("Chaos, the Endless"),
            "the graveyard Garland carries its back face"
        );
        // Reach-guard on the parse shape: a graveyard return of SelfRef, transformed.
        let index = legend_activation_index(&state, garland, |a| {
            a.activation_zone == Some(Zone::Graveyard)
                && is_root_change_zone_self(a, Zone::Battlefield, true)
        });
        let candidate = offered_activation(&state, garland, index);
        (state, garland, index, candidate)
    }

    /// The battlefield objects named `name` in `state`.
    fn battlefield_named(state: &GameState, name: &str) -> Vec<ObjectId> {
        state
            .battlefield
            .iter()
            .copied()
            .filter(|id| state.objects[id].name == name)
            .collect()
    }

    /// CR 704.5j: the engine asks P0 which legend named `name` to keep, among `expected`.
    fn assert_choose_legend(state: &GameState, name: &str, expected: &[ObjectId]) {
        let WaitingFor::ChooseLegend {
            player,
            legend_name,
            candidates,
        } = &state.waiting_for
        else {
            panic!(
                "the legend rule asks which {name} to keep: {:?}",
                state.waiting_for
            );
        };
        assert_eq!(*player, PlayerId(0));
        assert_eq!(legend_name, name);
        for id in expected {
            assert!(candidates.contains(id), "{id:?} is a legend-rule candidate");
        }
    }

    /// R10a: Garland returns transformed, back face up as the legendary Chaos, the Endless
    /// (CR 712.11a), beside a Chaos the AI controls: a legend-rule duplicate (CR 704.5j).
    #[test]
    fn returning_garland_transformed_beside_a_controlled_chaos_is_a_legend_rule_duplicate() {
        let (delta, penalty) = garland_return_delta(true);
        assert!(delta < 0.0, "the transformed return is penalised");
        assert_close(delta, penalty, "Garland returning beside Chaos");
        // The engine's own resolution: Garland enters as Chaos beside the other Chaos, and the
        // legend rule asks P0 which to keep (CR 704.5j).
        let (state, garland, index, _) = garland_return_board(true, None);
        let mut runner = GameRunner::from_state(state);
        let outcome = runner.activate(garland, index).resolve();
        assert_eq!(outcome.zone_of(garland), Zone::Battlefield);
        assert_eq!(outcome.state().objects[&garland].name, "Chaos, the Endless");
        let chaos = battlefield_named(outcome.state(), "Chaos, the Endless");
        assert_eq!(chaos.len(), 2, "two Chaos are on the battlefield");
        assert_choose_legend(outcome.state(), "Chaos, the Endless", &chaos);
    }

    /// T1: the R10a return under an opposing Containment Priest ("If a nontoken creature would
    /// enter and it wasn't cast, exile it instead."). The graveyard Garland was not cast, and
    /// the entry is read as the Chaos that would enter (CR 614.12), so it is exiled instead:
    /// the entry never happens (CR 614.6) and no second Chaos enters.
    #[test]
    fn returning_garland_transformed_under_an_opposing_containment_priest_is_not_a_duplicate() {
        let (state, garland, index, candidate) =
            garland_return_board(true, Some("Containment Priest"));
        assert!(scaled_legend_penalty(&state) < 0.0);
        assert_eq!(
            anti_self_harm_registry_delta(&state, &candidate),
            0.0,
            "the returning Garland is exiled instead"
        );
        let mut runner = GameRunner::from_state(state);
        let outcome = runner.activate(garland, index).resolve();
        assert_eq!(outcome.zone_of(garland), Zone::Exile);
        assert_eq!(
            battlefield_named(outcome.state(), "Chaos, the Endless").len(),
            1,
            "only the Chaos already there is on the battlefield"
        );
        assert!(matches!(
            outcome.final_waiting_for(),
            WaitingFor::Priority { .. }
        ));
    }

    /// T3: the R10a return under an opposing Thalia, Heretic Cathar ("Creatures and nonbasic
    /// lands your opponents control enter tapped."). That replacement modifies the entry
    /// (CR 614.1d) and Chaos still enters, so the collision stands (CR 704.5j).
    #[test]
    fn an_opposing_thalia_taps_garland_but_the_return_is_still_a_duplicate() {
        let (state, garland, index, candidate) =
            garland_return_board(true, Some("Thalia, Heretic Cathar"));
        assert_close(
            anti_self_harm_registry_delta(&state, &candidate),
            scaled_legend_penalty(&state),
            "Garland returning tapped beside Chaos",
        );
        let mut runner = GameRunner::from_state(state);
        let outcome = runner.activate(garland, index).resolve();
        assert_eq!(outcome.zone_of(garland), Zone::Battlefield);
        assert!(outcome.state().objects[&garland].tapped, "Thalia taps it");
        let chaos = battlefield_named(outcome.state(), "Chaos, the Endless");
        assert_eq!(chaos.len(), 2);
        assert_choose_legend(outcome.state(), "Chaos, the Endless", &chaos);
    }

    /// T4: casting Garland beside a controlled Garland under an opposing Containment Priest.
    /// Priest "won't affect any creatures that were cast" (its ruling), so the spell's
    /// permanent enters (CR 608.3a) and collides (CR 704.5j).
    #[test]
    fn casting_garland_under_an_opposing_containment_priest_is_still_penalised() {
        let db = crate::test_support::shared_integration_card_db();
        let (state, hand) = legend_priority_state(&[ManaType::Black, ManaType::Red], |scenario| {
            scenario.add_real_card(
                PlayerId(0),
                "Garland, Knight of Cornelia",
                Zone::Battlefield,
                db,
            );
            scenario.add_real_card(PlayerId(1), "Containment Priest", Zone::Battlefield, db);
            scenario.add_real_card(PlayerId(0), "Garland, Knight of Cornelia", Zone::Hand, db)
        });
        let candidate = offered_candidate(
            &state,
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == hand),
        );
        assert_close(
            anti_self_harm_registry_delta(&state, &candidate),
            scaled_legend_penalty(&state),
            "casting a second Garland under Containment Priest",
        );
    }

    /// R10b: the same return beside a front-face Garland: Chaos, the Endless enters under a
    /// different name, so the legend rule does not apply (CR 712.11a + CR 704.5j).
    #[test]
    fn returning_garland_transformed_beside_only_a_front_face_garland_is_not_a_duplicate() {
        let (delta, _) = garland_return_delta(false);
        assert_eq!(delta, 0.0, "Chaos does not share the front face's name");
    }

    /// R11: Jace, Cunning Castaway's −5 copies are "not legendary" (CR 707.9b), so they are
    /// no legend-rule entrant.
    #[test]
    fn a_legends_nonlegendary_self_copy_is_not_a_legend_rule_duplicate() {
        let db = crate::test_support::shared_integration_card_db();
        let (mut state, jace) = legend_priority_state(&[], |scenario| {
            let jace = scenario.add_real_card(
                PlayerId(0),
                "Jace, Cunning Castaway",
                Zone::Battlefield,
                db,
            );
            scenario.with_counter(jace, CounterType::Loyalty, 5);
            jace
        });
        // CR 606.4: the −5 needs five loyalty; keep the loyalty value in step with the counters.
        let object = state.objects.get_mut(&jace).unwrap();
        let loyalty = object.loyalty(Reader::Outside).unwrap_or(0) + 5;
        object.set_loyalty(Some(loyalty));
        let index = legend_activation_index(&state, jace, |a| {
            matches!(
                &*a.effect,
                Effect::CopyTokenOf {
                    target: TargetFilter::SelfRef,
                    ..
                }
            ) && copy_effect_strips_legendary(&a.effect)
        });
        let candidate = offered_activation(&state, jace, index);
        assert_eq!(
            anti_self_harm_registry_delta(&state, &candidate),
            0.0,
            "Jace's nonlegendary self-copies are no legend duplicate"
        );
    }

    /// The registry delta of a runtime-granted graveyard activation of the `name` legend in
    /// P0's graveyard (granted by `granter`), with another `name` on the battlefield when
    /// `controls_one`, and the scaled legend penalty. The granted ability must match `pick`.
    fn granted_graveyard_activation_delta(
        mana: &[ManaType],
        controls_one: bool,
        place_legend: impl Fn(&mut GameScenario, Zone) -> ObjectId,
        granter: impl Fn(&mut GameScenario),
        pick: impl Fn(&AbilityDefinition) -> bool,
    ) -> (f64, f64) {
        let (state, graveyard_card) = legend_priority_state(mana, |scenario| {
            granter(scenario);
            if controls_one {
                place_legend(scenario, Zone::Battlefield);
            }
            place_legend(scenario, Zone::Graveyard)
        });
        let printed = state.objects.get(&graveyard_card).unwrap().abilities.len();
        let index = legend_activation_index(&state, graveyard_card, &pick);
        assert!(index >= printed, "the activation is runtime-granted");
        let candidate = offered_activation(&state, graveyard_card, index);
        (
            anti_self_harm_registry_delta(&state, &candidate),
            scaled_legend_penalty(&state),
        )
    }

    /// R12: Sedris grants unearth to a Glarb card in the graveyard; unearthing it while
    /// another Glarb is on the battlefield is a legend-rule duplicate (CR 702.84a + CR 704.5j).
    #[test]
    fn a_granted_unearth_of_a_controlled_legend_is_still_penalised() {
        let delta = |controls_one| {
            granted_graveyard_activation_delta(
                &[ManaType::Black, ManaType::Black, ManaType::Black],
                controls_one,
                |scenario, zone| match zone {
                    Zone::Battlefield => glarb_on_battlefield(scenario),
                    Zone::Library
                    | Zone::Hand
                    | Zone::Graveyard
                    | Zone::Stack
                    | Zone::Exile
                    | Zone::Command => scenario
                        .add_creature_to_graveyard(PlayerId(0), "Glarb, Calamity's Augur", 2, 4)
                        .from_oracle_text(GLARB)
                        .as_legendary()
                        .id(),
                },
                |scenario| {
                    scenario
                        .add_creature_from_oracle(
                            PlayerId(0),
                            "Sedris, the Traitor King",
                            5,
                            5,
                            SEDRIS,
                        )
                        .as_legendary();
                },
                |a| is_root_change_zone_self(a, Zone::Battlefield, false),
            )
        };
        let (duplicate, penalty) = delta(true);
        assert_close(duplicate, penalty, "granted unearth of a duplicate Glarb");
        let (first, _) = delta(false);
        assert_eq!(first, 0.0, "granted unearth of the only Glarb");
    }

    /// R13: Graywater's Fixer grants encore to the outlaw Captain Storm in the graveyard; its
    /// token copy (CR 702.141a + CR 707.2) collides with the Captain Storm on the battlefield.
    #[test]
    fn a_granted_encore_of_a_controlled_legend_is_still_penalised() {
        let db = crate::test_support::shared_integration_card_db();
        let delta = |controls_one| {
            granted_graveyard_activation_delta(
                &[ManaType::Colorless, ManaType::Colorless],
                controls_one,
                |scenario, zone| {
                    let name = "Captain Storm, Cosmium Raider";
                    let mut card = match zone {
                        Zone::Battlefield => scenario.add_creature_from_oracle(
                            PlayerId(0),
                            name,
                            2,
                            2,
                            CAPTAIN_STORM,
                        ),
                        Zone::Library
                        | Zone::Hand
                        | Zone::Graveyard
                        | Zone::Stack
                        | Zone::Exile
                        | Zone::Command => {
                            let mut card =
                                scenario.add_creature_to_graveyard(PlayerId(0), name, 2, 2);
                            card.from_oracle_text(CAPTAIN_STORM);
                            card
                        }
                    };
                    card.as_legendary()
                        .with_subtypes(vec!["Human", "Pirate"])
                        .with_mana_cost(ManaCost::Cost {
                            generic: 0,
                            shards: vec![ManaCostShard::Blue, ManaCostShard::Red],
                        })
                        .id()
                },
                |scenario| {
                    scenario.add_real_card(PlayerId(0), "Graywater's Fixer", Zone::Battlefield, db);
                },
                |a| matches!(&*a.effect, Effect::Encore),
            )
        };
        let (duplicate, penalty) = delta(true);
        assert_close(
            duplicate,
            penalty,
            "granted encore of a duplicate Captain Storm",
        );
        let (first, _) = delta(false);
        assert_eq!(first, 0.0, "granted encore of the only Captain Storm");
    }

    /// The board beside Saheeli's two Servo tokens.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum SaheeliBoard {
        /// Only the two equal Servos.
        EqualServos,
        /// A Grizzly Bears beside the two Servos.
        Bears,
    }

    /// Saheeli, Sublime Artificer on P0's battlefield with two Servo tokens and `board`, P0
    /// holding priority: the state, Saheeli and the two Servos.
    fn saheeli_board(board: SaheeliBoard) -> (GameState, ObjectId, [ObjectId; 2]) {
        let db = crate::test_support::shared_integration_card_db();
        let (mut state, (saheeli, servos)) = legend_priority_state(&[], |scenario| {
            let saheeli = scenario
                .add_planeswalker_from_oracle(
                    PlayerId(0),
                    "Saheeli, Sublime Artificer",
                    "Saheeli",
                    5,
                    SAHEELI,
                )
                .as_legendary()
                .id();
            let servos = [(); 2].map(|()| {
                scenario
                    .add_creature(PlayerId(0), "Servo", 1, 1)
                    .as_artifact_creature()
                    .id()
            });
            if board == SaheeliBoard::Bears {
                scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Battlefield, db);
            }
            (saheeli, servos)
        });
        for servo in servos {
            state.objects.get_mut(&servo).unwrap().is_token = true;
        }
        (state, saheeli, servos)
    }

    /// The engine's offer of Saheeli's −2.
    fn saheeli_minus_two(state: &GameState, saheeli: ObjectId) -> CandidateAction {
        let index = legend_activation_index(state, saheeli, |a| a.kind == AbilityKind::Activated);
        offered_activation(state, saheeli, index)
    }

    /// Saheeli, Sublime Artificer's "[−2]: Target artifact you control becomes a copy of
    /// another target artifact or creature you control until end of turn, except it's an
    /// artifact in addition to its other types." puts no permanent onto the battlefield. It
    /// keeps the pre-change valuation, the self-match `wasted_cast_penalty`, whatever the copy
    /// gains (#13300). This is not a legend-rule judgment.
    #[test]
    fn saheelis_copy_activation_keeps_the_base_legend_penalty() {
        for board in [SaheeliBoard::EqualServos, SaheeliBoard::Bears] {
            // (a) The legendary Saheeli's −2 carries the penalty on both boards.
            let (state, saheeli, _) = saheeli_board(board);
            let candidate = saheeli_minus_two(&state, saheeli);
            assert_close(
                anti_self_harm_registry_delta(&state, &candidate),
                scaled_legend_penalty(&state),
                "the legendary Saheeli's −2",
            );
            // (b) A nonlegendary Saheeli has no name to compare.
            let mut stripped = state.clone();
            strip_legendary(&mut stripped, saheeli);
            let candidate = saheeli_minus_two(&stripped, saheeli);
            assert_eq!(
                anti_self_harm_registry_delta(&stripped, &candidate),
                0.0,
                "a nonlegendary Saheeli's −2"
            );
        }
        // (c) The comparison is of the activating source's own supertypes: a second, still
        // legendary Saheeli does not charge the stripped one's −2.
        let (mut state, (saheeli, second, servos)) = legend_priority_state(&[], |scenario| {
            let [saheeli, second] = [(); 2].map(|()| {
                scenario
                    .add_planeswalker_from_oracle(
                        PlayerId(0),
                        "Saheeli, Sublime Artificer",
                        "Saheeli",
                        5,
                        SAHEELI,
                    )
                    .as_legendary()
                    .id()
            });
            let servos = [(); 2].map(|()| {
                scenario
                    .add_creature(PlayerId(0), "Servo", 1, 1)
                    .as_artifact_creature()
                    .id()
            });
            (saheeli, second, servos)
        });
        for servo in servos {
            state.objects.get_mut(&servo).unwrap().is_token = true;
        }
        strip_legendary(&mut state, saheeli);
        assert!(state.objects[&second]
            .card_types
            .supertypes
            .contains(&Supertype::Legendary));
        let candidate = saheeli_minus_two(&state, saheeli);
        assert_eq!(
            anti_self_harm_registry_delta(&state, &candidate),
            0.0,
            "a nonlegendary Saheeli beside a legendary one"
        );
    }

    /// Shuri, Wakandan Inventor's "{1}, {T}: Target artifact you control becomes a copy of a
    /// second target artifact you control until end of turn, except it isn't legendary.
    /// Activate only as a sorcery." on two Sol Rings keeps the pre-change self-match
    /// `wasted_cast_penalty` (#13300); a nonlegendary Shuri has none.
    #[test]
    fn shuris_copy_activation_keeps_the_base_legend_penalty() {
        let db = crate::test_support::shared_integration_card_db();
        let (state, shuri) = legend_priority_state(&[ManaType::Colorless], |scenario| {
            for _ in 0..2 {
                scenario.add_real_card(PlayerId(0), "Sol Ring", Zone::Battlefield, db);
            }
            scenario.add_real_card(
                PlayerId(0),
                "Shuri, Wakandan Inventor",
                Zone::Battlefield,
                db,
            )
        });
        let index = legend_activation_index(&state, shuri, |a| {
            a.kind == AbilityKind::Activated
                && become_copy_recipient_slot_filter(&a.effect).is_some()
        });
        let candidate = offered_activation(&state, shuri, index);
        assert_close(
            anti_self_harm_registry_delta(&state, &candidate),
            scaled_legend_penalty(&state),
            "the legendary Shuri copying a Sol Ring",
        );
        let mut stripped = state.clone();
        strip_legendary(&mut stripped, shuri);
        let candidate = offered_activation(&stripped, shuri, index);
        assert_eq!(
            anti_self_harm_registry_delta(&stripped, &candidate),
            0.0,
            "a nonlegendary Shuri copying a Sol Ring"
        );
    }

    /// True Polymorph ("Target artifact or creature becomes a copy of another target artifact
    /// or creature.") is a nonlegendary spell, so it has no legend comparison, as at base.
    #[test]
    fn true_polymorph_is_unchanged_by_the_legend_check() {
        let db = crate::test_support::shared_integration_card_db();
        let (state, polymorph) = legend_priority_state(
            &[
                ManaType::Blue,
                ManaType::Blue,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
            |scenario| {
                scenario.add_real_card(PlayerId(0), "Colossal Dreadmaw", Zone::Battlefield, db);
                scenario.add_real_card(PlayerId(1), "Grizzly Bears", Zone::Battlefield, db);
                scenario.add_real_card(PlayerId(0), "True Polymorph", Zone::Hand, db)
            },
        );
        let candidate = offered_candidate(
            &state,
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == polymorph),
        );
        assert_eq!(
            anti_self_harm_registry_delta(&state, &candidate),
            0.0,
            "a nonlegendary copy spell has no legend comparison"
        );
    }

    /// Oko, the Trickster's "[0]: Until end of turn, Oko becomes a copy of target creature you
    /// control. Prevent all damage that would be dealt to him this turn." copies onto its own
    /// source. Every copy activation keeps the pre-change valuation: the legendary Oko matches
    /// its own name and carries `wasted_cast_penalty` (#13300). This is not a legend-rule
    /// judgment.
    #[test]
    fn okos_self_copy_activation_keeps_the_base_legend_penalty() {
        let db = crate::test_support::shared_integration_card_db();
        let (state, oko) = legend_priority_state(&[], |scenario| {
            scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Battlefield, db);
            scenario
                .add_planeswalker_from_oracle(PlayerId(0), "Oko, the Trickster", "Oko", 4, OKO)
                .as_legendary()
                .id()
        });
        // Parse-shape reach guard: the [0] is a BecomeCopy onto its source (no announced
        // recipient), then the damage prevention.
        let index = legend_activation_index(&state, oko, |a| {
            a.kind == AbilityKind::Activated
                && matches!(a.cost, Some(AbilityCost::Loyalty { amount: 0 }))
        });
        let ability = engine::game::casting::activated_ability_definitions(&state, oko)
            .into_iter()
            .find_map(|(i, ability)| (i == index).then_some(ability))
            .unwrap();
        assert!(matches!(&*ability.effect, Effect::BecomeCopy { .. }));
        assert!(become_copy_recipient_slot_filter(&ability.effect).is_none());
        assert!(matches!(
            ability.sub_ability.as_deref().map(|sub| &*sub.effect),
            Some(Effect::PreventDamage { .. })
        ));
        let candidate = offered_activation(&state, oko, index);
        assert_close(
            anti_self_harm_registry_delta(&state, &candidate),
            scaled_legend_penalty(&state),
            "the legendary Oko's [0]",
        );
        let mut stripped = state.clone();
        strip_legendary(&mut stripped, oko);
        let candidate = offered_activation(&stripped, oko, index);
        assert_eq!(
            anti_self_harm_registry_delta(&stripped, &candidate),
            0.0,
            "a nonlegendary Oko's [0]"
        );
    }

    /// Niko, Light of Hope's "{2}, {T}: Exile target nonlegendary creature you control. Shards
    /// you control become copies of it until the next end step. Return it to the battlefield
    /// under its owner's control at the beginning of the next end step." copies onto
    /// untargeted recipients. Its pre-cast score keeps the pre-change self-match
    /// `wasted_cast_penalty` (#13300): the legendary Niko scores that much below a nonlegendary
    /// one. The verdict itself is a reject either way, because the exile can reach only the
    /// AI's own creatures, so the score is read from `score_pre_cast`.
    #[test]
    fn nikos_untargeted_copy_activation_keeps_the_base_legend_penalty() {
        let db = crate::test_support::shared_integration_card_db();
        let (state, niko) =
            legend_priority_state(&[ManaType::Colorless, ManaType::Colorless], |scenario| {
                scenario.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Battlefield, db);
                scenario.add_real_card(PlayerId(0), "Niko, Light of Hope", Zone::Battlefield, db)
            });
        assert!(state.objects[&niko]
            .card_types
            .supertypes
            .contains(&Supertype::Legendary));
        let index = legend_activation_index(&state, niko, |a| a.kind == AbilityKind::Activated);
        let pre_cast = |state: &GameState| {
            let candidate = offered_activation(state, niko, index);
            let config = AiConfig::default();
            let decision = AiDecisionContext {
                waiting_for: state.waiting_for.clone(),
                candidates: engine::ai_support::candidate_actions(state),
            };
            let context = crate::context::AiContext::empty(&config.weights);
            let ctx = PolicyContext {
                state,
                decision: &decision,
                candidate: &candidate,
                ai_player: PlayerId(0),
                config: &config,
                context: &context,
                cast_facts: None,
                search_depth: crate::policies::context::SearchDepth::Root,
            };
            assert_eq!(
                reject_kind(&AntiSelfHarmPolicy.verdict(&ctx)),
                Some("anti_self_harm_harmful_activation_own_board_only"),
            );
            score_pre_cast(&ctx, None)
        };
        let legendary = pre_cast(&state);
        let mut stripped = state.clone();
        strip_legendary(&mut stripped, niko);
        assert_close(
            legendary - pre_cast(&stripped),
            AiConfig::default().policy_penalties.wasted_cast_penalty,
            "the legendary Niko's copy activation against a nonlegendary one",
        );
    }

    /// Review 4's board: Saheeli, Sublime Artificer and two tokens that are copies of Esoteric
    /// Duplicator ("Whenever you sacrifice this artifact or another artifact, you may pay {2}.
    /// If you do, at the beginning of the next end step, create a token that's a copy of that
    /// artifact.\n{2}, Sacrifice this artifact: Draw a card."). Copying one onto the other
    /// gains nothing (CR 707.2); the −2 keeps the pre-change self-match `wasted_cast_penalty`.
    #[test]
    fn saheeli_copying_equal_esoteric_duplicator_tokens_keeps_the_base_penalty() {
        let db = crate::test_support::shared_integration_card_db();
        let (mut state, (saheeli, duplicators)) = legend_priority_state(&[], |scenario| {
            let saheeli = scenario
                .add_planeswalker_from_oracle(
                    PlayerId(0),
                    "Saheeli, Sublime Artificer",
                    "Saheeli",
                    5,
                    SAHEELI,
                )
                .as_legendary()
                .id();
            let duplicators = [(); 2].map(|()| {
                scenario.add_real_card(PlayerId(0), "Esoteric Duplicator", Zone::Battlefield, db)
            });
            (saheeli, duplicators)
        });
        for duplicator in duplicators {
            state.objects.get_mut(&duplicator).unwrap().is_token = true;
        }
        let candidate = saheeli_minus_two(&state, saheeli);
        // Reach guard: both tokens are legal recipients and legal copy sources.
        let index = legend_activation_index(&state, saheeli, |a| a.kind == AbilityKind::Activated);
        let ability = engine::game::casting::activated_ability_definitions(&state, saheeli)
            .into_iter()
            .find_map(|(i, ability)| (i == index).then_some(ability))
            .unwrap();
        let Effect::BecomeCopy { target, .. } = &*ability.effect else {
            panic!("Saheeli's −2 is a BecomeCopy");
        };
        let recipient_filter = become_copy_recipient_slot_filter(&ability.effect)
            .expect("Saheeli's −2 announces its recipient");
        for filter in [recipient_filter, target] {
            let legal = find_legal_targets(&state, filter, PlayerId(0), saheeli);
            for duplicator in duplicators {
                assert!(legal.contains(&TargetRef::Object(duplicator)), "{legal:?}");
            }
        }
        assert_close(
            anti_self_harm_registry_delta(&state, &candidate),
            scaled_legend_penalty(&state),
            "Saheeli copying an equal Esoteric Duplicator token",
        );
    }

    /// R8: end to end, the Medium AI uses Glarb's `{T}: Surveil 2.` rather than passing.
    #[test]
    fn glarb_surveils_instead_of_passing() {
        // Both libraries hold cards, so the search's lookahead does not end the game on an
        // empty-library draw (CR 704.5b) and Surveil 2 has cards to look at.
        let db = crate::test_support::shared_integration_card_db();
        let (state, glarb) = legend_priority_state(&[], |scenario| {
            for player in [PlayerId(0), PlayerId(1)] {
                for _ in 0..10 {
                    scenario.add_real_card(player, "Grizzly Bears", Zone::Library, db);
                }
            }
            glarb_on_battlefield(scenario)
        });
        let index = legend_activation_index(&state, glarb, |a| a.kind == AbilityKind::Activated);
        let surveil = offered_activation(&state, glarb, index).action;
        let config = create_config(AiDifficulty::Medium, Platform::Native);
        let session = AiSession::arc_from_game(&state);
        let mut rng = SmallRng::seed_from_u64(42);
        let selection = choose_action_with_session_diagnostic(
            &state,
            &config,
            &mut rng,
            &session,
            &AiDecisionContract::issue(&state, PlayerId(0)),
        );
        let receipt = selection
            .receipt
            .expect("the public chooser retains its ranked receipt");
        let ranked = |action: &GameAction| {
            receipt
                .candidates
                .iter()
                .find(|candidate| candidate.action == *action)
                .unwrap_or_else(|| panic!("the receipt ranks {action:?}: {:?}", receipt.candidates))
                .clone()
        };
        let pass = ranked(&GameAction::PassPriority);
        let activate = ranked(&surveil);
        assert!(
            activate.is_top_ranked,
            "Glarb's surveil must outrank passing: pass={pass:?}, surveil={activate:?}"
        );
        assert_eq!(selection.action, Some(surveil));
    }
}
