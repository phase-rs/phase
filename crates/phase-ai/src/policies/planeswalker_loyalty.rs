//! Planeswalker loyalty-ability tactical policy.
//!
//! Two observed blunders (Discord #ai-suggestions):
//!   - The AI plays a planeswalker and does NOT use a loyalty ability that turn.
//!   - The AI fires a value-negative minus that sacrifices the planeswalker for
//!     a single-target combat trick (Quintorius: "-4: target creature gains
//!     double strike") instead of the baseline plus that generates its value.
//!
//! Design — blunder-only penalty. The ONLY thing penalized is the specific
//! blunder: sacrificing/crippling the planeswalker (left at <= 1 loyalty) for a
//! single-target combat trick. Every other loyalty activation — plus abilities,
//! removal, emblems/ultimates, tokens, draw, mass effects, steal, reanimation —
//! earns a modest "use your planeswalker" bonus. This deliberately avoids
//! classifying effect *value* (a "low-value vs high-value" split misclassifies
//! the 76 `CreateEmblem` ultimates as low-value and would suppress them); by
//! penalizing only the combat-trick-sacrifice shape, ultimates and removal are
//! structurally never penalized.
//!
//! Effect-value ranking is NOT this policy's job — `EffectTimingPolicy` and
//! `effect_classify` already reward removal/damage. This policy only encourages
//! using the planeswalker and blocks the one clear self-sacrifice blunder.
//!
//! CR 704.5i: a planeswalker exempt from the zero-loyalty state-based action
//! (e.g. Sanctum Lurker's controller-scoped static, CR 109.5) stays on the
//! battlefield at 0 loyalty, so a combat-trick minus that reaches 0 is not a
//! sacrifice there; the verdict asks the engine's live `zero_loyalty_exempt`
//! authority. The at-or-below-`SACRIFICE_FLOOR` crippling rule still treats a
//! non-zero result (4 -> 1) as a blunder even under an exemption.
//!
//! CR 606.1: Some activated abilities are loyalty abilities (an activated
//! ability with a loyalty symbol in its cost), subject to special rules. The
//! engine gates legality (sorcery speed, once per planeswalker per turn — CR
//! 606.3); this policy only chooses among the legal candidates the engine
//! offers.

