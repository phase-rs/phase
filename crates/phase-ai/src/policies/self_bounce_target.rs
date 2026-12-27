//! Choose an issued return directly for authenticated mandatory entry triggers.
//! For other prompts the registered tactical verdict remains advisory. Its
//! finite source penalty and tapped-land bonus can be outweighed or sampled.

use engine::ai_support::{AiDecisionContract, LandReturnPrompt};
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::util::Deadline;

use crate::features::DeckFeatures;

use super::context::PolicyContext;
use super::registry::{DecisionKind, PolicyId, PolicyReason, PolicyVerdict, TacticalPolicy};

/// Advisory penalty for spending another land drop to replay the source.
pub(crate) const RETURN_SOURCE_PENALTY: f64 = -3.0;
/// Bonus for returning an already-tapped land: its mana is spent this turn, so
/// replaying it next turn costs the least tempo.
pub(crate) const RETURN_TAPPED_BONUS: f64 = 1.0;
/// Penalty for returning an untapped land: doing so forfeits mana still
/// available this turn. Milder than the source penalty — an untapped non-source
/// land is still a better return than looping the bounce-land.
pub(crate) const RETURN_UNTAPPED_PENALTY: f64 = -0.5;

pub struct SelfBounceTargetPolicy;

impl SelfBounceTargetPolicy {
    /// Keep the first minimum so the engine's issued order resolves equal keys.
    pub(crate) fn best_issued_land_return(
        state: &GameState,
        prompt: LandReturnPrompt<'_>,
        contract: &AiDecisionContract,
        deadline: Deadline,
    ) -> Option<GameAction> {
        let options = prompt.options(contract, deadline)?;
        let mut first_other = None;
        let mut best = None;
        for option in &options {
            let entering = option.land == prompt.entering;
            if !entering {
                first_other.get_or_insert(option.action);
            }
            if deadline.expired() {
                continue;
            }
            let key = (
                entering,
                !option.tapped(),
                option.linked_hideaway_cards > 0,
                option.replay_life().is_some(),
            );
            if best.as_ref().is_none_or(|(prior, _)| key < *prior) {
                best = Some((key, option.action));
            }
        }
        // A partial comparison cannot displace an earlier issued alternative.
        let action = if deadline.expired() {
            first_other.unwrap_or(options.first()?.action)
        } else {
            best?.1
        };
        contract
            .permits(state, contract.authorized_actor, action)
            .then(|| action.clone())
    }

    /// Desirability of returning `land_id` to hand; higher = better to bounce.
    pub(crate) fn return_desirability(
        state: &GameState,
        land_id: ObjectId,
        source_id: ObjectId,
    ) -> f64 {
        // Generic tactical scoring retains its original ID-based preference.
        if land_id == source_id {
            return RETURN_SOURCE_PENALTY;
        }
        match state.objects.get(&land_id) {
            Some(land) if land.tapped => RETURN_TAPPED_BONUS,
            Some(_) => RETURN_UNTAPPED_PENALTY,
            None => 0.0,
        }
    }
}

impl TacticalPolicy for SelfBounceTargetPolicy {
    fn id(&self) -> PolicyId {
        PolicyId::SelfBounceTarget
    }

    fn decision_kinds(&self) -> &'static [DecisionKind] {
        // `WaitingFor::EffectZoneChoice` routes through the ActivateAbility
        // catch-all bucket (see `decision_kind::classify`).
        &[DecisionKind::ActivateAbility]
    }

    fn activation(
        &self,
        _features: &DeckFeatures,
        _state: &GameState,
        _player: PlayerId,
    ) -> Option<f32> {
        // Universal; the verdict's bounce-choice guard self-gates.
        // activation-constant: self-bounce target choice, universal.
        Some(1.0)
    }

    fn verdict(&self, ctx: &PolicyContext<'_>) -> PolicyVerdict {
        let na = || PolicyVerdict::neutral(PolicyReason::new("self_bounce_target_na"));

        let GameAction::SelectCards { cards } = &ctx.candidate.action else {
            return na();
        };
        // CR 608.2c: a resolution-time "return a land you control to hand"
        // choice — from the battlefield, to hand, scoped to the AI.
        let WaitingFor::EffectZoneChoice {
            player,
            source_id,
            effect_kind: EffectKind::ChangeZone,
            zone: Zone::Battlefield,
            destination: Some(Zone::Hand),
            cards: pool,
            ..
        } = &ctx.decision.waiting_for
        else {
            return na();
        };
        if *player != ctx.ai_player {
            return na();
        }
        // Restrict to the "return a LAND you control" class: every eligible
        // object is a land the AI controls. A value self-bounce of a creature
        // (blink, save-from-removal) is intentionally left untouched.
        let all_own_lands = pool.iter().all(|id| {
            ctx.state.objects.get(id).is_some_and(|o| {
                o.controller == ctx.ai_player && o.card_types.core_types.contains(&CoreType::Land)
            })
        });
        if pool.is_empty() || !all_own_lands || cards.is_empty() {
            return na();
        }

        let delta: f64 = cards
            .iter()
            .map(|&id| Self::return_desirability(ctx.state, id, *source_id))
            .sum();

        PolicyVerdict::score(
            delta,
            PolicyReason::new("self_bounce_target")
                .with_fact("returns_source", i64::from(cards.contains(source_id))),
        )
    }
}
