//! Tactical X-value policy — prefer non-zero X for X-cost spells and abilities.
//!
//! Issue #710: The AI was casting X-cost spells (Fireball, Banefire, Hydroid
//! Krasis, Comet Storm, etc.) with X = 0 because no policy scored
//! `WaitingFor::ChooseXValue` candidates outside of copy spells. The fallback
//! at `search::fallback_action` and the projection layer both picked the first
//! legal value (typically X = 0), so the AI cast the spell for no effect.
//!
//! This policy generalizes the X choice: for *any* X-cost spell or activated
//! ability whose effect tree references the chosen X (via
//! `QuantityRef::Variable { name: "X" }`), prefer the maximum legal value.
//! Helix Pinnacle's `{X}: Put X tower counters on ~` (PutCounter with X count)
//! is in this class — issue #3877. Candidate generation must still enumerate
//! X=0 (CR 107.4); this policy outscores it rather than removing the action.
//! The engine has already capped `max` to what the player can legally pay
//! (CR 107.1c + CR 601.2f, via `engine::game::casting_costs::max_x_value`),
//! so an X paid with mana is always affordable at max. Copy spells
//! (`CopyValuePolicy`) score 100 + delta to keep their existing target-aware
//! preference and override this generic preference.
//!
//! A spell that does nothing at all when announced for 0 (burn, a sweeper) has that one
//! amount penalised instead of merely ranked last ([`cast_for_nothing`]).
//!
//! An X paid with life ("pay X life") is legal up to the whole life total
//! (CR 119.4), and paying all of it loses the game before the spell resolves
//! (CR 704.5a). [`LifePrompt`] rejects those amounts, every amount above the
//! smallest when the payoff is kills and nothing can be killed, and every amount of
//! divided damage beyond what kills everything. It ranks the
//! amounts that buy something above the rest, so the search considers them. Which
//! of them is worth its life is left to the search.
//!
//! Build for the class, not the card: the only signal needed is whether the
//! spell's effect references X. Damage-X (Fireball/Banefire), draw-X
//! (Stroke of Genius), token-X (Hangarback Walker on ETB), P/T-X (Hydroid
//! Krasis), and counters-X (Reinforce X, Helix Pinnacle) all share this shape
//! and all want a non-zero X when affordable.

use engine::ai_support::CandidateAction;
use engine::game::combat::{unblocked_attackers, AttackTarget};
use engine::game::effects::deal_damage::CreatureDamageForecast;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::object_reads::Reader;
use engine::game::players::{is_opponent, opponents, team_life_total, teammates};
use engine::game::sba::player_survives_zero_life;
use engine::game::static_abilities::player_has_cant_lose_life;
use engine::game::targeting::find_legal_targets;
use engine::types::ability::{
    AbilityCost, AdditionalCost, Effect, PlayerFilter, PlayerRelation, PtValue, QuantityExpr,
    QuantityRef, ResolvedAbility, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, DistributionUnit, GameState, PendingCast, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

use crate::eval::evaluate_creature;
use crate::features::DeckFeatures;
use crate::tactical_gate::cast_may_pay_off_elsewhere;

use super::activation::turn_only;
use super::context::{PolicyContext, PolicySweep};
use super::effect_classify::targets_creatures_only;
use super::registry::{DecisionKind, PolicyId, PolicyReason, PolicyVerdict, TacticalPolicy};
use super::stack_awareness::is_creature_permanent_controlled_by;
use super::strategy_helpers::{can_pay_ward_cost, ward_cost_against_ai};
use super::x_cast_gate::spell_does_nothing_at_x_zero;
use super::x_reference::{effect_references_x, spell_object_references_x, X_ZERO_WASTE_PENALTY};

pub struct XValuePolicy;

impl XValuePolicy {
    pub fn score(&self, ctx: &PolicyContext<'_>) -> f64 {
        let (max, ability, object_id, candidate_x) =
            match (&ctx.decision.waiting_for, &ctx.candidate.action) {
                (
                    WaitingFor::ChooseXValue {
                        max, pending_cast, ..
                    },
                    GameAction::ChooseX { value },
                ) => (*max, &pending_cast.ability, pending_cast.object_id, *value),
                _ => return 0.0,
            };

        if max == 0 {
            return 0.0;
        }
        if !ability_references_x(ability) && !spell_object_references_x(ctx.state, object_id) {
            return 0.0;
        }

        // Linear ramp: 0 at X=0, ~1.0 at X=max. Keeps the contribution well
        // below CopyValuePolicy's +100 anchor so copy spells still pick their
        // target-aware preference, while non-copy X spells finally get a
        // non-zero candidate elevated above the X=0 baseline.
        candidate_x as f64 / max as f64
    }
}

impl TacticalPolicy for XValuePolicy {
    fn id(&self) -> PolicyId {
        PolicyId::XValue
    }

    fn decision_kinds(&self) -> &'static [DecisionKind] {
        &[DecisionKind::ChooseX]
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
        LifePrompt::read(ctx)
            .and_then(|(prompt, x)| prompt.verdict(ctx, sweep, x))
            .or_else(|| cast_for_nothing(ctx, sweep))
            .unwrap_or_else(|| PolicyVerdict::Score {
                delta: self.score(ctx),
                reason: PolicyReason::new("x_value_score"),
            })
    }
}

