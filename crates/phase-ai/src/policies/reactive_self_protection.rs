//! Reactive self-protection tactical policy.
//!
//! Rejects the AI casting OR activating "save yourself" effects without a
//! payoff. Casts retain the broad immediate-threat/combat gate; activated
//! object-protection abilities require an exact recipient, an answerable stack
//! threat, or a concrete combat interaction. Empirically observed: AI casting
//! Teferi's Protection on turn 3 against an empty board; AI repeatedly paying
//! "discard a card: ~ gains protection from everything" until its hand is empty;
//! AI activating Sylvan Safekeeper ("sacrifice a land: target creature you
//! control gains shroud") on turn 1 for no reason (issue #771); and AI paying 3
//! life for Arco-Flagellant's indestructible grant once every turn.
//!
//! Classification and threat assessment live in `self_protection_classify` —
//! this policy is the spell/activation gate only. Land-sacrifice outlets also
//! pass through `SacrificeLandProtectionPolicy` for defense in depth.
//!
//! CR 117.1a: instants can be cast at any time priority is held — leaving
//! protection in hand for the moment a threat arrives is strictly better
//! than burning it pre-emptively.

use engine::types::ability::{CostCategory, Effect};
use engine::types::actions::GameAction;
use engine::types::game_state::GameState;
use engine::types::player::PlayerId;

use super::context::PolicyContext;
use super::registry::{DecisionKind, PolicyId, PolicyReason, PolicyVerdict, TacticalPolicy};
use super::self_protection_classify::{
    any_immediate_threat, combat_step_allows_protection, is_self_protection_effect,
    self_protection_activation_payoff,
};
use crate::cast_facts::collect_definition_effects;
use crate::features::DeckFeatures;

pub struct ReactiveSelfProtectionPolicy;

impl TacticalPolicy for ReactiveSelfProtectionPolicy {
    fn id(&self) -> PolicyId {
        PolicyId::ReactiveSelfProtection
    }