use engine::game::object_reads::Reader;
use engine::game::sba::zero_loyalty_exempt;
use engine::types::ability::{
    AbilityCost, ContinuousModification, Effect, StaticDefinition, TargetFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::GameState;
use engine::types::player::PlayerId;

use super::context::PolicyContext;
use super::effect_classify::{effect_polarity, EffectPolarity};
use super::registry::{DecisionKind, PolicyId, PolicyReason, PolicyVerdict, TacticalPolicy};
use crate::features::DeckFeatures;

/// Bonus for activating a loyalty ability — "use your planeswalker." Applied to
/// plus abilities and every non-blunder minus. Beats passing.
const USE_BONUS: f64 = 1.5;

/// Penalty for sacrificing/crippling the planeswalker on a single-target combat
/// trick. Net well below `USE_BONUS`, so a plus on the same planeswalker wins.
const SACRIFICE_PENALTY: f64 = 5.0;

/// A minus is a sacrifice blunder when it leaves the planeswalker at or below
/// this loyalty (dead/dying, or one ping from it). A result at exactly 0 is not
/// a blunder when the engine's live CR 704.5i authority keeps the planeswalker
/// alive (e.g. an AI-owned Sanctum Lurker); a non-zero result (4 -> 1) stays
/// penalized even under an exemption.
const SACRIFICE_FLOOR: i32 = 1;

pub struct PlaneswalkerLoyaltyPolicy;

impl TacticalPolicy for PlaneswalkerLoyaltyPolicy {
    fn id(&self) -> PolicyId {
        PolicyId::PlaneswalkerLoyalty
    }

    fn decision_kinds(&self) -> &'static [DecisionKind] {
        &[DecisionKind::ActivateAbility]
    }

    fn activation(
        &self,
        _features: &DeckFeatures,
        _state: &GameState,
        _player: PlayerId,
    ) -> Option<f32> {
        // Applies to every deck; the verdict's planeswalker+loyalty guard
        // self-gates (non-loyalty / non-PW activations return _na).
        // activation-constant: planeswalker loyalty-ability choice, universal.
        Some(1.0)
    }

    fn verdict(&self, ctx: &PolicyContext<'_>) -> PolicyVerdict {
        let na = || PolicyVerdict::Score {
            delta: 0.0,
            reason: PolicyReason::new("planeswalker_loyalty_na"),
        };

        let (source_id, ability_index) = match &ctx.candidate.action {
            GameAction::ActivateAbility {
                source_id,
                ability_index,
                ..
            } => (*source_id, *ability_index),
            _ => return na(),
        };

        let Some(obj) = ctx.state.objects.get(&source_id) else {
            return na();
        };
        if !obj.card_types.core_types.contains(&CoreType::Planeswalker) {
            return na();
        }
        let Some(ability) = obj.abilities.get(ability_index) else {
            return na();
        };
        // CR 606.1: only loyalty-cost abilities are scored here.
        let amount = match &ability.cost {
            Some(AbilityCost::Loyalty { amount }) => *amount,
            _ => return na(),
        };

        let score = |delta: f64, kind: &'static str| PolicyVerdict::Score {
            delta,
            reason: PolicyReason::new(kind),
        };

        // Plus / zero: always good — build loyalty and get value.
        if amount >= 0 {
            return score(USE_BONUS, "planeswalker_plus_ability");
        }

        // Minus: penalize ONLY the self-sacrifice-for-a-combat-trick blunder.
        // A minus that reaches 0 loyalty is not a sacrifice when the engine's live
        // zero-loyalty exemption authority (CR 704.5i, e.g. Sanctum Lurker's
        // controller-scoped static, CR 109.5) keeps the planeswalker on the
        // battlefield. Card-local predicates and the non-zero floor short-circuit
        // first, so plus abilities, ultimates, removal minuses, above-floor
        // tricks, and a trick left at SACRIFICE_FLOOR (4 -> 1) do not pay for
        // the authority call. A trick leaving the planeswalker at 1 loyalty is
        // still crippled and remains penalized even under an exemption.
        // CR 306.5c: a planeswalker's loyalty is the number of loyalty counters on it.
        let loyalty = obj.loyalty(Reader::Outside).unwrap_or(0) as i32;
        let resulting_loyalty = loyalty + amount;
        let is_sacrifice_blunder = is_combat_trick(&ability.effect)
            && resulting_loyalty <= SACRIFICE_FLOOR
            && (resulting_loyalty > 0 || !zero_loyalty_exempt(ctx.state, source_id));
        if is_sacrifice_blunder {
            return score(
                -SACRIFICE_PENALTY,
                "planeswalker_minus_sacrifices_for_trick",
            );
        }
        // All other minuses (removal, emblem/ultimate, tokens, draw, mass,
        // steal, reanimate, or an affordable trick): use your planeswalker.
        score(USE_BONUS, "planeswalker_minus_ability")
    }
}

/// A single-target *beneficial* P/T-or-keyword buff — the marginal "combat
/// trick" class. Both arms exclude negative-pump removal (e.g. "target
/// opponent's creature gets -3/-3", which is `Effect::Pump` with negative P/T)
/// so removal minuses are never treated as tricks.
fn is_combat_trick(effect: &Effect) -> bool {
    match effect {
        // Beneficial ⇒ non-negative P/T (effect_polarity's sign rule), so
        // negative/shrink pumps are excluded.
        Effect::Pump { .. } => matches!(effect_polarity(effect), EffectPolarity::Beneficial),
        // A grant scoped to the single targeted creature (ParentTarget), whose
        // every modification is a beneficial buff. A team anthem has
        // `affected: Typed{controller: You}` and falls through.
        Effect::GenericEffect {
            static_abilities, ..
        } => {
            !static_abilities.is_empty()
                && static_abilities.iter().all(static_is_single_target_buff)
        }
        _ => false,
    }
}

fn static_is_single_target_buff(sd: &StaticDefinition) -> bool {
    matches!(sd.affected, Some(TargetFilter::ParentTarget))
        && !sd.modifications.is_empty()
        && sd.modifications.iter().all(is_beneficial_buff_mod)
}