/// The verdict on announcing X=0 for a spell that then does nothing, when more could be
/// paid. `None` for every other X.
///
/// A payoff for casting the spell at all leaves X=0 to the generic preference.
fn cast_for_nothing(ctx: &PolicyContext<'_>, sweep: &mut PolicySweep<'_>) -> Option<PolicyVerdict> {
    let (
        WaitingFor::ChooseXValue {
            max: 1..,
            pending_cast,
            ..
        },
        GameAction::ChooseX { value: 0 },
    ) = (&ctx.decision.waiting_for, &ctx.candidate.action)
    else {
        return None;
    };
    let (state, spell) = (ctx.state, pending_cast.object_id);
    (pending_cast.activation_ability_index.is_none()
        && x_payment(pending_cast) == XPayment::Mana
        && !cast_may_pay_off_elsewhere(state, spell)
        && spell_does_nothing_at_x_zero(ctx, &mut sweep.stack, state.objects.get(&spell)?))
    .then(|| {
        PolicyVerdict::critical(
            X_ZERO_WASTE_PENALTY,
            PolicyReason::new("x_zero_cast_does_nothing"),
        )
    })
}

/// What the announced X is paid with. An X that costs mana as well as life
/// (Bond of Agony) is `Life`: only the life can lose the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum XPayment {
    Mana,
    Life,
}

/// CR 601.2b + CR 602.2b: read the costs the pending announcement still has to
/// pay, from the cast or activation itself.
pub(crate) fn x_payment(pending: &PendingCast) -> XPayment {
    let additional = pending
        .additional_cost_flow
        .iter()
        .chain(pending.additional_cost_queue.iter().map(|due| &due.cost))
        .filter_map(|cost| match cost {
            AdditionalCost::Required(cost) => Some(cost),
            AdditionalCost::Optional { .. }
            | AdditionalCost::Kicker { .. }
            | AdditionalCost::Choice(_) => None,
        });
    if pending
        .activation_cost
        .iter()
        .chain(additional)
        .any(pays_x_life)
    {
        XPayment::Life
    } else {
        XPayment::Mana
    }
}

fn pays_x_life(cost: &AbilityCost) -> bool {
    match cost {
        AbilityCost::PayLife { amount } => is_exactly_x(amount),
        AbilityCost::Composite { costs } => costs.iter().any(pays_x_life),
        _ => false,
    }
}

fn is_exactly_x(expr: &QuantityExpr) -> bool {
    matches!(expr, QuantityExpr::Ref { qty: QuantityRef::Variable { name } } if name == "X")
}

/// The amounts worth searching, each with its score.
type Rungs = Vec<(u32, f64)>;

/// What the life paid for X can buy.
struct LifePayoff {
    rungs: Rungs,
    /// The largest X that can buy something. The life above it is wasted.
    most: u32,
}

/// Any safe amount that is not a rung.
const OFF_LADDER: f64 = -10.0;

/// One creature the payment can kill: what it is worth and the least X that kills it.
struct Kill {
    value: f64,
    needed: u32,
}

/// How the X needed for several kills adds up.
#[derive(Debug, Clone, Copy)]
enum KillBudget {
    /// CR 601.2d: divided damage pays for each creature separately.
    Divided,
    /// One -X/-X applies to every creature.
    Shared,
}

/// A `ChooseXValue` prompt whose X the AI pays with its own life.
struct LifePrompt<'a> {
    state: &'a GameState,
    player: PlayerId,
    min: u32,
    max: u32,
    pending: &'a PendingCast,
}

impl<'a> LifePrompt<'a> {
    fn read(ctx: &PolicyContext<'a>) -> Option<(Self, u32)> {
        let (
            WaitingFor::ChooseXValue {
                player,
                min,
                max,
                pending_cast,
                ..
            },
            GameAction::ChooseX { value },
        ) = (&ctx.decision.waiting_for, &ctx.candidate.action)
        else {
            return None;
        };
        let prompt = Self {
            state: ctx.state,
            player: *player,
            min: *min,
            max: *max,
            pending: pending_cast,
        };
        (*player == ctx.ai_player && x_payment(pending_cast) == XPayment::Life)
            .then_some((prompt, *value))
    }