    fn decision_kinds(&self) -> &'static [DecisionKind] {
        &[DecisionKind::CastSpell, DecisionKind::ActivateAbility]
    }

    fn activation(
        &self,
        _features: &DeckFeatures,
        _state: &GameState,
        _player: PlayerId,
    ) -> Option<f32> {
        // activation-constant: classifier-gated reactive self-protection policy.
        Some(1.0)
    }

    fn verdict(&self, ctx: &PolicyContext<'_>) -> PolicyVerdict {
        self.verdict_in_sweep(
            ctx,
            &mut super::context::PolicySweep::new(ctx.state, ctx.decision),
        )
    }

    fn verdict_in_sweep(
        &self,
        ctx: &PolicyContext<'_>,
        sweep: &mut super::context::PolicySweep<'_>,
    ) -> PolicyVerdict {
        if let GameAction::ActivateAbility { source_id, .. } = &ctx.candidate.action {
            let Some(ability) = ctx.effective_activated_ability() else {
                return PolicyVerdict::neutral(PolicyReason::new("reactive_self_protection_na"));
            };
            let protections: Vec<_> = collect_definition_effects(&ability)
                .into_iter()
                .filter(|effect| is_self_protection_effect(effect))
                .collect();
            // Paying for regeneration with a sacrifice or a discard may be the point
            // (Goblin Turncoat), so only a cost that buys nothing else is judged.
            let cost_may_be_the_point = protections
                .iter()
                .all(|effect| matches!(effect, Effect::Regenerate { .. }))
                && ability.cost_categories().iter().any(|category| {
                    matches!(
                        category,
                        CostCategory::SacrificesPermanent | CostCategory::Discards
                    )
                });
            if protections.is_empty() || cost_may_be_the_point {
                return PolicyVerdict::neutral(PolicyReason::new("reactive_self_protection_na"));
            }
            return match self_protection_activation_payoff(
                &mut sweep.stack,
                ctx.ai_player,
                *source_id,
                &ability,
            ) {
                Some(true) => PolicyVerdict::neutral(PolicyReason::new(
                    "reactive_self_protection_exact_payoff",
                )),
                Some(false) => PolicyVerdict::Reject {
                    reason: PolicyReason::new("reactive_self_protection_no_payoff"),
                },
                None => {
                    PolicyVerdict::neutral(PolicyReason::new("reactive_self_protection_unmodeled"))
                }
            };
        }

        if !matches!(ctx.candidate.action, GameAction::CastSpell { .. }) {
            return PolicyVerdict::neutral(PolicyReason::new("reactive_self_protection_na"));
        }

        let Some(cast_facts) = ctx.cast_facts() else {
            return PolicyVerdict::neutral(PolicyReason::new("reactive_self_protection_na"));
        };
        let spell_effects: Vec<_> = cast_facts
            .primary_effects
            .iter()
            .flat_map(|ability| collect_definition_effects(ability))
            .collect();
        // A mixed chain or modal spell may have a valuable non-protection line.
        // Reject the cast only when every reachable spell effect is itself a
        // self-protection effect; otherwise preserve the existing fail-open.
        let is_protection_spell =
            !spell_effects.is_empty() && spell_effects.into_iter().all(is_self_protection_effect);
        if !is_protection_spell {
            return PolicyVerdict::neutral(PolicyReason::new("reactive_self_protection_na"));
        }

        if any_immediate_threat(ctx.state, ctx.ai_player) {
            return PolicyVerdict::neutral(PolicyReason::new(
                "reactive_self_protection_threat_present",
            ));
        }

        if combat_step_allows_protection(ctx.state) {
            return PolicyVerdict::neutral(PolicyReason::new(
                "reactive_self_protection_combat_payoff",
            ));
        }

        PolicyVerdict::Reject {
            reason: PolicyReason::new("reactive_self_protection_no_payoff"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::self_protection_classify::THREAT_FLOOR;
    use super::*;
    use engine::ai_support::{ActionMetadata, AiDecisionContext, CandidateAction, TacticalClass};
    use engine::game::object_reads::Reader;
    use engine::game::scenario::GameScenario;
    use engine::game::zones::create_object;
    use engine::types::ability::{
        AbilityDefinition, AbilityKind, ContinuousModification, ControllerRef, Effect,
        QuantityExpr, ResolvedAbility, StaticDefinition, TargetFilter, TargetRef, TypedFilter,
    };
    use engine::types::card_type::CoreType;
    use engine::types::game_state::{StackEntry, StackEntryKind, WaitingFor};
    use engine::types::identifiers::{CardId, ObjectId};
    use engine::types::keywords::Keyword;
    use engine::types::mana::ManaCost;
    use engine::types::phase::Phase;
    use engine::types::statics::StaticMode;
    use engine::types::zones::Zone;
    use std::sync::Arc;

    use crate::config::AiConfig;
    use crate::context::AiContext;
    use crate::eval::threat_level;

    const AI: PlayerId = PlayerId(0);

    fn grant_effect(
        affected: Option<TargetFilter>,
        target: Option<TargetFilter>,
        keyword: Keyword,
    ) -> Effect {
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
            target,
            duration: None,
            end_cost: None,
        }
    }

    fn ai_object_with_activated_ability(
        state: &mut GameState,
        ability: AbilityDefinition,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(1),
            AI,
            "Self-Protector".to_string(),
            Zone::Battlefield,
        );
        Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(ability);
        id
    }

    fn ai_object_with_activated(state: &mut GameState, effect: Effect) -> ObjectId {
        ai_object_with_activated_ability(
            state,
            AbilityDefinition::new(AbilityKind::Activated, effect),
        )
    }

    fn activate_verdict(state: &GameState, source_id: ObjectId) -> PolicyVerdict {
        let candidate = CandidateAction {
            action: GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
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
        ReactiveSelfProtectionPolicy.verdict(&ctx)
    }

    /// A sacrifice or a discard paid for regeneration may be the point of paying it, so this
    /// policy has no opinion there. Any other cost buys only the shield.
    #[test]
    fn regeneration_is_judged_unless_its_cost_may_be_the_point() {
        for (name, oracle, expected) in [
            (
                "Deepwood Ghoul",
                "Pay 2 life: Regenerate this creature.",
                "reactive_self_protection_no_payoff",
            ),
            (
                "Goblin Turncoat",
                "Sacrifice a Goblin: Regenerate this creature.",
                "reactive_self_protection_na",
            ),
        ] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let source = scenario
                .add_creature_from_oracle(AI, name, 2, 1, oracle)
                .id();
            let verdict = activate_verdict(scenario.build().state(), source);
            let (PolicyVerdict::Reject { reason } | PolicyVerdict::Score { reason, .. }) = verdict;
            assert_eq!(reason.kind, expected, "{name}");
        }
    }

    /// The AI's own sweeper on the stack is a threat to its creature like any other, unless
    /// it rules regeneration out (CR 701.19c).
    #[test]
    fn regeneration_answers_the_ais_own_sweeper() {
        for (name, oracle, expected) in [
            (
                "Day of Judgment",
                "Destroy all creatures.",
                "reactive_self_protection_exact_payoff",
            ),
            (
                "Wrath of God",
                "Destroy all creatures. They can't be regenerated.",
                "reactive_self_protection_no_payoff",
            ),
        ] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let ghoul = scenario
                .add_creature_from_oracle(
                    AI,
                    "Deepwood Ghoul",
                    2,
                    1,
                    "Pay 2 life: Regenerate this creature.",
                )
                .id();
            let sweeper = scenario
                .add_spell_to_hand_from_oracle(AI, name, false, oracle)
                .id();
            let mut runner = scenario.build();
            let card_id = runner.state().objects[&sweeper].card_id;
            runner
                .act(GameAction::CastSpell {
                    object_id: sweeper,
                    card_id,
                    targets: vec![],
                    payment_mode: engine::types::game_state::CastPaymentMode::Auto,
                })
                .expect("cast the sweeper");
            assert_eq!(runner.state().stack.len(), 1, "reach guard: {name}");
            let verdict = activate_verdict(runner.state(), ghoul);
            let (PolicyVerdict::Reject { reason } | PolicyVerdict::Score { reason, .. }) = verdict;
            assert_eq!(reason.kind, expected, "{name}");
        }
    }

    #[test]
    fn adanto_vanguard_can_survive_marked_damage_after_torment_shrinks_it() {
        use engine::game::scenario::{GameRunner, P0, P1};
        use engine::types::counter::CounterType;
        use engine::types::game_state::CastPaymentMode;
        use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};

        for anthem in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.with_mana_pool(
                P0,
                vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 3],
            );
            let vanguard = scenario.add_creature_from_oracle(
                P0, "Adanto Vanguard", 1, 1,
                "As long as this creature is attacking, it gets +2/+0.\nPay 4 life: This creature gains indestructible until end of turn. (Damage and effects that say \"destroy\" don't destroy it.)",
            ).id();
            if anthem {
                scenario.add_enchantment_from_oracle(
                    P0,
                    "Glorious Anthem",
                    "Creatures you control get +1/+1.",
                );
            }
            let ballista = scenario.add_creature_from_oracle(
                P1, "Walking Ballista", 0, 0,
                "This creature enters with X +1/+1 counters on it.\n{4}: Put a +1/+1 counter on this creature.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target.",
            ).as_artifact_creature().with_plus_counters(3).id();
            let torment = scenario.add_enchantment_to_hand_from_oracle(
                P0, "Everlasting Torment",
                "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
            ).with_mana_cost(parse_mtgjson_mana_cost("{2}{B/R}")).id();
            let mut runner = scenario.build();
            engine::game::layers::evaluate_layers(runner.state_mut());
            let ping_index = runner.state().objects[&ballista]
                .abilities
                .iter()
                .position(|ability| matches!(ability.effect.as_ref(), Effect::DealDamage { .. }))
                .expect("Ballista has a damage activation");
            let announce_ping = |runner: &mut GameRunner| {
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { player: P0 }
                ));
                runner
                    .act(GameAction::PassPriority)
                    .expect("give Ballista's controller priority");
                runner
                    .act(GameAction::ActivateAbility {
                        source_id: ballista,
                        ability_index: ping_index,
                        payment_mode: CastPaymentMode::Auto,
                    })
                    .expect("announce Ballista's ping");
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(vanguard)),
                    })
                    .expect("target the Vanguard");
                assert_eq!(runner.state().stack.len(), 1);
                assert_eq!(runner.state().stack[0].source_id, ballista);
            };
            if anthem {
                announce_ping(&mut runner);
                runner.resolve_top();
                assert_eq!(
                    runner.state().objects[&vanguard].damage_marked(Reader::Outside),
                    1
                );
                assert_eq!(
                    runner.state().objects[&vanguard].toughness(Reader::Outside),
                    Some(2)
                );
            }
            runner
                .cast(torment)
                .resolve()
                .assert_zone(&[torment], Zone::Battlefield);
            announce_ping(&mut runner);
            if matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P1 }
            ) {
                runner
                    .act(GameAction::PassPriority)
                    .expect("give the Vanguard's controller priority");
            }
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
            let index = runner.state().objects[&vanguard]
                .abilities
                .iter()
                .position(|ability| ability.kind == AbilityKind::Activated)
                .expect("Vanguard has a protection activation");
            let action = GameAction::ActivateAbility {
                source_id: vanguard,
                ability_index: index,
                payment_mode: CastPaymentMode::Auto,
            };
            let decision = engine::ai_support::build_decision_context(runner.state());
            let candidate = decision
                .candidates
                .iter()
                .find(|candidate| candidate.action == action)
                .expect("Vanguard's activation is legal");
            let config = AiConfig::default();
            let context = AiContext::empty(&config.weights);
            let verdict = ReactiveSelfProtectionPolicy.verdict(&PolicyContext {
                state: runner.state(),
                decision: &decision,
                candidate,
                ai_player: AI,
                config: &config,
                context: &context,
                cast_facts: None,
                search_depth: crate::policies::context::SearchDepth::Root,
            });
            if anthem {
                assert!(matches!(verdict, PolicyVerdict::Score { reason, .. }
                    if reason.kind == "reactive_self_protection_unmodeled"
                    || reason.kind == "reactive_self_protection_exact_payoff"));
            } else {
                assert!(matches!(verdict, PolicyVerdict::Reject { reason }
                    if reason.kind == "reactive_self_protection_no_payoff"));
            }
            let mut unprotected = GameRunner::from_state(runner.state().clone());
            unprotected.resolve_top();
            assert_eq!(unprotected.state().objects[&vanguard].zone, Zone::Graveyard);
            runner.activate(vanguard, index).resolve();
            runner.advance_until_stack_empty();
            assert!(runner.state().stack.is_empty());
            assert_eq!(runner.state().players[0].life, 16);
            assert_eq!(
                runner.state().objects[&vanguard].zone,
                if anthem {
                    Zone::Battlefield
                } else {
                    Zone::Graveyard
                }
            );
            if anthem {
                assert_eq!(
                    runner.state().objects[&vanguard]
                        .counters(Reader::Outside)
                        .get(&CounterType::Minus1Minus1),
                    Some(&1)
                );
                assert_eq!(
                    runner.state().objects[&vanguard].damage_marked(Reader::Outside),
                    1
                );
                assert_eq!(
                    runner.state().objects[&vanguard].toughness(Reader::Outside),
                    Some(1)
                );
            }
        }
    }

    /// The number chosen for one Expel the Interlopers stays on its player until the next
    /// resolution. The AI answers a second Expel before that one has a number, so the first
    /// number must not decide whether Adanto Vanguard needs protection.
    #[test]
    fn a_number_left_by_an_earlier_expel_does_not_judge_the_next_one() {
        use crate::policies::context::SearchDepth;
        use crate::policies::registry::PolicyRegistry;
        use engine::game::scenario::{GameRunner, P0, P1};
        use engine::types::game_state::CastPaymentMode;
        use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
        use rand::{rngs::SmallRng, SeedableRng};

        const EXPEL: (&str, &str, &str) = (
            "Expel the Interlopers",
            "{3}{W}{W}",
            "Choose a number between 0 and 10. Destroy all creatures with power greater than or equal to the chosen number.",
        );

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mut mana = vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 13];
        mana.push(ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]));
        scenario.with_mana_pool(P0, mana);
        for player in [P0, P1] {
            scenario.with_library_top(player, &["Plains"; 10]);
        }
        let vanguard = scenario.add_creature_from_oracle(
            P1, "Adanto Vanguard", 1, 1,
            "As long as this creature is attacking, it gets +2/+0.\nPay 4 life: This creature gains indestructible until end of turn. (Damage and effects that say \"destroy\" don't destroy it.)",
        ).id();
        let [first_expel, second_expel, retribution, hydrosurge] = [
            EXPEL,
            EXPEL,
            (
                "Retribution of the Meek",
                "{2}{W}",
                "Destroy all creatures with power 4 or greater. They can't be regenerated.",
            ),
            (
                "Hydrosurge",
                "{U}",
                "Target creature gets -5/-0 until end of turn.",
            ),
        ]
        .map(|(name, cost, text)| {
            scenario
                .add_spell_to_hand_from_oracle(P0, name, name == "Hydrosurge", text)
                .with_mana_cost(parse_mtgjson_mana_cost(cost))
                .id()
        });
        let mut runner = scenario.build();

        let announce = |runner: &mut GameRunner, spell: ObjectId| {
            runner.cast(spell).commit();
            runner
                .act(GameAction::PassPriority)
                .expect("give the AI priority");
        };
        // No clock and no random draw: the AI takes its best action.
        let config = AiConfig {
            temperature: 0.0,
            ..AiConfig::default().into_measurement(42)
        };
        // The AI is P1. This is the action it takes, and the policies that reject Vanguard's.
        let answer = |runner: &GameRunner| -> (GameAction, Vec<PolicyId>) {
            let state = runner.state();
            let spell = state.stack.back().and_then(|entry| entry.ability());
            assert!(
                std::iter::successors(spell, |ability| ability.sub_ability.as_deref())
                    .any(|ability| matches!(ability.effect, Effect::DestroyAll { .. })),
                "the AI answers a spell that destroys creatures"
            );
            let decision = engine::ai_support::build_decision_context(state);
            let candidate = decision
                .candidates
                .iter()
                .find(|candidate| {
                    matches!(candidate.action, GameAction::ActivateAbility { source_id, .. }
                        if source_id == vanguard)
                })
                .expect("the AI can pay 4 life for Vanguard's ability");
            let context = AiContext::empty(&config.weights);
            let rejected_by = PolicyRegistry::shared()
                .verdicts(&PolicyContext {
                    state,
                    decision: &decision,
                    candidate,
                    ai_player: P1,
                    config: &config,
                    context: &context,
                    cast_facts: None,
                    search_depth: SearchDepth::Root,
                })
                .into_iter()
                .filter(|(_, verdict)| matches!(verdict, PolicyVerdict::Reject { .. }))
                .map(|(id, _)| id)
                .collect();
            let action = crate::choose_action(state, P1, &config, &mut SmallRng::seed_from_u64(42))
                .expect("the AI answers");
            (action, rejected_by)
        };
        let pay_life = GameAction::ActivateAbility {
            source_id: vanguard,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        };
        let protects = (pay_life.clone(), vec![]);
        let keeps_its_life = (
            GameAction::PassPriority,
            vec![PolicyId::ReactiveSelfProtection, PolicyId::SelfCostValue],
        );

        announce(&mut runner, first_expel);
        assert_eq!(answer(&runner), protects);
        runner
            .act(GameAction::PassPriority)
            .expect("resolve the first Expel");
        runner
            .act(GameAction::ChooseOption {
                choice: "10".to_string(),
            })
            .expect("choose 10");
        assert_eq!(runner.state().objects[&vanguard].zone, Zone::Battlefield);

        // Retribution of the Meek reads no chosen number, and it can't destroy Vanguard.
        let mut other = GameRunner::from_state(runner.state().clone());
        announce(&mut other, retribution);
        assert_eq!(other.state().players[0].chosen_number(), Some(10));
        assert_eq!(answer(&other), keeps_its_life);

        // No number from 0 up reaches power -4, so the 4 life would buy nothing.
        let mut shrunk = GameRunner::from_state(runner.state().clone());
        shrunk.cast(hydrosurge).target_object(vanguard).resolve();
        assert_eq!(
            shrunk.state().objects[&vanguard].power(Reader::Outside),
            Some(-4)
        );
        announce(&mut shrunk, second_expel);
        assert_eq!(answer(&shrunk), keeps_its_life);

        announce(&mut runner, second_expel);
        assert_eq!(runner.state().players[0].chosen_number(), Some(10));
        assert_eq!(answer(&runner), protects);

        // With indestructible, Vanguard is safe from any number.
        runner.act(pay_life).expect("pay 4 life");
        runner.resolve_top();
        runner
            .act(GameAction::PassPriority)
            .expect("give the AI priority");
        assert!(runner.state().objects[&vanguard].has_keyword(&Keyword::Indestructible));
        assert_eq!(answer(&runner), keeps_its_life);
    }

    fn cast_verdict(state: &GameState, object_id: ObjectId) -> PolicyVerdict {
        let object = state.objects.get(&object_id).expect("cast object exists");
        let candidate = CandidateAction {
            action: GameAction::CastSpell {
                object_id,
                card_id: object.card_id,
                targets: Vec::new(),
                payment_mode: Default::default(),
            },
            metadata: ActionMetadata::for_actor(Some(AI), TacticalClass::Spell),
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
        ReactiveSelfProtectionPolicy.verdict(&ctx)
    }

    fn indestructible_grant_to_self() -> Effect {
        Effect::GenericEffect {
            static_abilities: vec![StaticDefinition {
                origin: Default::default(),
                mode: StaticMode::Continuous,
                affected: Some(TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::You),
                )),
                modifications: vec![ContinuousModification::AddKeyword {
                    keyword: Keyword::Indestructible,
                }],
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

    #[test]
    fn classifier_recognises_self_indestructible_grant() {
        assert!(is_self_protection_effect(&indestructible_grant_to_self()));
    }

    #[test]
    fn casting_permanent_with_activated_protection_is_not_rejected() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(20),
            AI,
            "Arco-Flagellant".to_string(),
            Zone::Hand,
        );
        let object = state.objects.get_mut(&id).unwrap();
        object.card_types.core_types.push(CoreType::Creature);
        Arc::make_mut(&mut object.abilities).push(AbilityDefinition::new(
            AbilityKind::Activated,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        ));

        match cast_verdict(&state, id) {
            PolicyVerdict::Score { delta, reason } => {
                assert_eq!(delta, 0.0);
                assert_eq!(reason.kind, "reactive_self_protection_na");
            }
            PolicyVerdict::Reject { .. } => {
                panic!("an activated ability is not the permanent spell's effect")
            }
        }
    }

    #[test]
    fn casting_protection_spell_without_threat_is_rejected() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(21),
            AI,
            "Protection Instant".to_string(),
            Zone::Hand,
        );
        let object = state.objects.get_mut(&id).unwrap();
        object.card_types.core_types.push(CoreType::Instant);
        Arc::make_mut(&mut object.abilities).push(AbilityDefinition::new(
            AbilityKind::Spell,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        ));

        assert!(matches!(
            cast_verdict(&state, id),
            PolicyVerdict::Reject { .. }
        ));
    }

    #[test]
    fn casting_mixed_protection_chain_is_not_rejected() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(22),
            AI,
            "Mixed Protection Spell".to_string(),
            Zone::Hand,
        );
        let mut ability = AbilityDefinition::new(
            AbilityKind::Spell,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );
        ability.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        )));
        Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(ability);

        assert!(matches!(
            cast_verdict(&state, id),
            PolicyVerdict::Score { .. }
        ));
    }

    #[test]
    fn casting_modal_spell_with_nonprotection_mode_is_not_rejected() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(23),
            AI,
            "Modal Protection Spell".to_string(),
            Zone::Hand,
        );
        let mut ability = AbilityDefinition::new(
            AbilityKind::Spell,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );
        ability.mode_abilities.push(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        ));
        Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(ability);

        assert!(matches!(
            cast_verdict(&state, id),
            PolicyVerdict::Score { .. }
        ));
    }

    #[test]
    fn classifier_recognises_self_phaseout() {
        let effect = Effect::PhaseOut {
            target: TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
            scope: engine::types::ability::EffectScope::Single,
        };
        assert!(is_self_protection_effect(&effect));
    }

    #[test]
    fn classifier_rejects_opponent_indestructible_grant() {
        let effect = Effect::GenericEffect {
            static_abilities: vec![StaticDefinition {
                origin: Default::default(),
                mode: StaticMode::Continuous,
                affected: Some(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent),
                )),
                modifications: vec![ContinuousModification::AddKeyword {
                    keyword: Keyword::Indestructible,
                }],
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
        };
        assert!(!is_self_protection_effect(&effect));
    }

    #[test]
    fn classifier_ignores_unrelated_proliferate_effect() {
        assert!(!is_self_protection_effect(&Effect::Proliferate));
    }

    #[test]
    fn stack_targeting_ai_permanent_counts_as_threat() {
        let mut state = GameState::new_two_player(42);
        let ai_player = PlayerId(1);
        let opp = PlayerId(0);

        let ai_creature = create_object(
            &mut state,
            CardId(1),
            ai_player,
            "AI Creature".to_string(),
            Zone::Battlefield,
        );
        let spell_id = create_object(
            &mut state,
            CardId(99),
            opp,
            "Doom Blade".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(ai_creature)],
            spell_id,
            opp,
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: opp,
            kind: StackEntryKind::Spell {
                card_id: CardId(99),
                ability: Some(Box::new(ability)),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });

        assert!(any_immediate_threat(&state, ai_player));
    }

    #[test]
    fn no_threat_on_empty_state() {
        let state = GameState::new_two_player(42);
        assert!(!any_immediate_threat(&state, PlayerId(1)));
    }

    #[test]
    fn classifier_recognises_self_ref_indestructible_grant() {
        let effect = Effect::GenericEffect {
            static_abilities: vec![StaticDefinition {
                origin: Default::default(),
                mode: StaticMode::Continuous,
                affected: Some(TargetFilter::SelfRef),
                modifications: vec![ContinuousModification::AddKeyword {
                    keyword: Keyword::Indestructible,
                }],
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
        };
        assert!(is_self_protection_effect(&effect));
    }

    #[test]
    fn arco_flagellant_oracle_reaches_typed_pay_life_indestructible_activation() {
        use engine::parser::oracle::parse_oracle_text;
        use engine::types::ability::AbilityCost;

        let parsed = parse_oracle_text(
            "Pay 3 life: Arco-Flagellant gains indestructible until end of turn.",
            "Arco-Flagellant",
            &[],
            &["Creature".to_string()],
            &[],
        );
        let ability = parsed
            .abilities
            .iter()
            .find(|ability| ability.kind == AbilityKind::Activated)
            .expect("activated ability must parse");
        assert!(matches!(
            ability.cost.as_ref(),
            Some(AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 3 }
            })
        ));
        assert!(is_self_protection_effect(&ability.effect));
        assert!(!matches!(
            ability.effect.as_ref(),
            Effect::Unimplemented { .. }
        ));
    }

    #[test]
    fn classifier_recognises_parent_target_grant_to_you() {
        assert!(is_self_protection_effect(&grant_effect(
            Some(TargetFilter::ParentTarget),
            Some(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You)
            )),
            Keyword::Shroud,
        )));
    }

    #[test]
    fn classifier_rejects_parent_target_grant_to_opponent() {
        assert!(!is_self_protection_effect(&grant_effect(
            Some(TargetFilter::ParentTarget),
            Some(TargetFilter::Typed(
                TypedFilter::default().controller(ControllerRef::Opponent)
            )),
            Keyword::Shroud,
        )));
    }

    #[test]
    fn activation_self_ref_protection_no_threat_rejected() {
        let mut state = GameState::new_two_player(42);
        let id = ai_object_with_activated(
            &mut state,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );
        match activate_verdict(&state, id) {
            PolicyVerdict::Reject { reason } => {
                assert_eq!(reason.kind, "reactive_self_protection_no_payoff");
            }
            PolicyVerdict::Score { .. } => panic!("expected reject for no-payoff activation"),
        }
    }

    #[test]
    fn activation_with_valuable_modal_branch_without_threat_fails_open() {
        let mut state = GameState::new_two_player(42);
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );
        ability.mode_abilities.push(AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        ));
        let id = ai_object_with_activated_ability(&mut state, ability);

        match activate_verdict(&state, id) {
            PolicyVerdict::Score { reason, .. } => {
                assert_eq!(reason.kind, "reactive_self_protection_unmodeled");
            }
            PolicyVerdict::Reject { .. } => {
                panic!("a valuable alternate activation branch must fail open")
            }
        }
    }

    #[test]
    fn activation_with_valuable_else_branch_without_threat_fails_open() {
        let mut state = GameState::new_two_player(42);
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );
        ability.else_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        )));
        let id = ai_object_with_activated_ability(&mut state, ability);

        match activate_verdict(&state, id) {
            PolicyVerdict::Score { reason, .. } => {
                assert_eq!(reason.kind, "reactive_self_protection_unmodeled");
            }
            PolicyVerdict::Reject { .. } => {
                panic!("a valuable else activation branch must fail open")
            }
        }
    }

    #[test]
    fn activation_self_ref_indestructible_low_life_without_threat_rejected() {
        let mut state = GameState::new_two_player(42);
        state.players[AI.0 as usize].life = 5;
        let id = ai_object_with_activated(
            &mut state,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );

        assert!(matches!(
            activate_verdict(&state, id),
            PolicyVerdict::Reject { .. }
        ));
    }

    #[test]
    fn activation_redundant_self_indestructible_rejected() {
        let mut state = GameState::new_two_player(42);
        let id = ai_object_with_activated(
            &mut state,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .keywords
            .push(Keyword::Indestructible);

        assert!(matches!(
            activate_verdict(&state, id),
            PolicyVerdict::Reject { .. }
        ));
    }

    #[test]
    fn activation_parent_target_protection_no_threat_rejected() {
        let mut state = GameState::new_two_player(42);
        let id = ai_object_with_activated(
            &mut state,
            grant_effect(
                Some(TargetFilter::ParentTarget),
                Some(TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::You),
                )),
                Keyword::Shroud,
            ),
        );
        match activate_verdict(&state, id) {
            PolicyVerdict::Reject { reason } => {
                assert_eq!(reason.kind, "reactive_self_protection_no_payoff");
            }
            PolicyVerdict::Score { .. } => panic!("expected reject for no-payoff activation"),
        }
    }

    #[test]
    fn activation_non_protection_unaffected() {
        let mut state = GameState::new_two_player(42);
        let id = ai_object_with_activated(
            &mut state,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        match activate_verdict(&state, id) {
            PolicyVerdict::Score { delta, reason } => {
                assert_eq!(reason.kind, "reactive_self_protection_na");
                assert_eq!(delta, 0.0);
            }
            PolicyVerdict::Reject { .. } => panic!("unexpected reject"),
        }
    }

    #[test]
    fn activation_self_protection_with_threat_allowed() {
        let mut state = GameState::new_two_player(42);
        let id = ai_object_with_activated(
            &mut state,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );
        let opp = PlayerId(1);
        let spell_id = create_object(
            &mut state,
            CardId(99),
            opp,
            "Doom Blade".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(id)],
            spell_id,
            opp,
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: opp,
            kind: StackEntryKind::Spell {
                card_id: CardId(99),
                ability: Some(Box::new(ability)),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });

        match activate_verdict(&state, id) {
            PolicyVerdict::Score { delta, reason } => {
                assert_eq!(reason.kind, "reactive_self_protection_exact_payoff");
                assert_eq!(delta, 0.0);
            }
            PolicyVerdict::Reject { .. } => panic!("unexpected reject"),
        }
    }

    /// Aerie Mystics-style untargeted shroud on a creature that Vines of Vastwood
    /// (cast by `vines_caster` through the production cast/resolve path, which
    /// installs a transient "your opponents" restriction, never a grafted
    /// ability) protects, against the opponent's (P1) Doom Blade. Returns the
    /// activation verdict.
    fn vines_restricted_shroud_activation_verdict(vines_caster: PlayerId) -> PolicyVerdict {
        const VINES_OF_VASTWOOD: &str = "Kicker {G}\nTarget creature can't be the target of spells or abilities your opponents control this turn. If this spell was kicked, that creature gets +4/+4 until end of turn.";

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let id = scenario.add_creature(AI, "Self-Protector", 2, 2).id();
        scenario.add_creature(AI, "Bystander Bear", 2, 2);
        scenario.add_creature(AI, "Second Bystander", 2, 2);
        let vines = scenario
            .add_spell_to_hand(vines_caster, "Vines of Vastwood", true)
            .with_mana_cost(ManaCost::generic(0))
            .from_oracle_text(VINES_OF_VASTWOOD)
            .id();
        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = vines_caster;
            state.priority_player = vines_caster;
            state.waiting_for = WaitingFor::Priority {
                player: vines_caster,
            };
        }
        runner.cast(vines).target_object(id).resolve();
        assert!(
            runner
                .state()
                .transient_continuous_effects
                .iter()
                .any(|tce| tce.controller == vines_caster
                    && tce.modifications.iter().any(|m| matches!(
                        m,
                        ContinuousModification::AddStaticMode {
                            mode: StaticMode::CantBeTargeted { .. }
                        }
                    ))),
            "production Vines must install the transient restriction"
        );

        let mut state = runner.state().clone();
        Arc::make_mut(&mut state.objects.get_mut(&id).unwrap().abilities).push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Shroud),
            ),
        );

        let opp = PlayerId(1);
        let spell_id = create_object(
            &mut state,
            CardId(99),
            opp,
            "Doom Blade".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(id)],
            spell_id,
            opp,
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: opp,
            kind: StackEntryKind::Spell {
                card_id: CardId(99),
                ability: Some(Box::new(ability)),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });
        activate_verdict(&state, id)
    }

    /// CR 112.2 + CR 702.16b: the AI's teammate P1 aims Lightning Bolt at the AI's creature and P2
    /// takes it with Aethersnatch, so the threat is P2's. Cliffside Rescuer answers it, and once one
    /// has resolved, a second one adds nothing.
    #[test]
    fn a_taken_bolt_is_answered_by_one_cliffside_rescuer() {
        const AETHERSNATCH: &str = "Gain control of target spell. You may choose new targets for it. (If that spell becomes a permanent, it enters under your control.)";
        const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
        const RESCUER: &str = "Vigilance\n{T}, Sacrifice this creature: Target permanent you control gains protection from each of your opponents until end of turn. (It can't be blocked, targeted, dealt damage, enchanted, or equipped by anything controlled by those players.)";
        let (teammate, thief) = (PlayerId(1), PlayerId(2));

        let mut scenario = GameScenario::new_with_format(
            engine::types::format::FormatConfig::two_headed_giant(),
            4,
            42,
        );
        scenario.at_phase(Phase::PreCombatMain);
        let bear = scenario.add_creature(AI, "Grizzly Bears", 2, 2).id();
        let rescuers = [(); 2].map(|()| {
            scenario
                .add_creature_from_oracle(AI, "Cliffside Rescuer", 2, 2, RESCUER)
                .id()
        });
        let mut free_instant = |player, name, oracle| {
            scenario
                .add_spell_to_hand_from_oracle(player, name, true, oracle)
                .with_mana_cost(ManaCost::zero())
                .id()
        };
        let bolt = free_instant(teammate, "Lightning Bolt", LIGHTNING_BOLT);
        let snatch = free_instant(thief, "Aethersnatch", AETHERSNATCH);
        let mut runner = scenario.build();
        // Passes priority, keeping Lightning Bolt's target, until `player` holds it over a stack
        // of `height`.
        let pass_to = |runner: &mut engine::game::scenario::GameRunner, player, height| loop {
            let action = match runner.state().waiting_for {
                WaitingFor::Priority { player: holder }
                    if holder == player && runner.state().stack.len() == height =>
                {
                    break
                }
                WaitingFor::OptionalEffectChoice { .. } => {
                    GameAction::DecideOptionalEffect { accept: false }
                }
                _ => GameAction::PassPriority,
            };
            runner.act(action).expect("the game goes on");
        };

        pass_to(&mut runner, teammate, 0);
        runner.cast(bolt).target_object(bear).commit();
        pass_to(&mut runner, thief, 1);
        runner.cast(snatch).target_object(bolt).commit();
        pass_to(&mut runner, AI, 1);
        let state = runner.state();
        assert_eq!(
            (state.stack[0].controller, state.objects[&bolt].controller),
            (teammate, thief)
        );
        match activate_verdict(state, rescuers[0]) {
            PolicyVerdict::Score { reason, .. } => {
                assert_eq!(reason.kind, "reactive_self_protection_exact_payoff");
            }
            PolicyVerdict::Reject { reason } => panic!("the Bolt can be answered: {reason:?}"),
        }

        runner
            .act(GameAction::ActivateAbility {
                source_id: rescuers[0],
                ability_index: 0,
                payment_mode: engine::types::game_state::CastPaymentMode::Auto,
            })
            .expect("the Rescuer is activated");
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(bear)],
            })
            .expect("the creature is a legal target");
        pass_to(&mut runner, AI, 1);
        assert_eq!(runner.state().stack[0].id, bolt);
        match activate_verdict(runner.state(), rescuers[1]) {
            PolicyVerdict::Reject { reason } => {
                assert_eq!(reason.kind, "reactive_self_protection_no_payoff");
            }
            PolicyVerdict::Score { reason, .. } => {
                panic!("the creature is already protected: {reason:?}")
            }
        }
    }

    // CR 109.5 + CR 702.18a: Vines of Vastwood cast by the threat's controller
    // anchors "your opponents" to that player, so it does not stop that
    // player's Doom Blade; untargeted shroud still does (CR 608.2b).
    #[test]
    fn scoped_restriction_not_blocking_threat_controller_leaves_shroud_useful() {
        match vines_restricted_shroud_activation_verdict(PlayerId(1)) {
            PolicyVerdict::Score { reason, .. } => {
                assert_eq!(reason.kind, "reactive_self_protection_exact_payoff");
            }
            PolicyVerdict::Reject { reason } => {
                panic!("shroud is useful against an unrestricted threat: {reason:?}")
            }
        }
    }

    // Control: the restriction anchored to the AI itself names the threat's
    // controller as an opponent, so the recipient is already protected.
    #[test]
    fn scoped_restriction_blocking_threat_controller_is_already_protected() {
        match vines_restricted_shroud_activation_verdict(AI) {
            PolicyVerdict::Reject { reason } => {
                assert_eq!(reason.kind, "reactive_self_protection_no_payoff");
            }
            PolicyVerdict::Score { .. } => panic!("already protected; activation is redundant"),
        }
    }

    #[test]
    fn destruction_of_another_creature_does_not_justify_self_indestructible() {
        let mut state = GameState::new_two_player(42);
        let id = ai_object_with_activated(
            &mut state,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );
        let other = create_object(
            &mut state,
            CardId(2),
            AI,
            "Other Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&other)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let opp = PlayerId(1);
        let spell_id = create_object(
            &mut state,
            CardId(99),
            opp,
            "Doom Blade".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::Destroy {
                target: TargetFilter::Any,
                cant_regenerate: false,
            },
            vec![TargetRef::Object(other)],
            spell_id,
            opp,
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: opp,
            kind: StackEntryKind::Spell {
                card_id: CardId(99),
                ability: Some(Box::new(ability)),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });

        assert!(matches!(
            activate_verdict(&state, id),
            PolicyVerdict::Reject { .. }
        ));
    }

    #[test]
    fn lethal_damage_justifies_self_indestructible() {
        let mut state = GameState::new_two_player(42);
        let id = ai_object_with_activated(
            &mut state,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );
        state.objects.get_mut(&id).unwrap().set_toughness(Some(3));
        let opp = PlayerId(1);
        let spell_id = create_object(
            &mut state,
            CardId(99),
            opp,
            "Lightning Bolt".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(id)],
            spell_id,
            opp,
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: opp,
            kind: StackEntryKind::Spell {
                card_id: CardId(99),
                ability: Some(Box::new(ability)),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });

        match activate_verdict(&state, id) {
            PolicyVerdict::Score { reason, .. } => {
                assert_eq!(reason.kind, "reactive_self_protection_exact_payoff");
            }
            PolicyVerdict::Reject { .. } => panic!("lethal damage is an indestructible payoff"),
        }
    }

    #[test]
    fn nonlethal_damage_to_self_fails_open() {
        let mut state = GameState::new_two_player(42);
        let id = ai_object_with_activated(
            &mut state,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );
        state.objects.get_mut(&id).unwrap().set_toughness(Some(3));
        let opp = PlayerId(1);
        let spell_id = create_object(&mut state, CardId(99), opp, "Ping".to_string(), Zone::Stack);
        let ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(id)],
            spell_id,
            opp,
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: opp,
            kind: StackEntryKind::Spell {
                card_id: CardId(99),
                ability: Some(Box::new(ability)),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });

        match activate_verdict(&state, id) {
            PolicyVerdict::Score { reason, .. } => {
                assert_eq!(reason.kind, "reactive_self_protection_unmodeled");
            }
            PolicyVerdict::Reject { .. } => panic!("ambiguous damage must fail open"),
        }
    }

    fn strong_opponent_creature(state: &mut GameState, owner: PlayerId) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            "Big Threat".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(14));
        obj.set_toughness(Some(14));
        id
    }

    #[test]
    fn board_pressure_not_a_threat_on_ai_own_turn() {
        let mut state = GameState::new_two_player(42);
        let opp = PlayerId(1);
        strong_opponent_creature(&mut state, opp);
        assert!(threat_level(&state, AI, opp) >= THREAT_FLOOR);

        let id = ai_object_with_activated(
            &mut state,
            grant_effect(Some(TargetFilter::SelfRef), None, Keyword::Indestructible),
        );

        state.active_player = AI;
        match activate_verdict(&state, id) {
            PolicyVerdict::Reject { reason } => {
                assert_eq!(reason.kind, "reactive_self_protection_no_payoff");
            }
            PolicyVerdict::Score { .. } => panic!("expected reject on own non-combat turn"),
        }

        state.active_player = opp;
        match activate_verdict(&state, id) {
            PolicyVerdict::Reject { reason } => {
                assert_eq!(reason.kind, "reactive_self_protection_no_payoff");
            }
            PolicyVerdict::Score { .. } => {
                panic!("board pressure alone cannot justify self-indestructible")
            }
        }
    }

    #[test]
    fn mother_of_runes_own_main_phase_rejected() {
        use engine::types::keywords::ProtectionTarget;

        let mut state = GameState::new_two_player(42);
        state.active_player = AI;
        let id = ai_object_with_activated(
            &mut state,
            grant_effect(
                Some(TargetFilter::ParentTarget),
                Some(TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::You),
                )),
                Keyword::Protection(ProtectionTarget::ChosenColor),
            ),
        );
        match activate_verdict(&state, id) {
            PolicyVerdict::Reject { reason } => {
                assert_eq!(reason.kind, "reactive_self_protection_no_payoff");
            }
            PolicyVerdict::Score { .. } => panic!("Mother of Runes must be rejected on own main"),
        }
    }

    #[test]
    fn protection_without_attacker_or_legal_blocker_rejected_during_own_combat() {
        use engine::types::keywords::ProtectionTarget;
        use engine::types::phase::Phase;

        let mut state = GameState::new_two_player(42);
        state.active_player = AI;
        state.phase = Phase::DeclareBlockers;
        let id = ai_object_with_activated(
            &mut state,
            grant_effect(
                Some(TargetFilter::ParentTarget),
                Some(TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::You),
                )),
                Keyword::Protection(ProtectionTarget::ChosenColor),
            ),
        );
        match activate_verdict(&state, id) {
            PolicyVerdict::Reject { reason } => {
                assert_eq!(reason.kind, "reactive_self_protection_no_payoff");
            }
            PolicyVerdict::Score { .. } => panic!("empty combat has no protection payoff"),
        }
    }

    #[test]
    fn protection_rejected_at_begin_combat() {
        use engine::types::keywords::ProtectionTarget;
        use engine::types::phase::Phase;

        let mut state = GameState::new_two_player(42);
        state.active_player = AI;
        state.phase = Phase::BeginCombat;
        let id = ai_object_with_activated(
            &mut state,
            grant_effect(
                Some(TargetFilter::ParentTarget),
                Some(TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::You),
                )),
                Keyword::Protection(ProtectionTarget::ChosenColor),
            ),
        );
        match activate_verdict(&state, id) {
            PolicyVerdict::Reject { reason } => {
                assert_eq!(reason.kind, "reactive_self_protection_no_payoff");
            }
            PolicyVerdict::Score { .. } => panic!("begin-of-combat has no payoff; must reject"),
        }
    }
}