fn is_beneficial_buff_mod(m: &ContinuousModification) -> bool {
    match m {
        ContinuousModification::AddKeyword { .. } => true,
        ContinuousModification::AddPower { value }
        | ContinuousModification::AddToughness { value } => *value >= 0,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::ai_support::{ActionMetadata, AiDecisionContext, CandidateAction, TacticalClass};
    use engine::game::scenario::GameScenario;
    use engine::game::zones::create_object;
    use engine::types::ability::{
        AbilityDefinition, AbilityKind, ControllerRef, PtValue, QuantityExpr, TypedFilter,
    };
    use engine::types::game_state::{GameState, WaitingFor};
    use engine::types::identifiers::{CardId, ObjectId};
    use engine::types::keywords::Keyword;
    use engine::types::phase::Phase;
    use engine::types::statics::StaticMode;
    use engine::types::zones::Zone;
    use std::sync::Arc;

    use crate::config::AiConfig;
    use crate::context::AiContext;

    const AI: PlayerId = PlayerId(0);

    /// Single-target double-strike grant (Quintorius shape): GenericEffect with
    /// `affected: ParentTarget`, AddKeyword mod.
    fn single_target_double_strike() -> Effect {
        grant_effect(Some(TargetFilter::ParentTarget), Keyword::DoubleStrike)
    }

    fn grant_effect(affected: Option<TargetFilter>, keyword: Keyword) -> Effect {
        Effect::GenericEffect {
            static_abilities: vec![StaticDefinition {
                origin: Default::default(),
                mode: StaticMode::Continuous,
                affected,
                modifications: vec![ContinuousModification::AddKeyword { keyword }],
                condition: None,
                per_player_condition: None,
                affected_zone: None,
                effect_zone: None,
                active_zones: Vec::new(),
                characteristic_defining: false,
                description: None,
                attack_defended: None,
                source_controller: None,
                source_object: None,
                bypass_beneficiary: None,
                protection_does_not_remove: None,
                room_door: None,
                granting_object: None,
                bound_actor: None,
            }],
            target: None,
            duration: None,
            end_cost: None,
        }
    }

    /// Battlefield planeswalker controlled by the AI with `loyalty` and a single
    /// activated loyalty ability (`Loyalty{amount}`, effect `effect`) at index 0.
    fn pw_with_loyalty_ability(
        state: &mut GameState,
        loyalty: u32,
        amount: i32,
        effect: Effect,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(1),
            AI,
            "Walker".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Planeswalker);
        obj.set_loyalty(Some(loyalty));
        let mut ability = AbilityDefinition::new(AbilityKind::Activated, effect);
        ability.cost = Some(AbilityCost::Loyalty { amount });
        Arc::make_mut(&mut obj.abilities).push(ability);
        id
    }

    fn loyalty_verdict_for_ability(
        state: &GameState,
        source_id: ObjectId,
        ability_index: usize,
    ) -> PolicyVerdict {
        let candidate = CandidateAction {
            action: GameAction::ActivateAbility {
                source_id,
                ability_index,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            },
            metadata: ActionMetadata::for_actor(Some(AI), TacticalClass::Ability),
        };
        let decision = AiDecisionContext {
            waiting_for: WaitingFor::Priority { player: AI },
            candidates: Vec::new(),
        };
        let config = AiConfig::default();
        let context = AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate: &candidate,
            ai_player: AI,
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        PlaneswalkerLoyaltyPolicy.verdict(&ctx)
    }

    fn loyalty_verdict(state: &GameState, source_id: ObjectId) -> PolicyVerdict {
        loyalty_verdict_for_ability(state, source_id, 0)
    }

    /// Score the loyalty activation the engine itself offers for `source_id`:
    /// find the matching `GameAction::ActivateAbility` candidate in
    /// `engine::ai_support::build_decision_context(state)` (the engine-issued
    /// legal-action list, not a hand-built `CandidateAction`) and run
    /// `PlaneswalkerLoyaltyPolicy::verdict` on it.
    fn offered_loyalty_verdict(
        state: &GameState,
        source_id: ObjectId,
        ability_index: usize,
    ) -> PolicyVerdict {
        let decision = engine::ai_support::build_decision_context(state);
        assert!(matches!(
            decision.waiting_for,
            WaitingFor::Priority { player } if player == AI
        ));
        let candidate = decision
            .candidates
            .iter()
            .find(|candidate| {
                matches!(
                    candidate.action,
                    GameAction::ActivateAbility { source_id: s, ability_index: a, .. }
                        if s == source_id && a == ability_index
                )
            })
            .expect(
                "engine-issued decision context must offer the planeswalker's loyalty activation",
            );
        let config = AiConfig::default();
        let context = AiContext::empty(&config.weights);
        let ctx = PolicyContext {
            state,
            decision: &decision,
            candidate,
            ai_player: AI,
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: crate::policies::context::SearchDepth::Root,
        };
        PlaneswalkerLoyaltyPolicy.verdict(&ctx)
    }

    fn assert_score(verdict: PolicyVerdict, expect_kind: &str, expect_delta: f64) {
        match verdict {
            PolicyVerdict::Score { delta, reason } => {
                assert_eq!(reason.kind, expect_kind, "reason kind");
                assert_eq!(delta, expect_delta, "delta");
            }
            PolicyVerdict::Reject { .. } => panic!("unexpected reject"),
        }
    }

    #[test]
    fn plus_ability_rewarded() {
        let mut state = GameState::new_two_player(42);
        let id = pw_with_loyalty_ability(
            &mut state,
            3,
            1,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        assert_score(
            loyalty_verdict(&state, id),
            "planeswalker_plus_ability",
            USE_BONUS,
        );
    }

    #[test]
    fn removal_minus_rewarded() {
        let mut state = GameState::new_two_player(42);
        let id = pw_with_loyalty_ability(
            &mut state,
            5,
            -3,
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
        );
        assert_score(
            loyalty_verdict(&state, id),
            "planeswalker_minus_ability",
            USE_BONUS,
        );
    }

    /// BLOCKER-1 regression: a deep self-sacrificing ultimate (CreateEmblem,
    /// which the effect_profile flag set misses) must NOT be penalized.
    #[test]
    fn emblem_ultimate_not_penalized() {
        let mut state = GameState::new_two_player(42);
        let id = pw_with_loyalty_ability(
            &mut state,
            7,
            -7,
            Effect::CreateEmblem {
                kind: Default::default(),
                statics: Vec::new(),
                triggers: Vec::new(),
            },
        );
        assert_score(
            loyalty_verdict(&state, id),
            "planeswalker_minus_ability",
            USE_BONUS,
        );
    }

    /// #4e discriminator: a single-target combat trick that sacrifices the
    /// planeswalker (loyalty 4, -4 → 0) is penalized.
    #[test]
    fn combat_trick_sacrificing_pw_penalized() {
        let mut state = GameState::new_two_player(42);
        let id = pw_with_loyalty_ability(&mut state, 4, -4, single_target_double_strike());
        assert_score(
            loyalty_verdict(&state, id),
            "planeswalker_minus_sacrifices_for_trick",
            -SACRIFICE_PENALTY,
        );
    }

    /// An affordable combat trick (loyalty 6, -2 → 4, above SACRIFICE_FLOOR) is
    /// NOT a blunder — just use-credit.
    #[test]
    fn combat_trick_pw_survives_not_penalized() {
        let mut state = GameState::new_two_player(42);
        let id = pw_with_loyalty_ability(&mut state, 6, -2, single_target_double_strike());
        assert_score(
            loyalty_verdict(&state, id),
            "planeswalker_minus_ability",
            USE_BONUS,
        );
    }

    /// A board-wide buff (`affected: Typed{controller: You}`) is not a
    /// single-target trick even when it sacrifices the planeswalker.
    #[test]
    fn team_anthem_minus_not_a_trick() {
        let mut state = GameState::new_two_player(42);
        let anthem = grant_effect(
            Some(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::You),
            )),
            Keyword::Trample,
        );
        let id = pw_with_loyalty_ability(&mut state, 3, -3, anthem);
        assert_score(
            loyalty_verdict(&state, id),
            "planeswalker_minus_ability",
            USE_BONUS,
        );
    }

    /// BLOCKER-2 regression: a negative-pump removal minus ("-3/-3 to an
    /// opponent's creature") must NOT be flagged as a combat trick.
    #[test]
    fn removal_minus_negative_pump_not_penalized() {
        let mut state = GameState::new_two_player(42);
        let neg_pump = Effect::Pump {
            power: PtValue::Fixed(-3),
            toughness: PtValue::Fixed(-3),
            target: TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
        };
        let id = pw_with_loyalty_ability(&mut state, 3, -3, neg_pump);
        assert_score(
            loyalty_verdict(&state, id),
            "planeswalker_minus_ability",
            USE_BONUS,
        );
    }

    #[test]
    fn non_planeswalker_activation_na() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(2),
            AI,
            "Rock".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        ability.cost = Some(AbilityCost::Tap);
        Arc::make_mut(&mut obj.abilities).push(ability);
        assert_score(loyalty_verdict(&state, id), "planeswalker_loyalty_na", 0.0);
    }

    #[test]
    fn non_loyalty_planeswalker_ability_na() {
        let mut state = GameState::new_two_player(42);
        // A planeswalker with a mana-cost (non-loyalty) activated ability.
        let id = pw_with_loyalty_ability(&mut state, 4, 1, Effect::Proliferate);
        // Overwrite the cost with a non-loyalty cost.
        let obj = state.objects.get_mut(&id).unwrap();
        Arc::make_mut(&mut obj.abilities)[0].cost = Some(AbilityCost::Tap);
        assert_score(loyalty_verdict(&state, id), "planeswalker_loyalty_na", 0.0);
    }

    /// F3 reach + RR10a preservation: real printed Ajani, Caller of the Pride
    /// parsed from verbatim Oracle text at 3 loyalty, activating its `[−3]`
    /// combat-trick minus (flying + double strike, `is_combat_trick` true):
    /// resulting loyalty 3 + (−3) = 0. Every board has a legal creature target
    /// (real printed Grizzly Bears) and starts at main-phase priority, so the
    /// scored activation candidate comes from
    /// `engine::ai_support::build_decision_context` (the engine-issued
    /// legal-action list, not a hand-built `CandidateAction`; CR 606.3).
    /// With an AI-owned Sanctum Lurker, Ajani is exempt from CR 704.5i's
    /// zero-loyalty state-based action (controller scope per CR 109.5, CR
    /// 704.3), stays at 0 (CR 306.5c), and the activation is not a sacrifice
    /// (`USE_BONUS`, "planeswalker_minus_ability"). With no Lurker or a
    /// P1-owned Lurker, P0's Ajani is not protected by P1's Lurker (CR 109.5),
    /// so reaching 0 puts it into its owner's graveyard by CR 704.5i and the
    /// combat-trick sacrifice penalty applies. At 4 loyalty with an AI-owned
    /// Lurker, `[−3]` leaves 1 loyalty at `SACRIFICE_FLOOR` (> 0): the
    /// existing policy floor rule still penalizes the crippled planeswalker.
    /// Revert guard: at base head the AI-owned Lurker 3 -> 0 leg returns
    /// `-SACRIFICE_PENALTY`.
    #[test]
    fn protected_ajani_minus_is_not_scored_as_a_sacrifice() {
        const SANCTUM_LURKER_ORACLE: &str = "When this creature enters, empower Jace 1.\n\
Planeswalkers you control aren't put into their owners' graveyards for having 0 loyalty.\n\
Planeswalkers you control have \"[+2]: This planeswalker deals 1 damage to each opponent and you gain 1 life.\"";
        const AJANI_CALLER_OF_THE_PRIDE_ORACLE: &str =
            "[+1]: Put a +1/+1 counter on up to one target creature.\n\
[\u{2212}3]: Target creature gains flying and double strike until end of turn.\n\
[\u{2212}8]: Create X 2/2 white Cat creature tokens, where X is your life total.";

        for (loyalty, lurker_owner, expect_kind, expect_delta) in [
            (3u32, Some(AI), "planeswalker_minus_ability", USE_BONUS),
            (
                3,
                None,
                "planeswalker_minus_sacrifices_for_trick",
                -SACRIFICE_PENALTY,
            ),
            (
                3,
                Some(PlayerId(1)),
                "planeswalker_minus_sacrifices_for_trick",
                -SACRIFICE_PENALTY,
            ),
            (
                4,
                Some(AI),
                "planeswalker_minus_sacrifices_for_trick",
                -SACRIFICE_PENALTY,
            ),
        ] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let bears = scenario.add_creature(AI, "Grizzly Bears", 2, 2).id();
            if let Some(owner) = lurker_owner {
                scenario.add_creature_from_oracle(
                    owner,
                    "Sanctum Lurker",
                    3,
                    2,
                    SANCTUM_LURKER_ORACLE,
                );
            }
            let ajani = scenario
                .add_planeswalker_from_oracle(
                    AI,
                    "Ajani, Caller of the Pride",
                    "Ajani",
                    loyalty,
                    AJANI_CALLER_OF_THE_PRIDE_ORACLE,
                )
                .id();
            let mut runner = scenario.build();
            engine::game::layers::evaluate_layers(runner.state_mut());
            let state = runner.state();
            assert!(matches!(
                state.waiting_for,
                WaitingFor::Priority { player } if player == AI
            ));
            assert!(
                state.objects.get(&bears).is_some_and(|obj| {
                    obj.zone == Zone::Battlefield
                        && obj.card_types.core_types.contains(&CoreType::Creature)
                }),
                "reach guard: every board must have a legal creature target for Ajani's [−3]"
            );
            let minus_three_index = state.objects[&ajani]
                .abilities
                .iter()
                .position(|ability| {
                    matches!(ability.cost, Some(AbilityCost::Loyalty { amount: -3 }))
                })
                .expect("real parsed Ajani must have its [−3] loyalty ability");
            assert!(
                is_combat_trick(&state.objects[&ajani].abilities[minus_three_index].effect),
                "real parsed Ajani [−3] (flying + double strike, ParentTarget) must reach is_combat_trick"
            );
            assert_score(
                offered_loyalty_verdict(state, ajani, minus_three_index),
                expect_kind,
                expect_delta,
            );
        }
    }
}