    /// `None` leaves the amount to the policy's generic preference for a larger X.
    fn verdict(
        &self,
        ctx: &PolicyContext<'_>,
        sweep: &mut PolicySweep<'_>,
        x: u32,
    ) -> Option<PolicyVerdict> {
        // CR 119.4a: a shared life total pays as one.
        let life = u32::try_from(team_life_total(self.state, self.player)).unwrap_or(0);
        let max_safe = if player_survives_zero_life(self.state, self.player) {
            self.max
        } else {
            // CR 119.4 + CR 704.5a: the payer loses before the spell resolves, so
            // nothing it does can justify this amount. The smallest legal X stays
            // available, because the prompt has to be answered.
            if x >= life && x != self.min {
                return Some(PolicyVerdict::reject(
                    PolicyReason::new("x_life_payment_loses_the_game")
                        .with_fact("life", i64::from(life)),
                ));
            }
            self.max.min(life.saturating_sub(1)).max(self.min)
        };
        let LifePayoff { rungs, most } = self.payoff(ctx, sweep, max_safe)?;
        // The smallest legal X stays available, as above.
        if x > most && x != self.min {
            return Some(PolicyVerdict::reject(
                PolicyReason::new("x_life_payment_buys_nothing").with_fact("most", i64::from(most)),
            ));
        }
        let delta = rungs
            .into_iter()
            .filter(|&(amount, _)| amount == x)
            .map(|(_, score)| score)
            .reduce(f64::max)
            .unwrap_or(OFF_LADDER);
        Some(PolicyVerdict::score(
            delta,
            PolicyReason::new("x_life_payment").with_fact("max_safe", i64::from(max_safe)),
        ))
    }

    /// `None` for a payoff this policy does not read.
    fn payoff(
        &self,
        ctx: &PolicyContext<'_>,
        sweep: &mut PolicySweep<'_>,
        max_safe: u32,
    ) -> Option<LifePayoff> {
        let ability = &self.pending.ability;
        if ability.sub_ability.is_some() || ability.else_ability.is_some() {
            return None;
        }
        match &ability.effect {
            effect @ Effect::DealDamage {
                amount,
                target,
                damage_source: None,
                ..
            } if is_exactly_x(amount)
                && ability.distribute == Some(DistributionUnit::Damage)
                && targets_creatures_only(effect) =>
            {
                let kills = self.damage_kills(ctx, sweep, target, max_safe);
                Some(self.kill_payoff(kills, KillBudget::Divided, max_safe))
            }
            Effect::PumpAll {
                toughness, target, ..
            } if is_signed_x(toughness, "-X") => {
                let kills = self.shrink_kills(target, max_safe);
                Some(self.kill_payoff(kills, KillBudget::Shared, max_safe))
            }
            Effect::Pump { power, target, .. } if is_signed_x(power, "X") => {
                Some(self.growing_payoff(self.lethal_pump(target), max_safe))
            }
            Effect::LoseLife {
                amount,
                target: None,
            } if is_exactly_x(amount) => Some(self.growing_payoff(self.lethal_loss(), max_safe)),
            Effect::Draw { count: amount, .. } | Effect::Endure { amount, .. }
                if is_exactly_x(amount) =>
            {
                Some(self.growing_payoff(None, max_safe))
            }
            _ => None,
        }
    }

    /// A payoff that arrives at thresholds: each amount between two of them pays
    /// life for nothing.
    fn kill_payoff(&self, mut kills: Vec<Kill>, budget: KillBudget, max_safe: u32) -> LifePayoff {
        kills.sort_by_key(|kill| kill.needed);
        let (Some(cheapest), Some(best)) = (
            kills.first(),
            kills
                .iter()
                .reduce(|best, kill| if kill.value > best.value { kill } else { best }),
        ) else {
            return LifePayoff {
                rungs: vec![(self.min, 2.0)],
                most: self.min,
            };
        };
        // CR 601.2d: a division that cannot kill everything kills as many as it can.
        let every = kills.iter().fold(0, |total: u32, kill| match budget {
            KillBudget::Shared => kill.needed,
            KillBudget::Divided => total
                .checked_add(kill.needed)
                .filter(|&sum| sum <= max_safe)
                .unwrap_or(total),
        });
        let most = match budget {
            KillBudget::Shared => max_safe,
            KillBudget::Divided => kills
                .iter()
                .fold(0, |total: u32, kill| total.saturating_add(kill.needed)),
        };
        LifePayoff {
            rungs: vec![
                (max_safe, -1.0),
                (cheapest.needed, 4.0),
                (best.needed, 3.0),
                (every, 2.0),
                (self.min, -2.0),
            ],
            most,
        }
    }

    /// A payoff that grows with every X. `winning` is the least X that makes an
    /// opponent lose; paying more than that buys nothing.
    fn growing_payoff(&self, winning: Option<u32>, max_safe: u32) -> LifePayoff {
        let mut rungs = vec![
            (max_safe.div_ceil(2), 2.0),
            (max_safe, 1.0),
            (self.min.saturating_add(1), -1.0),
            (self.min, -2.0),
        ];
        rungs.extend(
            winning
                .map(|x| x.max(self.min))
                .filter(|&x| x <= max_safe)
                .map(|x| (x, 4.0)),
        );
        LifePayoff {
            rungs,
            most: max_safe,
        }
    }

    fn damage_kills(
        &self,
        ctx: &PolicyContext<'_>,
        sweep: &mut PolicySweep<'_>,
        target: &TargetFilter,
        max_safe: u32,
    ) -> Vec<Kill> {
        let source = self.pending.object_id;
        // The ward helpers read the spell, and the mana it still has to be paid with, from
        // the candidate. An announced X names no spell, so they judge the cast instead.
        let cast = CandidateAction {
            action: GameAction::CastSpell {
                object_id: source,
                card_id: self.pending.card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
            metadata: ctx.candidate.metadata.clone(),
        };
        let cast_ctx = PolicyContext {
            state: ctx.state,
            decision: ctx.decision,
            candidate: &cast,
            ai_player: ctx.ai_player,
            config: ctx.config,
            context: ctx.context,
            cast_facts: None,
            search_depth: ctx.search_depth,
        };
        find_legal_targets(self.state, target, self.player, source)
            .into_iter()
            .filter_map(|target| {
                let TargetRef::Object(id) = target else {
                    return None;
                };
                self.is_opposing_creature(id).then_some(())?;
                // CR 702.21a: a ward the AI can't pay counters the spell, so the target
                // prompt refuses this creature.
                let object = self.state.objects.get(&id)?;
                if ward_cost_against_ai(&cast_ctx, object)
                    .is_some_and(|ward| !can_pay_ward_cost(&cast_ctx, ward, object))
                {
                    return None;
                }
                Some(Kill {
                    needed: sweep.damage(source).lethal_share(&target, max_safe)?,
                    value: evaluate_creature(self.state, id),
                })
            })
            .collect()
    }

    /// CR 704.5f + CR 704.5g: -X/-X lowers toughness, as X -1/-1 counters would.
    fn shrink_kills(&self, affected: &TargetFilter, max_safe: u32) -> Vec<Kill> {
        let source = self.pending.object_id;
        let filter = FilterContext::from_source_with_controller(source, self.player);
        self.state
            .battlefield
            .iter()
            .filter(|&&id| {
                self.is_opposing_creature(id)
                    && matches_target_filter(self.state, id, affected, &filter)
            })
            .filter_map(|&id| {
                let object = self.state.objects.get(&id)?;
                let toughness = u32::try_from(object.toughness(Reader::Outside)?).ok()?;
                Some(Kill {
                    needed: (1..=toughness.min(max_safe)).find(|&x| {
                        CreatureDamageForecast {
                            marked: 0,
                            minus_counters: Some(x),
                            deathtouch: false,
                        }
                        .kills(self.state, object)
                    })?,
                    value: evaluate_creature(self.state, id),
                })
            })
            .collect()
    }

    fn is_opposing_creature(&self, id: ObjectId) -> bool {
        self.state.objects.get(&id).is_some_and(|object| {
            is_opponent(self.state, self.player, object.controller)
                && is_creature_permanent_controlled_by(object, object.controller)
        })
    }

    /// CR 119.3 + CR 704.5a: whether losing its life makes `opponent` lose the game.
    fn can_be_killed_by_life_loss(&self, opponent: PlayerId) -> bool {
        !player_survives_zero_life(self.state, opponent)
            && !player_has_cant_lose_life(self.state, opponent)
    }

    /// The least life each opponent has to lose for one of them to lose the game.
    fn lethal_loss(&self) -> Option<u32> {
        let reaches_opponents = match &self.pending.ability.player_scope {
            Some(PlayerFilter::Opponent) => true,
            Some(PlayerFilter::AllExcept {
                exclude,
                relation: PlayerRelation::All | PlayerRelation::Opponent,
            }) => **exclude == PlayerFilter::Controller,
            _ => false,
        };
        // "Each other player" includes a teammate, whose loss is also the AI's.
        if !reaches_opponents || !teammates(self.state, self.player).is_empty() {
            return None;
        }
        opponents(self.state, self.player)
            .into_iter()
            .filter(|&opponent| self.can_be_killed_by_life_loss(opponent))
            .filter_map(|opponent| u32::try_from(team_life_total(self.state, opponent)).ok())
            .min()
    }

    /// CR 509.1h + CR 510.1a: the least +X/+0 that makes the attack on a player
    /// lethal, once blocks are known and before any combat damage.
    fn lethal_pump(&self, target: &TargetFilter) -> Option<u32> {
        if self.state.phase != Phase::DeclareBlockers {
            return None;
        }
        let combat = self.state.combat.as_ref()?;
        let unblocked = unblocked_attackers(self.state);
        // Each hit is the defender, the power behind it and how often it lands.
        let hits: Vec<(ObjectId, PlayerId, i32, i32)> = combat
            .attackers
            .iter()
            .filter(|attacker| unblocked.contains(&attacker.object_id))
            .filter_map(|attacker| {
                let AttackTarget::Player(defender) = attacker.attack_target else {
                    return None;
                };
                let object = self.state.objects.get(&attacker.object_id)?;
                // CR 702.90b: damage from an infect source causes no life loss.
                if object.controller != self.player || object.has_keyword(&Keyword::Infect) {
                    return None;
                }
                // CR 702.4b: double strike deals combat damage in both steps.
                let strikes = if object.has_keyword(&Keyword::DoubleStrike) {
                    2
                } else {
                    1
                };
                let power = object.power(Reader::Outside).unwrap_or(0).max(0);
                Some((attacker.object_id, defender, power, strikes))
            })
            .collect();
        let pumpable = if self.pending.ability.targets.is_empty() {
            find_legal_targets(self.state, target, self.player, self.pending.object_id)
        } else {
            self.pending.ability.targets.clone()
        };
        hits.iter()
            .filter(|(id, defender, ..)| {
                pumpable.contains(&TargetRef::Object(*id))
                    && self.can_be_killed_by_life_loss(*defender)
            })
            .map(|&(_, defender, _, strikes)| {
                let dealt: i32 = hits
                    .iter()
                    .filter(|hit| hit.1 == defender)
                    .map(|&(_, _, power, strikes)| power.saturating_mul(strikes))
                    .fold(0, i32::saturating_add);
                let missing = team_life_total(self.state, defender).saturating_sub(dealt);
                u32::try_from(missing)
                    .unwrap_or(0)
                    .div_ceil(strikes.unsigned_abs())
            })
            .min()
    }
}

/// Whether a power or toughness change is exactly `signed_x` ("X" or "-X"). The
/// parser carries the sign in the variable's name.
fn is_signed_x(value: &PtValue, signed_x: &str) -> bool {
    match value {
        PtValue::Fixed(_) => false,
        PtValue::Variable(name) => name == signed_x,
        PtValue::Quantity(expr) => signed_x == "X" && is_exactly_x(expr),
    }
}

/// True when any effect in the resolving ability tree references the chosen X
/// via `QuantityRef::Variable { name: "X" }` (directly or wrapped in
/// `Offset`/`Multiply`/`DivideRounded`/`UpTo`/`Power`/`Sum`/`Difference`).
/// Also walks `repeat_for` so cards whose X drives only an iteration count
/// (Disorder in the Court class) are recognised.
fn ability_references_x(ability: &ResolvedAbility) -> bool {
    if effect_references_x(&ability.effect) {
        return true;
    }
    if let Some(expr) = &ability.repeat_for {
        if expr.contains_x() {
            return true;
        }
    }
    if let Some(sub) = &ability.sub_ability {
        if ability_references_x(sub) {
            return true;
        }
    }
    if let Some(else_branch) = &ability.else_ability {
        if ability_references_x(else_branch) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    use engine::ai_support::{ActionMetadata, AiDecisionContext, CandidateAction, TacticalClass};
    use engine::game::scenario::{GameScenario, P0, P1};
    use engine::types::ability::{
        ContinuousModification, Effect as AbilityEffect, QuantityExpr, QuantityRef,
        ResolvedAbility, StaticDefinition, TargetFilter,
    };
    use engine::types::game_state::{CastPaymentMode, PendingCast};
    use engine::types::identifiers::{CardId, ObjectId};
    use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
    use engine::types::phase::Phase;
    use engine::types::CounterType;
    use rand::rngs::SmallRng;
    use rand::SeedableRng;

    fn make_state() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state
    }

    fn fireball_pending_cast() -> PendingCast {
        PendingCast::new(
            ObjectId(42),
            CardId(42),
            ResolvedAbility::new(
                AbilityEffect::DealDamage {
                    amount: QuantityExpr::Ref {
                        qty: QuantityRef::Variable {
                            name: "X".to_string(),
                        },
                    },
                    target: TargetFilter::Any,
                    damage_source: None,
                    excess: None,
                },
                Vec::new(),
                ObjectId(42),
                PlayerId(0),
            ),
            ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Red],
                generic: 0,
            },
        )
    }

    fn helix_pinnacle_pending_activation() -> PendingCast {
        PendingCast::new(
            ObjectId(77),
            CardId(77),
            ResolvedAbility::new(
                AbilityEffect::PutCounter {
                    counter_type: CounterType::Generic("tower".to_string()),
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::Variable {
                            name: "X".to_string(),
                        },
                    },
                    target: TargetFilter::SelfRef,
                },
                Vec::new(),
                ObjectId(77),
                PlayerId(0),
            ),
            ManaCost::Cost {
                shards: vec![ManaCostShard::X],
                generic: 0,
            },
        )
    }

    fn x_quantity() -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        }
    }

    fn colorless_mana(count: usize) -> Vec<ManaUnit> {
        (0..count)
            .map(|_| ManaUnit {
                color: ManaType::Colorless,
                source_id: ObjectId(0),
                pip_id: engine::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: Vec::new(),
                grants: Vec::new(),
                expiry: None,
            })
            .collect()
    }

    fn static_x_definition() -> StaticDefinition {
        StaticDefinition::continuous().modifications(vec![
            ContinuousModification::SetPowerDynamic {
                value: x_quantity(),
            },
            ContinuousModification::SetToughnessDynamic {
                value: x_quantity(),
            },
        ])
    }

    fn static_x_state() -> GameState {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(P0, colorless_mana(4));
        let spell = scenario
            .add_creature_to_hand(P0, "Static X Creature", 0, 0)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::X],
                generic: 0,
            })
            .with_static_definition(static_x_definition())
            .id();
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&spell].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("X-cost creature cast should reach ChooseXValue");
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::ChooseXValue { .. }),
            "cast must stop at ChooseXValue, got {:?}",
            runner.state().waiting_for
        );
        runner.state().clone()
    }

    fn make_ctx<'a>(
        state: &'a GameState,
        decision: &'a AiDecisionContext,
        candidate: &'a CandidateAction,
        config: &'a crate::config::AiConfig,
        ai_context: &'a crate::context::AiContext,
    ) -> PolicyContext<'a> {
        PolicyContext {
            state,
            decision,
            candidate,
            ai_player: PlayerId(0),
            config,
            context: ai_context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        }
    }

    #[test]
    fn helix_pinnacle_put_counter_x_prefers_max_over_zero() {
        let state = make_state();
        let config = crate::config::AiConfig::default();
        let ai_context = crate::context::AiContext::empty(&config.weights);

        let decision = AiDecisionContext {
            waiting_for: WaitingFor::ChooseXValue {
                player: PlayerId(0),
                min: 0,
                max: 3,
                pending_cast: Box::new(helix_pinnacle_pending_activation()),
                convoke_mode: None,
                x_cost_previews: vec![],
            },
            candidates: Vec::new(),
        };

        let cand_zero = CandidateAction {
            action: GameAction::ChooseX { value: 0 },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Selection),
        };
        let cand_three = CandidateAction {
            action: GameAction::ChooseX { value: 3 },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Selection),
        };

        let score_zero = XValuePolicy.score(&make_ctx(
            &state,
            &decision,
            &cand_zero,
            &config,
            &ai_context,
        ));
        let score_three = XValuePolicy.score(&make_ctx(
            &state,
            &decision,
            &cand_three,
            &config,
            &ai_context,
        ));

        assert!(
            score_three > score_zero,
            "Helix Pinnacle X=3 must outscore X=0 (got {score_three} vs {score_zero})"
        );
    }

    #[test]
    fn helix_pinnacle_registry_keeps_x_zero_but_outscores_it() {
        use crate::policies::registry::PolicyRegistry;

        let state = make_state();
        let config = crate::config::AiConfig::default();
        let ai_context = crate::context::AiContext::empty(&config.weights);

        let decision = AiDecisionContext {
            waiting_for: WaitingFor::ChooseXValue {
                player: PlayerId(0),
                min: 0,
                max: 3,
                pending_cast: Box::new(helix_pinnacle_pending_activation()),
                convoke_mode: None,
                x_cost_previews: vec![],
            },
            candidates: Vec::new(),
        };

        let candidates: Vec<CandidateAction> = (0..=3)
            .map(|value| CandidateAction {
                action: GameAction::ChooseX { value },
                metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Selection),
            })
            .collect();

        let env = crate::policies::context::PriorsEnv {
            state: &state,
            decision: &decision,
            ai_player: PlayerId(0),
            config: &config,
            context: &ai_context,
            search_depth: crate::policies::context::SearchDepth::Lookahead,
        };
        let priors = PolicyRegistry::shared().priors(&env, &candidates);

        let prior_zero = priors
            .iter()
            .find(|p| matches!(p.candidate.action, GameAction::ChooseX { value: 0 }))
            .map(|p| p.prior)
            .expect("X=0 candidate must remain legal (issue #3877)");
        let prior_max = priors
            .iter()
            .find(|p| matches!(p.candidate.action, GameAction::ChooseX { value: 3 }))
            .map(|p| p.prior)
            .expect("X=3 candidate present");

        assert!(
            prior_max > prior_zero,
            "Registry priors must elevate max X over X=0 for Helix Pinnacle \
             (got prior_max={prior_max}, prior_zero={prior_zero})"
        );
    }

    #[test]
    fn fireball_choose_x_prefers_max_over_zero() {
        let state = make_state();
        let config = crate::config::AiConfig::default();
        let ai_context = crate::context::AiContext::empty(&config.weights);

        let decision = AiDecisionContext {
            waiting_for: WaitingFor::ChooseXValue {
                player: PlayerId(0),
                min: 0,
                max: 4,
                pending_cast: Box::new(fireball_pending_cast()),
                convoke_mode: None,
                x_cost_previews: vec![],
            },
            candidates: Vec::new(),
        };

        let cand_zero = CandidateAction {
            action: GameAction::ChooseX { value: 0 },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Selection),
        };
        let cand_four = CandidateAction {
            action: GameAction::ChooseX { value: 4 },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Selection),
        };

        let score_zero = XValuePolicy.score(&make_ctx(
            &state,
            &decision,
            &cand_zero,
            &config,
            &ai_context,
        ));
        let score_four = XValuePolicy.score(&make_ctx(
            &state,
            &decision,
            &cand_four,
            &config,
            &ai_context,
        ));

        assert!(
            score_four > score_zero,
            "Fireball X=4 must outscore X=0 (got {score_four} vs {score_zero})"
        );
        assert!(
            score_zero <= 0.0,
            "X=0 must not get a positive bonus from XValuePolicy (got {score_zero})"
        );
    }

    #[test]
    fn registry_priors_elevate_nonzero_x_for_damage_spell() {
        // End-to-end: the full PolicyRegistry (not just XValuePolicy) must
        // produce a higher prior for X > 0 than X = 0 on a damage-X spell.
        // This is the discriminating test: it fails on upstream/main, where no
        // policy scores non-copy X spells and every value gets the uniform
        // floor prior.
        use crate::policies::registry::PolicyRegistry;

        let state = make_state();
        let config = crate::config::AiConfig::default();
        let ai_context = crate::context::AiContext::empty(&config.weights);

        let decision = AiDecisionContext {
            waiting_for: WaitingFor::ChooseXValue {
                player: PlayerId(0),
                min: 0,
                max: 5,
                pending_cast: Box::new(fireball_pending_cast()),
                convoke_mode: None,
                x_cost_previews: vec![],
            },
            candidates: Vec::new(),
        };

        let candidates: Vec<CandidateAction> = (0..=5)
            .map(|value| CandidateAction {
                action: GameAction::ChooseX { value },
                metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Selection),
            })
            .collect();

        let env = crate::policies::context::PriorsEnv {
            state: &state,
            decision: &decision,
            ai_player: PlayerId(0),
            config: &config,
            context: &ai_context,
            search_depth: crate::policies::context::SearchDepth::Lookahead,
        };
        let priors = PolicyRegistry::shared().priors(&env, &candidates);

        let prior_zero = priors
            .iter()
            .find(|p| matches!(p.candidate.action, GameAction::ChooseX { value: 0 }))
            .map(|p| p.prior)
            .expect("X=0 candidate present");
        let prior_max = priors
            .iter()
            .find(|p| matches!(p.candidate.action, GameAction::ChooseX { value: 5 }))
            .map(|p| p.prior)
            .expect("X=5 candidate present");

        assert!(
            prior_max > prior_zero,
            "Registry priors must elevate X=5 over X=0 for Fireball-shape spell \
             (got prior_max={prior_max}, prior_zero={prior_zero})"
        );
    }

    #[test]
    fn registry_priors_elevate_nonzero_x_for_static_definition_spell() {
        use crate::policies::registry::PolicyRegistry;

        let state = static_x_state();
        let config = crate::config::AiConfig::default();
        let ai_context = crate::context::AiContext::empty(&config.weights);
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: Vec::new(),
        };
        let candidates: Vec<CandidateAction> = (0..=4)
            .map(|value| CandidateAction {
                action: GameAction::ChooseX { value },
                metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Selection),
            })
            .collect();

        let env = crate::policies::context::PriorsEnv {
            state: &state,
            decision: &decision,
            ai_player: PlayerId(0),
            config: &config,
            context: &ai_context,
            search_depth: crate::policies::context::SearchDepth::Lookahead,
        };
        let priors = PolicyRegistry::shared().priors(&env, &candidates);

        let prior_zero = priors
            .iter()
            .find(|p| matches!(p.candidate.action, GameAction::ChooseX { value: 0 }))
            .map(|p| p.prior)
            .expect("X=0 candidate present");
        let prior_max = priors
            .iter()
            .find(|p| matches!(p.candidate.action, GameAction::ChooseX { value: 4 }))
            .map(|p| p.prior)
            .expect("X=4 candidate present");

        assert!(
            prior_max > prior_zero,
            "Registry priors must elevate X=4 over X=0 for static-definition X spell \
             (got prior_max={prior_max}, prior_zero={prior_zero})"
        );
    }

    #[test]
    fn choose_action_picks_nonzero_x_for_static_definition_spell() {
        let state = static_x_state();
        let config = crate::config::AiConfig::default();
        let mut rng = SmallRng::seed_from_u64(710);

        let action = crate::choose_action(&state, PlayerId(0), &config, &mut rng);

        match action {
            Some(GameAction::ChooseX { value }) => {
                assert!(value > 0, "AI must not choose X=0 for an X creature")
            }
            other => panic!("expected ChooseX action, got {other:?}"),
        }
    }

    /// CR 107.3 + CR 608.2f: Bonfire of the Damned and Lavalanche do nothing at X=0, so X=0 is
    /// penalized while more can be paid, unless casting them pays off by itself (Guttersnipe).
    #[test]
    fn target_player_sweeps_avoid_x_zero() {
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::zones::Zone;

        let db = crate::test_support::shared_integration_card_db();
        let config = crate::config::AiConfig::default();
        let ai_context = crate::context::AiContext::empty(&config.weights);
        for name in ["Bonfire of the Damned", "Lavalanche"] {
            for payoff in [false, true] {
                let mut scenario = GameScenario::new();
                scenario.at_phase(Phase::PreCombatMain);
                scenario.add_vanilla(P1, 2, 2);
                if payoff {
                    scenario.add_real_card(P0, "Guttersnipe", Zone::Battlefield, db);
                }
                let spell = scenario.add_real_card(P0, name, Zone::Hand, db);
                let pool = [ManaType::Black, ManaType::Red, ManaType::Green]
                    .into_iter()
                    .flat_map(|color| {
                        std::iter::repeat_n(ManaUnit::new(color, ObjectId(0), false, vec![]), 2)
                    })
                    .collect();
                scenario.with_mana_pool(P0, pool);
                let mut runner = scenario.build();
                let card_id = runner.state().objects[&spell].card_id;
                runner
                    .act(GameAction::CastSpell {
                        object_id: spell,
                        card_id,
                        targets: Vec::new(),
                        payment_mode: CastPaymentMode::Auto,
                    })
                    .expect("the cast reaches its target choice");
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("the cast reaches its X choice");
                let state = runner.state();
                assert!(
                    matches!(state.waiting_for, WaitingFor::ChooseXValue { max: 1.., .. }),
                    "{name}: expected a choice of X"
                );
                let decision = AiDecisionContext {
                    waiting_for: state.waiting_for.clone(),
                    candidates: Vec::new(),
                };
                let scores = [0, 1].map(|value| {
                    let candidate = CandidateAction {
                        action: GameAction::ChooseX { value },
                        metadata: ActionMetadata::for_actor(Some(P0), TacticalClass::Selection),
                    };
                    XValuePolicy.verdict(&make_ctx(
                        state,
                        &decision,
                        &candidate,
                        &config,
                        &ai_context,
                    ))
                });
                let penalized = scores.map(|verdict| {
                    matches!(verdict, PolicyVerdict::Score { reason, .. }
                        if reason.kind == "x_zero_cast_does_nothing")
                });
                assert_eq!(penalized, [!payoff, false], "{name}, payoff: {payoff}");
                if !payoff {
                    let mut rng = SmallRng::seed_from_u64(710);
                    let choice = crate::choose_action(state, P0, &config, &mut rng);
                    assert!(
                        matches!(choice, Some(GameAction::ChooseX { value: 1.. })),
                        "{name}: {choice:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn non_x_referencing_effect_does_not_score() {
        // Sanity: a spell whose effect does NOT reference X (only its cost
        // does) should not trigger this policy. Edge case for spells whose
        // effect is fully fixed and X is purely a tax. None ship today but
        // the policy must not over-claim.
        let state = make_state();
        let config = crate::config::AiConfig::default();
        let ai_context = crate::context::AiContext::empty(&config.weights);

        let pending_cast = PendingCast::new(
            ObjectId(99),
            CardId(99),
            ResolvedAbility::new(
                AbilityEffect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                Vec::new(),
                ObjectId(99),
                PlayerId(0),
            ),
            ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Blue],
                generic: 0,
            },
        );

        let decision = AiDecisionContext {
            waiting_for: WaitingFor::ChooseXValue {
                player: PlayerId(0),
                min: 0,
                max: 3,
                pending_cast: Box::new(pending_cast),
                convoke_mode: None,
                x_cost_previews: vec![],
            },
            candidates: Vec::new(),
        };

        let cand_three = CandidateAction {
            action: GameAction::ChooseX { value: 3 },
            metadata: ActionMetadata::for_actor(Some(PlayerId(0)), TacticalClass::Selection),
        };

        let score = XValuePolicy.score(&make_ctx(
            &state,
            &decision,
            &cand_three,
            &config,
            &ai_context,
        ));
        assert_eq!(
            score, 0.0,
            "Effect that doesn't reference X must not contribute (got {score})"
        );
    }

    #[test]
    fn ability_references_x_walks_else_branch() {
        let mut ability = ResolvedAbility::new(
            AbilityEffect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            Vec::new(),
            ObjectId(7),
            PlayerId(0),
        );
        ability.else_ability = Some(Box::new(ResolvedAbility::new(
            AbilityEffect::DealDamage {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            Vec::new(),
            ObjectId(7),
            PlayerId(0),
        )));

        assert!(
            ability_references_x(&ability),
            "XValuePolicy must see X references in else_ability branches"
        );
    }
}
