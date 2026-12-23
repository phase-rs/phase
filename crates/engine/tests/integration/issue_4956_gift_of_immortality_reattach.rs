//! Issue #4956: Gift of Immortality delayed Aura reattach must specify the
//! host ("that creature" / "you") instead of opening CR 303.4f Aura choice.
//!
//! Peers: Next of Kin (attach to the put creature), Lynde (attach to you).

use engine::game::effects::attach::{attach_to, attach_to_player};
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::process_triggers;
use engine::game::visibility::filter_state_for_viewer;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityCondition, AbilityDefinition, AbilityKind, DelayedTriggerCondition, Effect, FilterProp,
    OriginConstraint, QuantityExpr, ReplacementCondition, ReplacementDefinition,
    ReplacementRecipient, RestrictionExpiry, TargetChoiceTiming, TargetFilter, TargetRef,
    TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, PersistedGameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

const GIFT_ORACLE: &str = "Enchant creature\n\
When enchanted creature dies, return that card to the battlefield under its \
owner's control. Return this card to the battlefield attached to that creature \
at the beginning of the next end step.";

const NEXT_OF_KIN_ORACLE: &str = "Enchant creature\n\
When enchanted creature dies, you may put a creature card you own with lesser \
mana value from your hand or from the command zone onto the battlefield. If \
you do, return this card to the battlefield attached to that creature at the \
beginning of the next end step.";

const STORMKELD_CURATOR_ORACLE: &str = "When this creature enters, you may put \
any number of Aura cards from your graveyard and/or hand onto the battlefield \
attached to it.";

const LYNDE_ORACLE: &str = "Deathtouch\n\
Whenever a Curse is put into your graveyard from the battlefield, return it to \
the battlefield attached to you at the beginning of the next end step.\n\
At the beginning of your upkeep, you may attach a Curse attached to you to one \
of your opponents. If you do, draw two cards.";

const SMOKE_SHROUD_ORACLE: &str = "Enchant creature\n\
Enchanted creature gets +1/+1 and has flying.\n\
When a Ninja you control enters, you may return this card from your graveyard \
to the battlefield attached to that creature.";

const DRAGON_BREATH_ORACLE: &str = "Enchant creature\n\
Enchanted creature has haste.\n\
{R}: Enchanted creature gets +1/+0 until end of turn.\n\
When a creature with mana value 6 or greater enters, you may return this card \
from your graveyard to the battlefield attached to that creature.";

const CASS_ORACLE: &str = "Vigilance\n\
Whenever Cass or another creature you control dies, if it was enchanted or \
equipped, return any number of Aura cards that were attached to it from your \
graveyard to the battlefield attached to target creature, then attach any \
number of Equipment that were attached to it to that creature.";

const STORM_HERALD_ORACLE: &str = "Haste\n\
When this creature enters, return any number of Aura cards from your graveyard \
to the battlefield attached to creatures you control. Exile those Auras at the \
beginning of your next end step. If those Auras would leave the battlefield, \
exile them instead of putting them anywhere else.";

const NECROTIC_PLAGUE_ORACLE: &str = "Enchant creature\n\
Enchanted creature has \"At the beginning of your upkeep, sacrifice this creature.\"\n\
When enchanted creature dies, its controller chooses target creature one of \
their opponents controls. Return this card from its owner's graveyard to the \
battlefield attached to that creature.";

/// Event-subject GY return with nested Attach→ParentTarget (Smoke Shroud / Dragon Breath).
fn event_subject_return_attach_host(
    parsed: &engine::parser::oracle::ParsedAbilities,
) -> &TargetFilter {
    let trigger = parsed
        .triggers
        .iter()
        .find(|t| {
            matches!(
                t.execute.as_ref().map(|e| e.effect.as_ref()),
                Some(Effect::ChangeZone {
                    destination: Zone::Battlefield,
                    ..
                })
            )
        })
        .expect("GY return trigger");
    let execute = trigger.execute.as_ref().expect("execute");
    assert!(
        execute.forward_result,
        "event-subject return must stamp forward_result for Attach nest"
    );
    let attach = execute.sub_ability.as_ref().expect("Attach nest");
    match attach.effect.as_ref() {
        Effect::Attach {
            attachment: TargetFilter::SelfRef,
            target,
            ..
        } => target,
        other => panic!("expected Attach SelfRef→host, got {other:?}"),
    }
}

fn ability_chain_contains_equipment_attach(
    def: &engine::types::ability::AbilityDefinition,
) -> bool {
    let is_equipment_attach = matches!(
        def.effect.as_ref(),
        Effect::Attach {
            attachment: TargetFilter::Typed(tf),
            ..
        } if tf.type_filters.iter().any(|f| {
            matches!(f, engine::types::ability::TypeFilter::Subtype(s) if s == "Equipment")
        })
    );
    is_equipment_attach
        || def
            .sub_ability
            .as_deref()
            .is_some_and(ability_chain_contains_equipment_attach)
        || def
            .else_ability
            .as_deref()
            .is_some_and(ability_chain_contains_equipment_attach)
}

fn ability_chain_contains_delayed_exile(def: &engine::types::ability::AbilityDefinition) -> bool {
    let is_exile = match def.effect.as_ref() {
        Effect::CreateDelayedTrigger { effect, .. } => {
            matches!(
                effect.effect.as_ref(),
                Effect::ChangeZone {
                    destination: Zone::Exile,
                    ..
                }
            ) || ability_chain_contains_delayed_exile(effect)
        }
        Effect::ChangeZone {
            destination: Zone::Exile,
            ..
        } => true,
        _ => false,
    };
    is_exile
        || def
            .sub_ability
            .as_deref()
            .is_some_and(ability_chain_contains_delayed_exile)
        || def
            .else_ability
            .as_deref()
            .is_some_and(ability_chain_contains_delayed_exile)
}

fn effect_is_unimplemented(effect: &Effect) -> bool {
    matches!(effect, Effect::Unimplemented { .. })
}

fn count_cdts(def: &engine::types::ability::AbilityDefinition) -> usize {
    let head = matches!(def.effect.as_ref(), Effect::CreateDelayedTrigger { .. }) as usize;
    head + def.sub_ability.as_deref().map(count_cdts).unwrap_or(0)
        + def.else_ability.as_deref().map(count_cdts).unwrap_or(0)
}

fn gift_delayed_attach_host(parsed: &engine::parser::oracle::ParsedAbilities) -> &TargetFilter {
    let trigger = parsed.triggers.first().expect("dies trigger");
    let execute = trigger.execute.as_ref().expect("execute");
    let cdt = execute
        .sub_ability
        .as_ref()
        .expect("CreateDelayedTrigger sibling");
    let Effect::CreateDelayedTrigger {
        condition, effect, ..
    } = cdt.effect.as_ref()
    else {
        panic!("expected CreateDelayedTrigger, got {:?}", cdt.effect);
    };
    assert_eq!(
        condition,
        &DelayedTriggerCondition::AtNextPhase { phase: Phase::End }
    );
    let inner = effect.as_ref();
    assert!(
        inner.forward_result,
        "delayed ChangeZone must forward_result into Attach"
    );
    let attach = inner.sub_ability.as_ref().expect("Attach nest");
    match (inner.effect.as_ref(), attach.effect.as_ref()) {
        (
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                target: TargetFilter::SelfRef,
                ..
            },
            Effect::Attach {
                attachment: TargetFilter::SelfRef,
                target,
                ..
            },
        ) => target,
        other => panic!("unexpected Gift delayed body shape: {other:?}"),
    }
}

fn drain_priority(runner: &mut GameRunner) -> bool {
    drain_priority_preferring(runner, &[])
}

/// What a drain observed while it drove the production prompts. Used by the
/// Next of Kin regressions to prove the optional and card-selection prompts
/// were actually reached, rather than inferring reach from a post-drain state.
#[derive(Default)]
struct DrainObservations {
    saw_optional: bool,
    zone_choices: Vec<Vec<engine::types::identifiers::ObjectId>>,
}

/// Drain priority/resolution prompts, preferring `preferred` object ids when
/// choosing from EffectZoneChoice / target slots (Cass host, Storm Aura, etc.).
fn drain_priority_preferring(
    runner: &mut GameRunner,
    preferred: &[engine::types::identifiers::ObjectId],
) -> bool {
    drain_priority_preferring_observed(runner, preferred, &mut DrainObservations::default())
}

fn drain_priority_preferring_observed(
    runner: &mut GameRunner,
    preferred: &[engine::types::identifiers::ObjectId],
    observations: &mut DrainObservations,
) -> bool {
    let mut consumed_effect_zone_choice = false;
    for _ in 0..256 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                return consumed_effect_zone_choice;
            }
            WaitingFor::ReturnAsAuraTarget {
                legal_targets,
                returned_id,
                ..
            } => {
                if preferred.is_empty() {
                    panic!(
                        "CR 303.4f Aura host choice must not open when attach_to is specified; \
                         waiting_for = {:?}",
                        runner.state().waiting_for
                    );
                }
                // Storm Herald "attached to creatures you control" is a Typed
                // multi-host filter — CR 303.4f choice is rules-correct when
                // more than one creature is legal. Prefer an explicit host.
                let pick = preferred
                    .iter()
                    .find_map(|id| {
                        legal_targets
                            .iter()
                            .find(|t| matches!(t, TargetRef::Object(oid) if oid == id))
                            .cloned()
                    })
                    .or_else(|| legal_targets.first().cloned())
                    .unwrap_or(TargetRef::Object(*returned_id));
                runner
                    .act(GameAction::ChooseTarget { target: Some(pick) })
                    .expect("choose Aura host");
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                observations.saw_optional = true;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept optional");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                consumed_effect_zone_choice = true;
                observations.zone_choices.push(cards.clone());
                if cards.is_empty() {
                    runner
                        .act(GameAction::SelectCards { cards: vec![] })
                        .expect("decline the empty private-scope choice");
                } else {
                    let pick = preferred
                        .iter()
                        .copied()
                        .find(|id| cards.contains(id))
                        .or_else(|| cards.first().copied())
                        .expect("zone choice candidate");
                    runner
                        .act(GameAction::SelectCards { cards: vec![pick] })
                        .expect("choose zone cards");
                }
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                if let Some(pref) = preferred.first() {
                    // Prefer an explicit host when present among legal targets.
                    let legal = match &runner.state().waiting_for {
                        WaitingFor::TriggerTargetSelection {
                            target_slots,
                            selection,
                            ..
                        }
                        | WaitingFor::TargetSelection {
                            target_slots,
                            selection,
                            ..
                        } => target_slots
                            .get(selection.current_slot)
                            .map(|s| s.legal_targets.clone())
                            .unwrap_or_default(),
                        _ => vec![],
                    };
                    let target = legal
                        .iter()
                        .find(|t| matches!(t, TargetRef::Object(id) if id == pref))
                        .cloned()
                        .or_else(|| legal.first().cloned());
                    runner
                        .act(GameAction::ChooseTarget { target })
                        .expect("choose target");
                } else {
                    runner
                        .choose_first_legal_target()
                        .expect("choose first legal target");
                }
            }
            WaitingFor::MultiTargetSelection {
                legal_targets,
                min_targets,
                max_targets,
                ..
            } => {
                let mut chosen: Vec<_> = preferred
                    .iter()
                    .copied()
                    .filter(|id| legal_targets.contains(id))
                    .take(*max_targets)
                    .collect();
                if chosen.len() < *min_targets {
                    for id in legal_targets {
                        if chosen.len() >= *min_targets {
                            break;
                        }
                        if !chosen.contains(id) {
                            chosen.push(*id);
                        }
                    }
                }
                runner
                    .act(GameAction::SelectCards { cards: chosen })
                    .expect("multi-target select");
            }
            _ => {
                if runner.act(GameAction::PassPriority).is_err() {
                    return consumed_effect_zone_choice;
                }
            }
        }
    }
    panic!(
        "drain_priority exceeded bound; waiting_for = {:?}",
        runner.state().waiting_for
    );
}

fn advance_through_delayed_end(runner: &mut GameRunner) {
    for _ in 0..256 {
        // Stop once the delayed trigger has fired and End/Cleanup priority is
        // idle — do not keep walking into later turns.
        if runner.state().delayed_triggers.is_empty()
            && runner.state().stack.is_empty()
            && matches!(runner.state().phase, Phase::End | Phase::Cleanup)
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::ReturnAsAuraTarget { .. } => {
                panic!(
                    "delayed reattach must not prompt for Aura host; waiting_for = {:?}",
                    runner.state().waiting_for
                );
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::DeclareAttackers { .. } => {
                // Lynde (and similar) can be a legal attacker; empty declaration
                // lets auto-advance reach the End step where the delayed fires.
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("declare no blockers");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept optional");
            }
            _ => {
                if runner.act(GameAction::PassPriority).is_err() {
                    panic!(
                        "priority pass stalled; phase={:?} dt={} stack={} wf={:?}",
                        runner.state().phase,
                        runner.state().delayed_triggers.len(),
                        runner.state().stack.len(),
                        runner.state().waiting_for,
                    );
                }
            }
        }
    }
    panic!(
        "advance_through_delayed_end exceeded bound; phase = {:?}, dt = {}, stack = {}, wf = {:?}",
        runner.state().phase,
        runner.state().delayed_triggers.len(),
        runner.state().stack.len(),
        runner.state().waiting_for
    );
}

#[test]
fn gift_of_immortality_delayed_reattach_shape() {
    let parsed = parse_oracle_text(
        GIFT_ORACLE,
        "Gift of Immortality",
        &[],
        &["Enchantment".to_string()],
        &["Aura".to_string()],
    );
    assert_eq!(parsed.triggers.len(), 1);
    assert!(
        !effect_is_unimplemented(&parsed.triggers[0].execute.as_ref().unwrap().effect),
        "Gift dies trigger must be supported"
    );
    assert_eq!(
        gift_delayed_attach_host(&parsed),
        &TargetFilter::ParentTarget,
        "Gift delayed Attach host must be ParentTarget (that creature)"
    );
}

#[test]
fn next_of_kin_delayed_reattach_shape() {
    let parsed = parse_oracle_text(
        NEXT_OF_KIN_ORACLE,
        "Next of Kin",
        &[],
        &["Enchantment".to_string()],
        &["Aura".to_string()],
    );
    let trigger = parsed.triggers.first().expect("dies trigger");
    let execute = trigger.execute.as_ref().expect("execute");
    assert!(
        !effect_is_unimplemented(&execute.effect),
        "Next of Kin must parse supported: {:?}",
        execute.effect
    );
    assert!(
        execute.optional,
        "the printed \"you may put\" is the optional action the prompt accepts"
    );
    assert_eq!(
        execute.target_choice_timing,
        TargetChoiceTiming::Resolution,
        "a multi-origin put is a resolution choice, not a stack target"
    );
    // CR 400.1 + CR 400.7: the printed "from your hand or from the command
    // zone" is one multi-origin instruction. Its union must live on the target
    // filter, and `origin` must be None — a single `Zone` here would silently
    // override the union at resolution.
    let Effect::ChangeZone { origin, target, .. } = execute.effect.as_ref() else {
        panic!(
            "Next of Kin dies trigger must be ChangeZone, got {:?}",
            execute.effect
        );
    };
    assert_eq!(
        origin, &None,
        "Next of Kin's two origin zones cannot be represented by one origin field"
    );
    let TargetFilter::Typed(typed) = target else {
        panic!("Next of Kin target must be Typed, got {target:?}");
    };
    assert!(
        typed.properties.contains(&FilterProp::InAnyZone {
            zones: vec![Zone::Hand, Zone::Command],
        }),
        "Next of Kin target must name Hand or Command, got {:?}",
        typed.properties
    );
    let delayed_link = execute
        .sub_ability
        .as_ref()
        .expect("delayed / if-you-do sibling");
    let Effect::CreateDelayedTrigger {
        condition, effect, ..
    } = delayed_link.effect.as_ref()
    else {
        panic!(
            "Next of Kin 'next end step' must wrap CreateDelayedTrigger (short-name \
             'next' must not rewrite temporal text); got {:?}",
            delayed_link.effect
        );
    };
    assert_eq!(
        condition,
        &DelayedTriggerCondition::AtNextPhase { phase: Phase::End }
    );
    let inner = effect.as_ref();
    assert!(inner.forward_result);
    // "If you do" gates CreateDelayedTrigger installation, not the delayed body
    // at end-step fire time (OptionalEffectPerformed is a creation-time signal).
    assert_eq!(
        delayed_link.condition.as_ref(),
        Some(&AbilityCondition::effect_performed()),
        "OptionalEffectPerformed must lift onto the CreateDelayedTrigger wrapper"
    );
    assert!(
        inner.condition.is_none(),
        "delayed payload must not retain OptionalEffectPerformed; got {:?}",
        inner.condition
    );
    let attach = inner.sub_ability.as_ref().expect("Attach nest");
    match attach.effect.as_ref() {
        Effect::Attach {
            attachment,
            target: TargetFilter::ParentTarget,
            ..
        } => {
            assert_eq!(
                attachment,
                &TargetFilter::SelfRef,
                "Next of Kin Attach attachment must be SelfRef, got {attachment:?}"
            );
        }
        other => panic!("Next of Kin Attach host must be ParentTarget, got {other:?}"),
    }
    assert_eq!(
        count_cdts(execute),
        1,
        "nest-before-wrap must yield a single CreateDelayedTrigger, not two"
    );
}

#[test]
fn lynde_delayed_reattach_shape() {
    let parsed = parse_oracle_text(
        LYNDE_ORACLE,
        "Lynde, Cheerful Tormentor",
        &[],
        &["Creature".to_string()],
        &["Human".to_string(), "Warlock".to_string()],
    );
    let curse_ltb = parsed
        .triggers
        .iter()
        .find(|t| {
            matches!(
                t.execute.as_ref().map(|e| e.effect.as_ref()),
                Some(Effect::CreateDelayedTrigger { .. })
            )
        })
        .expect("Curse LTB delayed trigger");
    let execute = curse_ltb.execute.as_ref().unwrap();
    let Effect::CreateDelayedTrigger {
        effect, condition, ..
    } = execute.effect.as_ref()
    else {
        unreachable!()
    };
    assert_eq!(
        condition,
        &DelayedTriggerCondition::AtNextPhase { phase: Phase::End }
    );
    let inner = effect.as_ref();
    assert!(inner.forward_result);
    let attach = inner.sub_ability.as_ref().expect("Attach nest");
    match (inner.effect.as_ref(), attach.effect.as_ref()) {
        (
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                target: TargetFilter::TriggeringSource,
                ..
            },
            Effect::Attach {
                attachment: TargetFilter::SelfRef,
                target: TargetFilter::Controller,
                ..
            },
        ) => {}
        other => panic!("Lynde delayed body shape wrong: {other:?}"),
    }
}

#[test]
fn gift_of_immortality_reattaches_without_aura_choice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let gift = scenario
        .add_creature(P0, "Gift of Immortality", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(GIFT_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();

    let mut runner = scenario.build();
    // `attach_to` returns the prior host (`None` on first attach), not success.
    attach_to(runner.state_mut(), gift, host);
    assert_eq!(
        runner.state().objects[&gift].attached_to,
        Some(AttachTarget::Object(host)),
        "Gift must start attached to the host"
    );

    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Graveyard, &mut events);
    process_triggers(runner.state_mut(), &events);
    drain_priority(&mut runner);

    assert_eq!(
        runner.state().objects[&host].zone,
        Zone::Battlefield,
        "dies trigger returns the enchanted creature"
    );
    assert_eq!(
        runner.state().objects[&gift].zone,
        Zone::Graveyard,
        "Gift is in the graveyard awaiting end-step return"
    );
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "exactly one AtNextEnd delayed reattach must be installed"
    );
    assert_eq!(
        runner.state().delayed_triggers[0].ability.targets,
        vec![engine::types::ability::TargetRef::Object(host)],
        "delayed trigger must snapshot the returned creature for ParentTarget Attach; \
         targets={:?} source={:?} effect={:?}",
        runner.state().delayed_triggers[0].ability.targets,
        runner.state().delayed_triggers[0].ability.source_id,
        runner.state().delayed_triggers[0].ability.effect,
    );
    assert_eq!(
        runner.state().delayed_triggers[0].ability.source_id,
        gift,
        "delayed SelfRef source must remain Gift, not the returned creature"
    );
    assert!(
        matches!(
            &runner.state().delayed_triggers[0].ability.effect,
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                target: TargetFilter::SelfRef,
                origin: None,
                ..
            }
        ),
        "delayed ChangeZone must be SelfRef→BF with no origin guard; got {:?}",
        runner.state().delayed_triggers[0].ability.effect
    );
    assert!(
        matches!(
            runner.state().delayed_triggers[0]
                .ability
                .sub_ability
                .as_ref()
                .map(|s| &s.effect),
            Some(Effect::Attach {
                target: TargetFilter::ParentTarget,
                ..
            })
        ),
        "delayed body must nest Attach→ParentTarget; sub={:?}",
        runner.state().delayed_triggers[0].ability.sub_ability
    );
    runner.advance_to_end_step();
    advance_through_delayed_end(&mut runner);

    assert!(
        runner.state().delayed_triggers.is_empty(),
        "delayed reattach must have fired; phase={:?} dt={:?} stack={} wf={:?}",
        runner.state().phase,
        runner.state().delayed_triggers.len(),
        runner.state().stack.len(),
        runner.state().waiting_for,
    );
    let gift_obj = &runner.state().objects[&gift];
    assert_eq!(
        gift_obj.zone,
        Zone::Battlefield,
        "Gift returns at the next end step; attached={:?} core={:?} subtypes={:?} kw={:?} host_zone={:?} wf={:?}",
        gift_obj.attached_to,
        gift_obj.card_types.core_types,
        gift_obj.card_types.subtypes,
        gift_obj.keywords,
        runner.state().objects[&host].zone,
        runner.state().waiting_for,
    );
    assert_eq!(
        runner.state().objects[&gift].attached_to,
        Some(AttachTarget::Object(host)),
        "Gift auto-attaches to that creature — no CR 303.4f prompt"
    );
}

#[test]
fn gift_of_immortality_stays_in_graveyard_when_host_gone() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let gift = scenario
        .add_creature(P0, "Gift of Immortality", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(GIFT_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), gift, host);
    assert_eq!(
        runner.state().objects[&gift].attached_to,
        Some(AttachTarget::Object(host))
    );

    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Graveyard, &mut events);
    process_triggers(runner.state_mut(), &events);
    drain_priority(&mut runner);

    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "hostile path must install the delayed reattach before the host is exiled; \
         otherwise the negative assertion can pass without exercising CR 303.4i"
    );
    assert_eq!(
        runner.state().objects[&host].zone,
        Zone::Battlefield,
        "dies trigger must return the host before the hostile exile"
    );

    // CR 303.4i + Gatherer: exile the returned host before end step → Gift remains in GY.
    let mut exile_events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Exile, &mut exile_events);

    runner.advance_to_end_step();
    advance_through_delayed_end(&mut runner);

    assert_eq!(
        runner.state().objects[&gift].zone,
        Zone::Graveyard,
        "Gift remains in the graveyard when the specified host is undefined/illegal"
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ReturnAsAuraTarget { .. }
        ),
        "must not open Aura host choice when the specified host is gone"
    );
}

#[test]
fn next_of_kin_attaches_to_put_creature_not_dying_host() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Dying host A (MV 3); put creature B from hand (MV 2, lesser).
    let host_a = scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 3,
        })
        .id();
    let put_b = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 2,
        })
        .id();
    scenario
        .add_creature(P0, "Hand-Entry Watcher", 1, 1)
        .with_replacement_definition(hand_entry_life_replacement());
    let aura = scenario
        .add_creature(P0, "Next of Kin", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(NEXT_OF_KIN_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, host_a);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(host_a))
    );

    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host_a, Zone::Graveyard, &mut events);
    process_triggers(runner.state_mut(), &events);
    drain_priority(&mut runner);

    assert_eq!(
        runner.state().objects[&put_b].zone,
        Zone::Battlefield,
        "Next of Kin puts the lesser-MV creature"
    );
    assert_eq!(
        runner.state().players[0].life,
        21,
        "hand-origin control: the same replacement must fire for the hand leg"
    );
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "if-you-do delayed reattach installed"
    );
    assert!(
        runner.state().delayed_triggers[0]
            .ability
            .condition
            .is_none(),
        "installed delayed body must not carry OptionalEffectPerformed; got {:?}",
        runner.state().delayed_triggers[0].ability.condition
    );

    runner.advance_to_end_step();
    advance_through_delayed_end(&mut runner);

    assert_eq!(
        runner.state().objects[&aura].zone,
        Zone::Battlefield,
        "Next of Kin returns at end step"
    );
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(put_b)),
        "hostile: attach to put creature B, not dying host A"
    );
}

/// CR 400.1 + CR 400.7 + CR 608.2c: Next of Kin's printed "from your hand or
/// from the command zone" is one instruction over two zones. The command-zone
/// leg must be offered alongside the hand leg, the chosen card must move from
/// the zone it actually occupies, and the "If you do" delayed reattachment must
/// still complete at the next end step.
#[test]
fn next_of_kin_offers_command_zone_and_moves_the_chosen_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host = scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .with_mana_cost(generic_cost(3))
        .id();
    let hand = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(generic_cost(2))
        .id();
    let command = scenario
        .add_creature_to_hand(P0, "Elite Vanguard", 2, 1)
        .with_mana_cost(generic_cost(1))
        .id();
    scenario.with_commander(command);
    // Invalid-zone control: a legal lesser-mana-value creature outside the two
    // named zones must never enter the eligible set.
    let exiled = scenario
        .add_creature_to_exile(P0, "Exiled Bears", 2, 2)
        .with_mana_cost(generic_cost(2))
        .id();
    let aura = scenario
        .add_creature(P0, "Next of Kin", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(NEXT_OF_KIN_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, host);

    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Graveyard, &mut events);
    process_triggers(runner.state_mut(), &events);
    let mut observations = DrainObservations::default();
    let consumed_choice =
        drain_priority_preferring_observed(&mut runner, &[command], &mut observations);

    assert!(
        !matches!(
            &runner.state().waiting_for,
            WaitingFor::EffectZoneChoice {
                privacy_zones: Some(_),
                ..
            }
        ),
        "answering the multi-origin choice must retire its carried scope"
    );
    assert!(
        observations.saw_optional,
        "the printed \"you may\" must reach an OptionalEffectChoice prompt"
    );
    assert!(
        consumed_choice,
        "the two-candidate put must open a card choice"
    );
    assert_eq!(
        observations.zone_choices.len(),
        1,
        "one card-selection prompt for the hand/command union"
    );
    let offered = &observations.zone_choices[0];
    assert!(
        offered.contains(&hand) && offered.contains(&command),
        "the choice must contain both the hand and command legs; offered {offered:?}"
    );
    assert!(
        !offered.contains(&exiled),
        "the exile control must not be an eligible choice; offered {offered:?}"
    );
    assert_eq!(
        runner.state().objects[&command].zone,
        Zone::Battlefield,
        "Next of Kin must offer and move the command-zone creature"
    );
    assert_eq!(
        runner.state().objects[&hand].zone,
        Zone::Hand,
        "the unchosen hand leg stays in hand"
    );
    assert_eq!(
        runner.state().objects[&exiled].zone,
        Zone::Exile,
        "a creature in an unnamed zone is not a legal choice"
    );
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "choosing the command-zone creature installs the if-you-do delayed reattach"
    );

    runner.advance_to_end_step();
    advance_through_delayed_end(&mut runner);

    assert_eq!(
        runner.state().objects[&aura].zone,
        Zone::Battlefield,
        "Next of Kin returns at end step after the command-zone choice"
    );
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(command)),
        "the delayed Attach must bind the put command-zone creature"
    );
}

/// CR 109.5 + CR 113.8: Next of Kin's "you own" and "your ... command zone"
/// are scoped to the Aura's controller, even when that player differs from
/// its owner. Both of the controller's named-zone candidates are eligible;
/// the Aura owner's candidates are decoys.
#[test]
fn next_of_kin_uses_aura_controller_for_owned_zone_union() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::mana::{ManaType, ManaUnit};

    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host = scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .with_mana_cost(generic_cost(3))
        .id();
    let owner_hand_decoy = scenario
        .add_creature_to_hand(P0, "Aura Owner Hand Decoy", 2, 2)
        .with_mana_cost(generic_cost(1))
        .id();
    let owner_command_decoy = scenario
        .add_creature_to_hand(P0, "Aura Owner Command Decoy", 2, 2)
        .with_mana_cost(generic_cost(1))
        .id();
    scenario.with_commander(owner_command_decoy);
    let controller_hand = scenario
        .add_creature_to_hand(P1, "Aura Controller Hand Candidate", 2, 2)
        .with_mana_cost(generic_cost(1))
        .id();
    let controller_command = scenario
        .add_creature_to_hand(P1, "Aura Controller Command Candidate", 2, 2)
        .with_mana_cost(generic_cost(1))
        .id();
    scenario.with_commander(controller_command);
    let aura = scenario
        .add_creature(P0, "Next of Kin", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(NEXT_OF_KIN_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();
    let confiscate = scenario.add_real_card(P1, "Confiscate", Zone::Hand, db);
    scenario.with_mana_pool(
        P1,
        [
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, engine::types::identifiers::ObjectId(0), false, vec![]))
        .collect(),
    );

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, host);
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    runner.cast(confiscate).target_object(aura).resolve();
    assert_eq!(runner.state().objects[&aura].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&aura].owner, P0);
    assert_eq!(runner.state().objects[&confiscate].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&confiscate].attached_to,
        Some(AttachTarget::Object(aura))
    );
    assert_eq!(runner.state().objects[&aura].controller, P1);

    let mut death_events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Graveyard, &mut death_events);
    process_triggers(runner.state_mut(), &death_events);
    let mut observations = DrainObservations::default();
    let consumed_choice =
        drain_priority_preferring_observed(&mut runner, &[controller_command], &mut observations);

    assert!(observations.saw_optional);
    assert!(
        consumed_choice,
        "the controller-owned pair must open a choice"
    );
    assert_eq!(observations.zone_choices.len(), 1);
    let offered = &observations.zone_choices[0];
    assert!(offered.contains(&controller_hand) && offered.contains(&controller_command));
    assert!(
        !offered.contains(&owner_hand_decoy) && !offered.contains(&owner_command_decoy),
        "eligibility follows the Aura controller's ownership, not its owner's: {offered:?}"
    );
    assert_eq!(
        runner.state().objects[&controller_command].zone,
        Zone::Battlefield
    );
    assert_eq!(runner.state().objects[&controller_hand].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&owner_hand_decoy].zone, Zone::Hand);
    assert_eq!(
        runner.state().objects[&owner_command_decoy].zone,
        Zone::Command
    );
    assert_eq!(runner.state().delayed_triggers.len(), 1);

    runner.advance_to_end_step();
    advance_through_delayed_end(&mut runner);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(controller_command)),
        "the delayed Attach must bind the selected controller-owned card"
    );
}

/// CR 400.6 + CR 608.2c: Next of Kin's selected-object origin controls the
/// proposed zone-change event for a singleton from either named zone. The
/// replacement is a supplementary synthetic seam fixture, not a printed card
/// or support claim; Next of Kin supplies the real production move.
#[test]
fn next_of_kin_singleton_uses_the_selected_origin_for_replacement() {
    for (origin, name, expected_life) in [
        (Zone::Hand, "Grizzly Bears", 21),
        (Zone::Command, "Elite Vanguard", 20),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);

        let host = scenario
            .add_creature(P0, "Hill Giant", 3, 3)
            .with_mana_cost(generic_cost(3))
            .id();
        let chosen = scenario
            .add_creature_to_hand(P0, name, 2, 2)
            .with_mana_cost(generic_cost(1))
            .id();
        if origin == Zone::Command {
            scenario.with_commander(chosen);
        }
        scenario
            .add_creature(P0, "Hand-Entry Watcher", 1, 1)
            .with_replacement_definition(hand_entry_life_replacement());
        let aura = scenario
            .add_creature(P0, "Next of Kin", 0, 0)
            .as_enchantment()
            .with_subtypes(vec!["Aura"])
            .from_oracle_text(NEXT_OF_KIN_ORACLE)
            .with_keyword(Keyword::Enchant(TargetFilter::Typed(
                TypedFilter::creature(),
            )))
            .id();

        let mut runner = scenario.build();
        assert_eq!(runner.state().objects[&chosen].zone, origin);
        attach_to(runner.state_mut(), aura, host);

        let mut events = Vec::new();
        engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Graveyard, &mut events);
        process_triggers(runner.state_mut(), &events);
        let mut observations = DrainObservations::default();
        let consumed_choice =
            drain_priority_preferring_observed(&mut runner, &[], &mut observations);

        assert!(
            observations.saw_optional,
            "Next of Kin's printed \"you may\" must reach the optional prompt"
        );
        assert!(
            !consumed_choice && observations.zone_choices.is_empty(),
            "one mandatory candidate must auto-resolve without a card-choice prompt"
        );
        assert_eq!(
            runner.state().objects[&chosen].zone,
            Zone::Battlefield,
            "Next of Kin must put the singleton from {origin:?}"
        );
        assert_eq!(
            runner.state().players[0].life,
            expected_life,
            "the Hand-origin replacement fires only for the Hand case"
        );
        assert_eq!(
            runner.state().delayed_triggers.len(),
            1,
            "putting the chosen creature installs Next of Kin's delayed reattach"
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().stack.is_empty());

        runner.advance_to_end_step();
        advance_through_delayed_end(&mut runner);

        assert_eq!(
            runner.state().objects[&aura].attached_to,
            Some(AttachTarget::Object(chosen)),
            "the delayed Attach must bind the creature put from {origin:?}"
        );
    }
}

/// CR 608.2c + CR 608.2d: impossible empty populations complete without a
/// choice, a singleton resolves immediately, and multiple candidates open a
/// real card choice through the public action.
#[test]
fn next_of_kin_empty_singleton_and_multiple_candidates_schedule_correctly() {
    let mut empty_scenario = GameScenario::new();
    empty_scenario.at_phase(Phase::PreCombatMain);
    let empty_host = empty_scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .with_mana_cost(generic_cost(3))
        .id();
    let empty_aura = empty_scenario
        .add_creature(P0, "Next of Kin", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(NEXT_OF_KIN_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();
    let mut empty_runner = empty_scenario.build();
    attach_to(empty_runner.state_mut(), empty_aura, empty_host);
    let mut death_events = Vec::new();
    engine::game::zones::move_to_zone(
        empty_runner.state_mut(),
        empty_host,
        Zone::Graveyard,
        &mut death_events,
    );
    process_triggers(empty_runner.state_mut(), &death_events);
    assert_eq!(empty_runner.state().stack.len(), 1);
    assert!(matches!(
        &empty_runner.state().stack[0].kind,
        StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == empty_aura
    ));
    let mut empty_observations = DrainObservations::default();
    let empty_consumed =
        drain_priority_preferring_observed(&mut empty_runner, &[], &mut empty_observations);
    assert!(!empty_consumed && empty_observations.zone_choices.is_empty());
    assert!(matches!(
        empty_runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(empty_runner.state().stack.is_empty());
    assert!(empty_runner.state().delayed_triggers.is_empty());
    assert_eq!(
        empty_runner.state().objects[&empty_host].zone,
        Zone::Graveyard,
        "the enchanted creature is outside Next of Kin's eligible origins"
    );
    assert_eq!(
        empty_runner.state().objects[&empty_aura].zone,
        Zone::Graveyard
    );

    let mut single_scenario = GameScenario::new();
    single_scenario.at_phase(Phase::PreCombatMain);
    let single_host = single_scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .with_mana_cost(generic_cost(3))
        .id();
    let single_candidate = single_scenario
        .add_creature_to_hand(P0, "Hand Bear", 2, 2)
        .with_mana_cost(generic_cost(1))
        .id();
    let single_aura = single_scenario
        .add_creature(P0, "Next of Kin", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(NEXT_OF_KIN_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();
    let mut single_runner = single_scenario.build();
    attach_to(single_runner.state_mut(), single_aura, single_host);
    let mut single_death_events = Vec::new();
    engine::game::zones::move_to_zone(
        single_runner.state_mut(),
        single_host,
        Zone::Graveyard,
        &mut single_death_events,
    );
    process_triggers(single_runner.state_mut(), &single_death_events);
    let mut single_observations = DrainObservations::default();
    let single_consumed =
        drain_priority_preferring_observed(&mut single_runner, &[], &mut single_observations);
    assert!(single_observations.saw_optional);
    assert!(!single_consumed && single_observations.zone_choices.is_empty());
    assert_eq!(
        single_runner.state().objects[&single_candidate].zone,
        Zone::Battlefield
    );
    assert_eq!(single_runner.state().delayed_triggers.len(), 1);
    assert!(matches!(
        single_runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(single_runner.state().stack.is_empty());
    single_runner.advance_to_end_step();
    advance_through_delayed_end(&mut single_runner);
    assert_eq!(
        single_runner.state().objects[&single_aura].attached_to,
        Some(AttachTarget::Object(single_candidate))
    );

    let mut multiple_runner = open_next_of_kin_choice(1, 1, 1);
    let WaitingFor::EffectZoneChoice { cards, .. } = &multiple_runner.state().waiting_for else {
        panic!("multiple eligible creatures must reach the card-choice prompt");
    };
    assert_eq!(
        cards.len(),
        2,
        "one Hand and one Command creature are eligible"
    );
    let command = cards
        .iter()
        .copied()
        .find(|id| multiple_runner.state().objects[id].zone == Zone::Command)
        .expect("the command-zone creature is offered");
    let hand = cards
        .iter()
        .copied()
        .find(|id| multiple_runner.state().objects[id].zone == Zone::Hand)
        .expect("the hand creature is offered");
    let multiple_aura = multiple_runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Next of Kin")
        .map(|object| object.id)
        .expect("the printed Aura is staged");
    multiple_runner
        .act(GameAction::SelectCards { cards: vec![hand] })
        .expect("the chooser may select the legal hand candidate");
    multiple_runner.advance_until_stack_empty();
    assert!(matches!(
        multiple_runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(multiple_runner.state().stack.is_empty());
    assert_eq!(
        multiple_runner.state().objects[&hand].zone,
        Zone::Battlefield
    );
    assert_eq!(
        multiple_runner.state().objects[&command].zone,
        Zone::Command
    );
    assert_eq!(multiple_runner.state().delayed_triggers.len(), 1);

    multiple_runner.advance_to_end_step();
    advance_through_delayed_end(&mut multiple_runner);
    assert_eq!(
        multiple_runner.state().objects[&multiple_aura].attached_to,
        Some(AttachTarget::Object(hand))
    );
}

/// CR 402.3 + CR 608.2c: an empty Stormkeld population completes without a
/// card prompt; a nonempty optional population still opens a redacted prompt
/// and can be declined through the public action.
#[test]
fn stormkeld_empty_population_finishes_and_nonempty_may_be_declined() {
    let mut empty_scenario = GameScenario::new();
    empty_scenario.at_phase(Phase::PreCombatMain);
    empty_scenario.add_land_to_hand(P0, "Hand Land");
    let curator = empty_scenario
        .add_creature_to_hand_from_oracle(P0, "Stormkeld Curator", 6, 6, STORMKELD_CURATOR_ORACLE)
        .id();
    let mut empty_runner = empty_scenario.build();
    let mut enter_events = Vec::new();
    engine::game::zones::move_to_zone(
        empty_runner.state_mut(),
        curator,
        Zone::Battlefield,
        &mut enter_events,
    );
    process_triggers(empty_runner.state_mut(), &enter_events);

    let mut saw_optional = false;
    for _ in 0..64 {
        match empty_runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if empty_runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                empty_runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve Stormkeld Curator");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                saw_optional = true;
                empty_runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Stormkeld Curator's printed may ability");
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(
                    empty_runner.state_mut(),
                );
            }
            WaitingFor::EffectZoneChoice { .. } => {
                panic!("an empty population must not open a card-choice prompt");
            }
            other => panic!("unexpected empty Stormkeld boundary: {other:?}"),
        }
    }
    assert!(
        saw_optional,
        "the Stormkeld ETB trigger reached its may prompt"
    );
    assert!(matches!(
        empty_runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(empty_runner.state().stack.is_empty());
    assert_eq!(
        empty_runner.state().objects[&curator].zone,
        Zone::Battlefield
    );
    assert!(!empty_runner.state().objects.values().any(|object| {
        object.zone == Zone::Battlefield
            && object
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Aura")
    }));

    let mut runner = open_stormkeld_choice(1, 1, 0);
    let WaitingFor::EffectZoneChoice {
        cards,
        count,
        min_count,
        up_to,
        privacy_zones: Some(privacy),
        ..
    } = &runner.state().waiting_for
    else {
        panic!("a nonempty optional Aura population must open a card choice");
    };
    assert_eq!(cards.len(), 1, "the hand Aura is a legal candidate");
    assert_eq!((*count, *min_count, *up_to), (1, 0, true));
    assert!(privacy.contains(&Zone::Hand) && privacy.contains(&Zone::Graveyard));

    let opponent = filter_state_for_viewer(runner.state(), P1);
    let WaitingFor::EffectZoneChoice {
        cards: opponent_cards,
        count: opponent_count,
        min_count: opponent_min_count,
        up_to: opponent_up_to,
        ..
    } = &opponent.waiting_for
    else {
        panic!("the observer must retain the normalized choice envelope");
    };
    assert!(opponent_cards.is_empty());
    assert_eq!(
        (*opponent_count, *opponent_min_count, *opponent_up_to),
        (0, 0, true)
    );

    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("the chooser may decline the optional population");
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::EffectZoneChoice {
            privacy_zones: Some(_),
            ..
        }
    ));
    assert!(!runner.state().objects.values().any(|object| {
        object.zone == Zone::Battlefield
            && object
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Aura")
    }));
}

/// Invalid-zone control: a lesser-mana-value creature that is only in exile is
/// not named by Next of Kin, so the optional trigger must find no legal card,
/// move nothing, and install no delayed reattachment.
#[test]
fn next_of_kin_ignores_a_creature_outside_hand_and_command() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host = scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .with_mana_cost(generic_cost(3))
        .id();
    let exiled = scenario
        .add_creature_to_exile(P0, "Exiled Bears", 2, 2)
        .with_mana_cost(generic_cost(2))
        .id();
    let aura = scenario
        .add_creature(P0, "Next of Kin", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(NEXT_OF_KIN_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, host);

    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Graveyard, &mut events);
    process_triggers(runner.state_mut(), &events);
    assert_eq!(runner.state().stack.len(), 1);
    assert!(matches!(
        &runner.state().stack[0].kind,
        StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura
    ));
    let mut observations = DrainObservations::default();
    let consumed_choice = drain_priority_preferring_observed(&mut runner, &[], &mut observations);

    assert!(
        !consumed_choice && observations.zone_choices.is_empty(),
        "an empty legal population completes without a card-choice prompt"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&exiled].zone,
        Zone::Exile,
        "the exile creature must stay exiled"
    );
    assert_eq!(
        runner.state().objects[&aura].zone,
        Zone::Graveyard,
        "no legal choice means the Aura stays in the graveyard"
    );
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "the if-you-do delayed reattach must not install without a performed put"
    );
}

/// Drive Next of Kin's dies trigger through the production optional prompt to
/// the multi-origin `EffectZoneChoice`, without choosing a card. `eligible`
/// hand creatures are mana value 2; `lands` filler cards keep the hand size
/// controllable for the visibility comparison.
fn open_next_of_kin_choice(
    eligible_hand_creatures: usize,
    lands: usize,
    commanders: usize,
) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host = scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .with_mana_cost(generic_cost(3))
        .id();
    for index in 0..commanders {
        let command = scenario
            .add_creature_to_hand(P0, &format!("Command Vanguard {index}"), 2, 1)
            .with_mana_cost(generic_cost(1))
            .id();
        scenario.with_commander(command);
    }
    for index in 0..eligible_hand_creatures {
        scenario
            .add_creature_to_hand(P0, &format!("Hand Bear {index}"), 2, 2)
            .with_mana_cost(generic_cost(2));
    }
    for index in 0..lands {
        scenario.add_land_to_hand(P0, &format!("Hand Land {index}"));
    }
    let aura = scenario
        .add_creature(P0, "Next of Kin", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(NEXT_OF_KIN_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, host);
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Graveyard, &mut events);
    process_triggers(runner.state_mut(), &events);

    for _ in 0..64 {
        match &runner.state().waiting_for {
            WaitingFor::EffectZoneChoice { privacy_zones, .. } => {
                let zones = privacy_zones
                    .as_ref()
                    .expect("the multi-origin scope must be carried on the prompt");
                assert!(
                    zones.contains(&Zone::Hand) && zones.contains(&Zone::Command),
                    "the carried scope must name both Next of Kin legs; got {zones:?}"
                );
                return runner;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve Next of Kin");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the you-may prompt");
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected prompt before Next of Kin's choice: {other:?}"),
        }
    }
    panic!("Next of Kin's multi-origin choice did not open");
}

/// CR 402.3: opponent payloads must not reveal how many hidden hand cards are
/// eligible. Two equal-sized hands with different eligible counts (zero
/// creatures and two lands vs one creature and one land) must produce the same
/// opponent view, while the chooser still sees the exact options.
#[test]
fn next_of_kin_mixed_choice_redacts_private_eligibility() {
    // Equal hand size (2), zero vs one eligible hidden card, with two public
    // command-zone candidates. If the redaction keyed on the current candidate
    // set, the zero-eligible payload would expose both commanders while the
    // one-eligible payload would be empty, leaking whether the hand contains a
    // qualifying card.
    let zero_eligible = open_next_of_kin_choice(0, 2, 2);
    let one_eligible = open_next_of_kin_choice(1, 1, 2);

    for (runner, expect_hand) in [(&zero_eligible, false), (&one_eligible, true)] {
        let WaitingFor::EffectZoneChoice { cards, .. } = &runner.state().waiting_for else {
            panic!("the unfiltered choice must be open");
        };
        let has_hand = cards.iter().any(|id| {
            runner
                .state()
                .objects
                .get(id)
                .is_some_and(|object| object.zone == Zone::Hand)
        });
        assert_eq!(
            has_hand, expect_hand,
            "reach guard: hand eligibility mismatch; got {cards:?}"
        );
        assert_eq!(
            cards
                .iter()
                .filter(|id| runner
                    .state()
                    .objects
                    .get(id)
                    .is_some_and(|object| object.zone == Zone::Command))
                .count(),
            2,
            "reach guard: both public command-zone candidates must be offered; got {cards:?}"
        );
    }

    let opponent_zero = filter_state_for_viewer(zero_eligible.state(), P1);
    let opponent_one = filter_state_for_viewer(one_eligible.state(), P1);
    let WaitingFor::EffectZoneChoice {
        cards: opponent_cards_zero,
        count: opponent_count_zero,
        min_count: opponent_min_zero,
        up_to: opponent_up_to_zero,
        ..
    } = &opponent_zero.waiting_for
    else {
        panic!("opponent must still see the redacted choice envelope");
    };
    let WaitingFor::EffectZoneChoice {
        cards: opponent_cards_one,
        count: opponent_count_one,
        min_count: opponent_min_one,
        up_to: opponent_up_to_one,
        ..
    } = &opponent_one.waiting_for
    else {
        panic!("opponent must still see the redacted choice envelope");
    };
    assert!(
        opponent_cards_zero.is_empty() && opponent_cards_one.is_empty(),
        "equal-sized hands with different eligible counts must have identical, empty opponent payloads; got {opponent_cards_zero:?} and {opponent_cards_one:?}"
    );
    assert_eq!(
        (
            *opponent_count_zero,
            *opponent_min_zero,
            *opponent_up_to_zero,
            *opponent_count_one,
            *opponent_min_one,
            *opponent_up_to_one,
        ),
        (0, 0, true, 0, 0, true),
        "the full observer envelope must be normalized independently of hidden eligibility"
    );

    let chooser_zero = filter_state_for_viewer(zero_eligible.state(), P0);
    let chooser_one = filter_state_for_viewer(one_eligible.state(), P0);
    let WaitingFor::EffectZoneChoice {
        cards: chooser_cards_zero,
        ..
    } = &chooser_zero.waiting_for
    else {
        panic!("chooser must retain the exact choice");
    };
    let WaitingFor::EffectZoneChoice {
        cards: chooser_cards_one,
        ..
    } = &chooser_one.waiting_for
    else {
        panic!("chooser must retain the exact choice");
    };
    assert_eq!(
        chooser_cards_zero.len(),
        2,
        "chooser sees both command-zone creatures"
    );
    assert_eq!(
        chooser_cards_one.len(),
        3,
        "chooser sees one hand creature plus both command-zone creatures"
    );
    assert!(
        chooser_cards_zero
            .iter()
            .chain(chooser_cards_one)
            .all(|id| *id != engine::types::identifiers::ObjectId(0)),
        "the chooser must see exact object ids, not redaction placeholders"
    );
}

/// A printed public-first mixed scope (Stormkeld Curator's `[Graveyard, Hand]`)
/// must report Hand in the prompt so a zero-hand-eligible choice is redacted
/// exactly like a one-hand-eligible one. Equal hand sizes (2) isolate the
/// hidden eligibility difference.
#[test]
fn stormkeld_curator_public_first_scope_redacts_private_eligibility() {
    let zero_eligible = open_stormkeld_choice(0, 2, 1);
    let one_eligible = open_stormkeld_choice(1, 1, 1);

    for runner in [&zero_eligible, &one_eligible] {
        let WaitingFor::EffectZoneChoice { zone, cards, .. } = &runner.state().waiting_for else {
            panic!("Stormkeld Curator's Aura choice must be open");
        };
        assert_eq!(
            *zone,
            Zone::Hand,
            "a mixed Graveyard/Hand scope must report its private leg"
        );
        assert!(
            cards.iter().any(|id| runner
                .state()
                .objects
                .get(id)
                .is_some_and(|object| object.zone == Zone::Graveyard)),
            "reach guard: the graveyard Aura must be offered; got {cards:?}"
        );
    }

    let opponent_zero = filter_state_for_viewer(zero_eligible.state(), P1);
    let opponent_one = filter_state_for_viewer(one_eligible.state(), P1);
    let WaitingFor::EffectZoneChoice {
        cards: opponent_cards_zero,
        count: opponent_count_zero,
        min_count: opponent_min_zero,
        up_to: opponent_up_to_zero,
        ..
    } = &opponent_zero.waiting_for
    else {
        panic!("opponent must still see the redacted choice envelope");
    };
    let WaitingFor::EffectZoneChoice {
        cards: opponent_cards_one,
        count: opponent_count_one,
        min_count: opponent_min_one,
        up_to: opponent_up_to_one,
        ..
    } = &opponent_one.waiting_for
    else {
        panic!("opponent must still see the redacted choice envelope");
    };
    assert!(
        opponent_cards_zero.is_empty() && opponent_cards_one.is_empty(),
        "public-first mixed scope: equal hands with different eligible counts may not differ; got {opponent_cards_zero:?} and {opponent_cards_one:?}"
    );
    assert_eq!(
        (
            *opponent_count_zero,
            *opponent_min_zero,
            *opponent_up_to_zero,
            *opponent_count_one,
            *opponent_min_one,
            *opponent_up_to_one
        ),
        (0, 0, true, 0, 0, true),
        "the full observer envelope must be normalized for non-choosers"
    );

    let chooser_zero = filter_state_for_viewer(zero_eligible.state(), P0);
    let chooser_one = filter_state_for_viewer(one_eligible.state(), P0);
    let WaitingFor::EffectZoneChoice {
        cards: chooser_cards_zero,
        count: chooser_count_zero,
        ..
    } = &chooser_zero.waiting_for
    else {
        panic!("chooser must retain the exact choice");
    };
    let WaitingFor::EffectZoneChoice {
        cards: chooser_cards_one,
        count: chooser_count_one,
        ..
    } = &chooser_one.waiting_for
    else {
        panic!("chooser must retain the exact choice");
    };
    assert_eq!(
        chooser_cards_zero.len(),
        1,
        "chooser sees only the graveyard Aura"
    );
    assert_eq!(
        chooser_cards_one.len(),
        2,
        "chooser sees the graveyard and hand Auras"
    );
    assert_eq!(
        (*chooser_count_zero, *chooser_count_one),
        (1, 2),
        "chooser keeps the exact eligible bounds"
    );

    // CR 402.3: the prompt-owned scope must survive the modern wire, redact
    // the observer, and leave the chooser a legal answer. A predecessor save
    // has no prompt field at all; the paused producer must reconstruct the
    // same private leg after a real decode, with the same chooser control.
    for (runner, label) in [(&zero_eligible, "zero"), (&one_eligible, "one")] {
        // Modern wire: actual encode/decode, not an in-memory capture.
        let live_saved =
            serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
                .expect("the live prompt saves");
        let live_restored = serde_json::from_str::<PersistedGameState>(&live_saved)
            .expect("the live prompt decodes")
            .into_game_state()
            .expect("the live prompt restores");
        let WaitingFor::EffectZoneChoice {
            privacy_zones: live_privacy,
            cards: live_offered,
            ..
        } = &live_restored.waiting_for
        else {
            panic!("{label}: the serde-restored prompt must be open");
        };
        let live_scope = live_privacy
            .as_deref()
            .expect("the producer scope must survive serialization");
        assert!(
            live_scope.contains(&Zone::Graveyard) && live_scope.contains(&Zone::Hand),
            "{label}: the saved scope must name both scan zones; got {live_scope:?}"
        );
        let live_offered = live_offered.clone();
        let live_opponent = filter_state_for_viewer(&live_restored, P1);
        let WaitingFor::EffectZoneChoice {
            cards: live_cards,
            count: live_count,
            min_count: live_min_count,
            up_to: live_up_to,
            ..
        } = &live_opponent.waiting_for
        else {
            panic!("{label}: the serde-restored prompt must project");
        };
        assert!(
            live_cards.is_empty(),
            "{label}: the serde-restored scope must redact hidden ids; got {live_cards:?}"
        );
        assert_eq!(
            (*live_count, *live_min_count, *live_up_to),
            (0, 0, true),
            "{label}: the serde-restored scope must normalize the observer envelope"
        );
        let mut live_runner = GameRunner::from_state(live_restored);
        live_runner
            .act(GameAction::SelectCards {
                cards: live_offered,
            })
            .expect("the serde-restored prompt accepts its offered ids");
        live_runner.advance_until_stack_empty();
        assert!(
            !matches!(
                live_runner.state().waiting_for,
                WaitingFor::EffectZoneChoice { .. }
            ),
            "{label}: the serde-restored prompt settles after its offered ids are submitted"
        );

        // Predecessor wire: the prompt carries no scope field at all, and the
        // validation zone is the public first scan zone. The fallback must
        // reconstruct privacy from the exact paused producer.
        let mut legacy = runner.state().clone();
        let WaitingFor::EffectZoneChoice {
            zone,
            privacy_zones,
            ..
        } = &mut legacy.waiting_for
        else {
            panic!("legacy state must hold the choice");
        };
        *zone = Zone::Graveyard;
        *privacy_zones = None;
        let legacy_saved = serde_json::to_string(&PersistedGameState::capture(legacy))
            .expect("the predecessor-wire prompt saves");
        // A legacy journal held no prompt commands, so the check reads the save without it.
        let mut carriers: serde_json::Value =
            serde_json::from_str(&legacy_saved).expect("the predecessor-wire save is JSON");
        carriers["state"]
            .as_object_mut()
            .expect("a trusted save holds its state")
            .remove("resolved_rules_journal");
        assert!(
            !carriers.to_string().contains("privacy_zones"),
            "{label}: the missing-field fixture must omit the prompt scope"
        );
        let restored = serde_json::from_str::<PersistedGameState>(&legacy_saved)
            .expect("the predecessor-wire prompt decodes")
            .into_game_state()
            .expect("the predecessor-wire prompt restores");
        let WaitingFor::EffectZoneChoice {
            zone,
            cards: offered,
            privacy_zones,
            ..
        } = &restored.waiting_for
        else {
            panic!("restored state must retain the choice");
        };
        assert!(
            privacy_zones.is_none(),
            "{label}: the predecessor fixture must exercise the absent-field fallback"
        );
        assert_eq!(
            *zone,
            Zone::Graveyard,
            "validation keeps the legacy public zone; privacy is derived from the producer scope"
        );
        let offered = offered.clone();

        let opponent = filter_state_for_viewer(&restored, P1);
        let WaitingFor::EffectZoneChoice {
            cards: opponent_cards,
            count: opponent_count,
            min_count: opponent_min_count,
            up_to: opponent_up_to,
            ..
        } = &opponent.waiting_for
        else {
            panic!("restored opponent must see the redacted envelope");
        };
        assert!(
            opponent_cards.is_empty(),
            "{label}: restored opponent cards must be empty; got {opponent_cards:?}"
        );
        assert_eq!(
            (*opponent_count, *opponent_min_count, *opponent_up_to),
            (0, 0, true),
            "{label}: restored observer envelope must be normalized"
        );

        // Submit exactly the ids the restored prompt offered and settle it.
        let mut restored_runner = GameRunner::from_state(restored);
        restored_runner
            .act(GameAction::SelectCards {
                cards: offered.clone(),
            })
            .expect("restored prompt accepts its originally offered ids");
        restored_runner.advance_until_stack_empty();
        assert!(
            !matches!(
                restored_runner.state().waiting_for,
                WaitingFor::EffectZoneChoice { .. }
            ),
            "{label}: the restored prompt settles after its offered ids are submitted"
        );
    }
}
/// Drive Stormkeld Curator's ETB to its `EffectZoneChoice` without selecting an
/// Aura. The parsed target is `InAnyZone [Graveyard, Hand]` — a public-first
/// mixed scope — so this fixture exercises the producer's private-zone
/// selection rather than Next of Kin's already-Hand-first order.
fn open_stormkeld_choice(hand_auras: usize, lands: usize, graveyard_auras: usize) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for index in 0..graveyard_auras {
        scenario
            .add_creature_to_graveyard(P0, &format!("Grave Aura {index}"), 0, 0)
            .as_enchantment()
            .with_subtypes(vec!["Aura"]);
    }
    for index in 0..hand_auras {
        scenario
            .add_creature_to_hand(P0, &format!("Hand Aura {index}"), 0, 0)
            .as_enchantment()
            .with_subtypes(vec!["Aura"]);
    }
    for index in 0..lands {
        scenario.add_land_to_hand(P0, &format!("Hand Land {index}"));
    }
    let curator = scenario
        .add_creature_to_hand(P0, "Stormkeld Curator", 6, 6)
        .from_oracle_text(STORMKELD_CURATOR_ORACLE)
        .id();

    let mut runner = scenario.build();
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), curator, Zone::Battlefield, &mut events);
    process_triggers(runner.state_mut(), &events);

    for _ in 0..64 {
        match &runner.state().waiting_for {
            WaitingFor::EffectZoneChoice { .. } => return runner,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve Stormkeld Curator");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the you-may prompt");
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected prompt before Stormkeld Curator's choice: {other:?}"),
        }
    }
    panic!("Stormkeld Curator's Aura choice did not open");
}

/// Generic mana cost for a staged card's mana value.
fn generic_cost(generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: vec![],
        generic,
    }
}

/// Replacement witness for the proposed-event origin: gain 1 life when a
/// creature would enter the battlefield from a hand. Used by the lone-command
/// test to prove the command-zone pick is not proposed as a hand move.
fn hand_entry_life_replacement() -> ReplacementDefinition {
    ReplacementDefinition::new(ReplacementEvent::ChangeZone)
        .valid_card(TargetFilter::Typed(TypedFilter::creature()))
        .destination_zone(Zone::Battlefield)
        .condition(ReplacementCondition::EnteredFromZone {
            origin_constraint: Some(OriginConstraint::Equals(Zone::Hand)),
            cast_origin: None,
        })
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
        ))
}

#[test]
fn lynde_returns_curse_attached_to_controller() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let _lynde = scenario
        .add_creature(P0, "Lynde, Cheerful Tormentor", 2, 4)
        .from_oracle_text(LYNDE_ORACLE)
        .id();
    let curse = scenario
        .add_creature(P0, "Curse of Thirst", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura", "Curse"])
        .with_keyword(Keyword::Enchant(TargetFilter::Player))
        .id();

    let mut runner = scenario.build();
    attach_to_player(runner.state_mut(), curse, P0);
    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Player(P0))
    );

    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), curse, Zone::Graveyard, &mut events);
    process_triggers(runner.state_mut(), &events);
    drain_priority(&mut runner);

    assert_eq!(runner.state().delayed_triggers.len(), 1);

    runner.advance_to_end_step();
    advance_through_delayed_end(&mut runner);

    assert_eq!(runner.state().objects[&curse].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Player(P0)),
        "Lynde returns the Curse attached to you"
    );
}

#[test]
fn smoke_shroud_and_dragon_breath_attach_host_is_parent_target() {
    for (name, oracle) in [
        ("Smoke Shroud", SMOKE_SHROUD_ORACLE),
        ("Dragon Breath", DRAGON_BREATH_ORACLE),
    ] {
        let parsed = parse_oracle_text(
            oracle,
            name,
            &[],
            &["Enchantment".to_string()],
            &["Aura".to_string()],
        );
        assert_eq!(
            event_subject_return_attach_host(&parsed),
            &TargetFilter::ParentTarget,
            "{name}: GY return Attach host must be ParentTarget (that creature)"
        );
    }
}

#[test]
fn cass_preserves_equipment_reattach_continuation() {
    let parsed = parse_oracle_text(
        CASS_ORACLE,
        "Cass, Hand of Vengeance",
        &[],
        &["Creature".to_string()],
        &["Human".to_string(), "Assassin".to_string()],
    );
    let execute = parsed
        .triggers
        .first()
        .and_then(|t| t.execute.as_ref())
        .expect("Cass dies trigger");
    assert!(
        ability_chain_contains_equipment_attach(execute),
        "Cass must preserve Equipment reattach continuation; execute={:?}",
        execute.effect
    );
    fn find_equipment_attach(
        def: &engine::types::ability::AbilityDefinition,
    ) -> Option<(TargetFilter, TargetFilter)> {
        match def.effect.as_ref() {
            Effect::Attach {
                attachment: TargetFilter::Typed(tf),
                target,
                ..
            } if tf.type_filters.iter().any(
                |f| matches!(f, engine::types::ability::TypeFilter::Subtype(s) if s == "Equipment"),
            ) =>
            {
                Some((TargetFilter::Typed(tf.clone()), target.clone()))
            }
            _ => def
                .sub_ability
                .as_deref()
                .and_then(find_equipment_attach)
                .or_else(|| def.else_ability.as_deref().and_then(find_equipment_attach)),
        }
    }
    let (attachment, target) =
        find_equipment_attach(execute).expect("Equipment Attach in Cass chain");
    match &attachment {
        TargetFilter::Typed(tf) => {
            assert!(
                tf.properties
                    .contains(&engine::types::ability::FilterProp::AttachedTo {
                        to: engine::types::ability::AttachmentReferent::Source
                    }),
                "Equipment must look back via AttachedToSource LKI, got {tf:?}"
            );
        }
        other => panic!("expected Typed Equipment, got {other:?}"),
    }
    assert!(
        matches!(target, TargetFilter::ParentTarget),
        "Cass 'to that creature' must be ParentTarget (chosen Aura host), got {target:?}"
    );
}

#[test]
fn storm_herald_preserves_delayed_exile_continuation() {
    let parsed = parse_oracle_text(
        STORM_HERALD_ORACLE,
        "Storm Herald",
        &[],
        &["Creature".to_string()],
        &["Human".to_string(), "Shaman".to_string()],
    );
    let execute = parsed
        .triggers
        .first()
        .and_then(|t| t.execute.as_ref())
        .expect("Storm Herald ETB");
    assert!(
        ability_chain_contains_delayed_exile(execute),
        "Storm Herald must preserve delayed exile continuation; execute={:?}",
        execute.effect
    );
    fn find_cdt(
        def: &engine::types::ability::AbilityDefinition,
    ) -> Option<&engine::types::ability::AbilityDefinition> {
        if matches!(def.effect.as_ref(), Effect::CreateDelayedTrigger { .. }) {
            return Some(def);
        }
        def.sub_ability
            .as_deref()
            .and_then(find_cdt)
            .or_else(|| def.else_ability.as_deref().and_then(find_cdt))
    }
    let cdt = find_cdt(execute).expect("CreateDelayedTrigger");
    let Effect::CreateDelayedTrigger {
        uses_tracked_set,
        effect,
        ..
    } = cdt.effect.as_ref()
    else {
        unreachable!()
    };
    assert!(
        *uses_tracked_set,
        "Storm Herald 'those Auras' delayed exile must set uses_tracked_set"
    );
    assert!(
        matches!(
            effect.effect.as_ref(),
            Effect::ChangeZone {
                destination: Zone::Exile,
                target: TargetFilter::TrackedSet { .. },
                ..
            }
        ),
        "delayed body must exile TrackedSet, got {:?}",
        effect.effect
    );
    // Leave-battlefield rider must be AddTargetReplacement (TrackedSet), not a
    // fake immediate ChangeZone Exile ParentTarget claiming support.
    fn find_leave_rider(def: &engine::types::ability::AbilityDefinition) -> Option<&Effect> {
        match def.effect.as_ref() {
            e @ Effect::AddTargetReplacement { .. } => Some(e),
            e @ Effect::Unimplemented { .. } => Some(e),
            e @ Effect::ChangeZone {
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
                ..
            } => Some(e),
            _ => def
                .sub_ability
                .as_deref()
                .and_then(find_leave_rider)
                .or_else(|| def.else_ability.as_deref().and_then(find_leave_rider)),
        }
    }
    match find_leave_rider(execute) {
        Some(Effect::AddTargetReplacement {
            target: ReplacementRecipient::Filter(TargetFilter::TrackedSet { .. }),
            ..
        }) => {}
        Some(Effect::Unimplemented { .. }) => {}
        Some(other) => panic!(
            "leave-battlefield rider must be AddTargetReplacement{{TrackedSet}} or \
             Unimplemented, got {other:?}"
        ),
        None => panic!("expected leave-battlefield rider in Storm Herald chain"),
    }
}

#[test]
fn cass_reattaches_equipment_to_chosen_host_via_pipeline() {
    // CR 400.7j + CR 608.2c + CR 701.3a: drive the printed Cass dies trigger
    // through process_triggers → TriggerTargetSelection → resolution. ParentTarget
    // for the Equipment attach must bind the chosen host without a test-side
    // stamp_host helper.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let bearer = scenario.add_creature(P0, "Bearer", 2, 2).id();
    let cass = scenario
        .add_creature(P0, "Cass, Hand of Vengeance", 2, 2)
        .from_oracle_text(CASS_ORACLE)
        .id();
    let equipment = scenario
        .add_creature(P0, "Bonesplitter", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .id();

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), equipment, cass);

    let mut death_events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), cass, Zone::Graveyard, &mut death_events);
    process_triggers(runner.state_mut(), &death_events);
    assert!(
        !runner.state().stack.is_empty()
            || matches!(
                runner.state().waiting_for,
                WaitingFor::TriggerTargetSelection { .. } | WaitingFor::OrderTriggers { .. }
            ),
        "Cass dies trigger must be pending after equipped Cass dies; \
         stack={} waiting={:?}",
        runner.state().stack.len(),
        runner.state().waiting_for
    );
    drain_priority_preferring(&mut runner, &[bearer, equipment]);

    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(AttachTarget::Object(bearer)),
        "Equipment that was attached to dying Cass must reattach to chosen bearer; \
         attached_to={:?}",
        runner.state().objects[&equipment].attached_to
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ReturnAsAuraTarget { .. }
        ),
        "must not open CR 303.4f Aura host choice for Equipment reattach"
    );
}

/// CR 614.1a + CR 400.7: the object carries Storm Herald's host-lifetime
/// leave-the-battlefield replacement (`Moved`, `valid_card: SelfRef`, ends when
/// the host leaves the battlefield).
fn assert_has_leave_battlefield_exile_rider(
    state: &engine::types::game_state::GameState,
    id: engine::types::identifiers::ObjectId,
) {
    assert!(
        state.objects[&id]
            .replacement_definitions
            .as_slice()
            .iter()
            .any(|replacement| {
                replacement.event == engine::types::replacements::ReplacementEvent::Moved
                    && replacement.valid_card == Some(TargetFilter::SelfRef)
                    && replacement.expiry == Some(RestrictionExpiry::UntilHostLeavesPlay)
            }),
        "the returned Aura must carry the leave-the-battlefield exile replacement; got {:?}",
        state.objects[&id].replacement_definitions
    );
}

/// A Storm Herald whose ETB has resolved: the returned Aura `aura` is attached to
/// `host`, a bystander Aura `bystander_aura` was already on the battlefield
/// attached to `bystander_host`, and P0 holds real Disenchant x2 and Boomerang
/// with mana for all of them.
struct StormHeraldBoard {
    runner: GameRunner,
    aura: engine::types::identifiers::ObjectId,
    bystander_aura: engine::types::identifiers::ObjectId,
    disenchant: [engine::types::identifiers::ObjectId; 2],
    boomerang: engine::types::identifiers::ObjectId,
}

fn storm_herald_board() -> StormHeraldBoard {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::mana::{ManaType, ManaUnit};

    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bystander_host = scenario.add_creature(P1, "Bystander Bears", 2, 2).id();
    let bystander_aura = scenario
        .add_creature(P1, "Bystander Pacifism", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();
    let aura = scenario
        .add_creature_to_graveyard(P0, "Pacifism", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();
    let herald = scenario
        .add_creature_to_hand(P0, "Storm Herald", 3, 2)
        .from_oracle_text(STORM_HERALD_ORACLE)
        .id();
    let disenchant = [
        scenario.add_real_card(P0, "Disenchant", Zone::Hand, db),
        scenario.add_real_card(P0, "Disenchant", Zone::Hand, db),
    ];
    let boomerang = scenario.add_real_card(P0, "Boomerang", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::White,
            ManaType::Colorless,
            ManaType::White,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
        ]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, engine::types::identifiers::ObjectId(0), false, vec![]))
        .collect(),
    );

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), bystander_aura, bystander_host);
    let mut etb_events = Vec::new();
    engine::game::zones::move_to_zone(
        runner.state_mut(),
        herald,
        Zone::Battlefield,
        &mut etb_events,
    );
    process_triggers(runner.state_mut(), &etb_events);
    drain_priority_preferring(&mut runner, &[aura, host]);

    // Reach-guards: the ETB returned the Aura onto the creature I control, and the
    // bystander Aura was never part of that set.
    assert_eq!(runner.state().objects[&aura].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(host))
    );
    assert_has_leave_battlefield_exile_rider(runner.state(), aura);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    StormHeraldBoard {
        runner,
        aura,
        bystander_aura,
        disenchant,
        boomerang,
    }
}

/// CR 614.1a + CR 614.6: the returned Aura is destroyed before the end step, so
/// the replacement exiles it instead of putting it into the graveyard. The
/// bystander Aura (not in the returned set) goes to the graveyard (CR 608.2c:
/// the rider names only the Auras this ETB returned).
#[test]
fn storm_herald_returned_aura_destroyed_before_end_step_is_exiled() {
    let StormHeraldBoard {
        mut runner,
        aura,
        bystander_aura,
        disenchant,
        ..
    } = storm_herald_board();

    runner.cast(disenchant[0]).target_object(aura).resolve();
    assert_eq!(
        runner.state().objects[&aura].zone,
        Zone::Exile,
        "destroyed returned Aura must be exiled instead of going to the graveyard"
    );

    // Multi-authority sibling: the same destruction of an Aura outside the
    // returned set ends in the graveyard. Reach-guard: the cast resolved and the
    // returned Aura above is already in exile.
    runner
        .cast(disenchant[1])
        .target_object(bystander_aura)
        .resolve();
    assert_eq!(
        runner.state().objects[&bystander_aura].zone,
        Zone::Graveyard,
        "an Aura not returned by this ETB is untouched by the rider"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
}

/// CR 614.1a: "would leave the battlefield" (not "would die"): bouncing the
/// returned Aura to hand is replaced by exile as well.
#[test]
fn storm_herald_returned_aura_bounced_before_end_step_is_exiled() {
    let StormHeraldBoard {
        mut runner,
        aura,
        boomerang,
        ..
    } = storm_herald_board();

    runner.cast(boomerang).target_object(aura).resolve();
    assert_eq!(
        runner.state().objects[&aura].zone,
        Zone::Exile,
        "a bounced returned Aura must be exiled instead of returning to hand"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
}

#[test]
fn storm_herald_exiles_returned_auras_at_end_step_via_pipeline() {
    // CR 603.7 + CR 303.4f: return Aura attached to a creature you control, then
    // delayed TrackedSet exile at next end step.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let aura = scenario
        .add_creature_to_graveyard(P0, "Pacifism", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();
    let herald = scenario
        .add_creature_to_hand(P0, "Storm Herald", 3, 2)
        .from_oracle_text(STORM_HERALD_ORACLE)
        .id();

    let mut runner = scenario.build();
    let mut etb_events = Vec::new();
    engine::game::zones::move_to_zone(
        runner.state_mut(),
        herald,
        Zone::Battlefield,
        &mut etb_events,
    );
    process_triggers(runner.state_mut(), &etb_events);
    drain_priority_preferring(&mut runner, &[aura, host]);

    assert_eq!(
        runner.state().objects[&aura].zone,
        Zone::Battlefield,
        "Storm Herald must return the Aura"
    );
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(host)),
        "returned Aura must attach to a creature you control"
    );
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "delayed exile of those Auras must be installed; delayed={:?}",
        runner.state().delayed_triggers
    );
    match &runner.state().delayed_triggers[0].ability.effect {
        Effect::ChangeZone {
            destination: Zone::Exile,
            target: TargetFilter::TrackedSet { id },
            ..
        }
        | Effect::ChangeZoneAll {
            destination: Zone::Exile,
            target: TargetFilter::TrackedSet { id },
            ..
        } => {
            assert_ne!(
                id.0, 0,
                "TrackedSet sentinel must be rebound at CDT creation; id={id:?}"
            );
            assert!(
                runner
                    .state()
                    .tracked_object_sets
                    .get(id)
                    .is_some_and(|set| set.contains(&aura)),
                "rebound TrackedSet must contain the returned Aura; set={:?}",
                runner.state().tracked_object_sets.get(id)
            );
        }
        other => panic!("delayed body must be exile TrackedSet, got {other:?}"),
    }

    // CR 608.2c + CR 614.1a: "If those Auras would leave the battlefield, exile
    // them instead of putting them anywhere else." The rider names the Auras this
    // ETB returned, so it is installed on the returned Aura as soon as the ETB
    // resolves (the reach-guard above proved the Aura is back on the battlefield).
    assert_has_leave_battlefield_exile_rider(runner.state(), aura);

    // CR 603.7: Resolve the installed delayed body through the production
    // effect pipeline (same path end-step firing uses). Turn-gate timing for
    // AtNextPhaseForPlayer is covered by the delayed-trigger suite; here we
    // prove the TrackedSet bind + exile semantics for Storm Herald's rem.
    let delayed = runner.state().delayed_triggers[0].ability.clone();
    runner.state_mut().delayed_triggers.clear();
    let mut events = Vec::new();
    engine::game::effects::resolve_ability_chain(runner.state_mut(), &delayed, &mut events, 0)
        .expect("delayed exile resolves");
    drain_priority_preferring(&mut runner, &[host]);

    assert_eq!(
        runner.state().objects[&aura].zone,
        Zone::Exile,
        "those Auras must be exiled via the delayed TrackedSet body"
    );
}

#[test]
fn smoke_shroud_attaches_to_entering_ninja_among_multiple_hosts() {
    // CR 303.4f + CR 608.2c: with another legal Aura host on the battlefield,
    // the event-subject return must bind ParentTarget to the entering Ninja —
    // no CR 303.4f prompt, and not the distractor creature.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let distractor = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let ninja = scenario
        .add_creature_to_hand(P0, "Ninja of the Deep Hours", 2, 2)
        .with_subtypes(vec!["Human", "Ninja"])
        .id();
    let aura = scenario
        .add_creature(P0, "Smoke Shroud", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(SMOKE_SHROUD_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();

    let mut runner = scenario.build();
    // Prior host so AttachedTo fallback would prefer the distractor if the
    // event referent is not hydrated onto the nested Attach.
    attach_to(runner.state_mut(), aura, distractor);
    let mut gy_events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), aura, Zone::Graveyard, &mut gy_events);
    process_triggers(runner.state_mut(), &gy_events);
    drain_priority(&mut runner);
    assert_eq!(runner.state().objects[&aura].zone, Zone::Graveyard);

    let mut etb_events = Vec::new();
    engine::game::zones::move_to_zone(
        runner.state_mut(),
        ninja,
        Zone::Battlefield,
        &mut etb_events,
    );
    process_triggers(runner.state_mut(), &etb_events);
    drain_priority(&mut runner);

    assert_eq!(
        runner.state().objects[&aura].zone,
        Zone::Battlefield,
        "Smoke Shroud returns from GY on Ninja ETB"
    );
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(ninja)),
        "must attach to the entering Ninja, not the distractor ({distractor:?}); \
         attached_to={:?}",
        runner.state().objects[&aura].attached_to
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ReturnAsAuraTarget { .. }
        ),
        "must not open CR 303.4f Aura host choice among multiple legal hosts"
    );
}

#[test]
fn necrotic_plague_attaches_to_chosen_creature_not_dying_host() {
    // CR 608.2c + CR 303.4f: Necrotic Plague nests Attach→ParentTarget under a
    // TargetOnly→ChangeZone chain. Drive the printed dies trigger through
    // process_triggers → TriggerTargetSelection → resolution with distinct dying
    // and chosen creatures — no stamp_host / hand-built ResolvedAbility.
    let parsed = parse_oracle_text(
        NECROTIC_PLAGUE_ORACLE,
        "Necrotic Plague",
        &[],
        &["Enchantment".to_string()],
        &["Aura".to_string()],
    );
    let dies = parsed
        .triggers
        .iter()
        .find(|t| {
            matches!(
                t.execute.as_ref().map(|e| e.effect.as_ref()),
                Some(Effect::TargetOnly { .. })
            )
        })
        .expect("dies trigger");
    let execute = dies.execute.as_ref().expect("execute");
    assert!(
        execute.forward_result
            || execute
                .sub_ability
                .as_ref()
                .is_some_and(|s| s.forward_result),
        "Necrotic Plague return must forward_result into Attach; execute={:?}",
        execute.effect
    );
    fn change_zone_has_forward_result(def: &engine::types::ability::AbilityDefinition) -> bool {
        let here = matches!(
            def.effect.as_ref(),
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                ..
            }
        ) && def.forward_result;
        here || def
            .sub_ability
            .as_deref()
            .is_some_and(change_zone_has_forward_result)
            || def
                .else_ability
                .as_deref()
                .is_some_and(change_zone_has_forward_result)
    }
    assert!(
        change_zone_has_forward_result(execute),
        "TargetOnly→ChangeZone[+Attach] must stamp forward_result on ChangeZone; execute={:?}",
        execute.effect
    );
    fn find_attach_parent(def: &engine::types::ability::AbilityDefinition) -> bool {
        matches!(
            def.effect.as_ref(),
            Effect::Attach {
                target: TargetFilter::ParentTarget,
                ..
            }
        ) || def.sub_ability.as_deref().is_some_and(find_attach_parent)
            || def.else_ability.as_deref().is_some_and(find_attach_parent)
    }
    assert!(
        find_attach_parent(execute),
        "Necrotic Plague must nest Attach→ParentTarget; execute={:?}",
        execute.effect
    );
    assert!(
        dies.trigger_zones.contains(&Zone::Battlefield),
        "AttachedTo dies trigger must fire from the battlefield (Gift-shaped), not only GY; \
         trigger_zones={:?}",
        dies.trigger_zones
    );

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let dying = scenario.add_creature(P0, "Dying Host", 2, 2).id();
    let chosen = scenario.add_creature(P1, "Chosen Host", 2, 2).id();
    let other_opp = scenario.add_creature(P1, "Other Opp Creature", 2, 2).id();
    let plague = scenario
        .add_creature(P0, "Necrotic Plague", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(NECROTIC_PLAGUE_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), plague, dying);

    // Mirror Gift: collect dies triggers while the Aura is still on the battlefield
    // (CR 603.6d LKI); SBAs during drain move it to the GY before resolution.
    let mut death_events = Vec::new();
    engine::game::zones::move_to_zone(
        runner.state_mut(),
        dying,
        Zone::Graveyard,
        &mut death_events,
    );
    process_triggers(runner.state_mut(), &death_events);
    assert!(
        !runner.state().stack.is_empty()
            || matches!(
                runner.state().waiting_for,
                WaitingFor::TriggerTargetSelection { .. } | WaitingFor::OrderTriggers { .. }
            ),
        "Necrotic dies trigger must be pending after enchanted creature dies; \
         stack={} waiting={:?}",
        runner.state().stack.len(),
        runner.state().waiting_for
    );
    // CR 704.5m + CR 704.3: Aura with illegal/dead host goes to GY before the
    // pending trigger resolves. The printed return is "from its owner's
    // graveyard", so ChangeZone's origin guard needs the Aura in GY first.
    engine::game::sba::check_state_based_actions(runner.state_mut(), &mut death_events);
    assert_eq!(
        runner.state().objects[&plague].zone,
        Zone::Graveyard,
        "SBA must put Necrotic Plague into GY before its return resolves"
    );
    drain_priority_preferring(&mut runner, &[chosen]);

    assert_eq!(
        runner.state().objects[&plague].zone,
        Zone::Battlefield,
        "Necrotic Plague returns from GY"
    );
    assert_eq!(
        runner.state().objects[&plague].attached_to,
        Some(AttachTarget::Object(chosen)),
        "must attach to the chosen opponent creature ({chosen:?}), not the dying host \
         ({dying:?}) or distractor ({other_opp:?}); attached_to={:?}",
        runner.state().objects[&plague].attached_to
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ReturnAsAuraTarget { .. }
        ),
        "must not open CR 303.4f Aura host choice when ParentTarget is the chosen creature"
    );
}

/// Oracle text verbatim from `client/public/card-data.json`.
const SWORD_OF_THE_MEEK_ORACLE: &str = "Equipped creature gets +1/+2.\n\
Equip {2}\n\
Whenever a 1/1 creature you control enters, you may return this card from your \
graveyard to the battlefield, then attach it to that creature.";

const AURIOK_SURVIVORS_ORACLE: &str = "When this creature enters, you may return \
target Equipment card from your graveyard to the battlefield. If you do, you may \
attach it to this creature.";

/// CR 400.7j + CR 301.5: "return this card from your graveyard to the
/// battlefield, then attach it to that creature" must equip the entering 1/1.
/// The bare-"it" attachment names the card the same effect just returned
/// (CR 400.7j), not the trigger-event referent; before the parser rebind both
/// operands collapsed onto the entering creature and CR 301.5c's self-attach
/// guard silently swallowed the whole attach.
///
/// Hostile fixture: the Sword has a *prior host* and there is a *second 1/1*
/// already on the battlefield, so an `AttachedTo` LKI fallback or a battlefield
/// scan binds the wrong permanent and fails.
#[test]
fn sword_of_the_meek_attaches_to_entering_one_one_not_the_prior_host() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let prior_host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let distractor = scenario.add_creature(P0, "Memnite", 1, 1).id();
    let one_one = scenario.add_creature_to_hand(P0, "Ornithopter", 1, 1).id();
    let sword = scenario
        .add_creature(P0, "Sword of the Meek", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(SWORD_OF_THE_MEEK_ORACLE)
        .id();

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), sword, prior_host);

    let mut gy_events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), sword, Zone::Graveyard, &mut gy_events);
    process_triggers(runner.state_mut(), &gy_events);
    drain_priority(&mut runner);
    assert_eq!(runner.state().objects[&sword].zone, Zone::Graveyard);

    let mut etb_events = Vec::new();
    engine::game::zones::move_to_zone(
        runner.state_mut(),
        one_one,
        Zone::Battlefield,
        &mut etb_events,
    );
    process_triggers(runner.state_mut(), &etb_events);
    let consumed_effect_zone_choice = drain_priority(&mut runner);

    // Positive reach-guard: the return ran, so execution reached the Attach.
    assert_eq!(
        runner.state().objects[&sword].zone,
        Zone::Battlefield,
        "Sword of the Meek returns from the graveyard on the 1/1's ETB"
    );
    assert_eq!(
        runner.state().objects[&sword].attached_to,
        Some(AttachTarget::Object(one_one)),
        "must equip the entering 1/1 ({one_one:?}), not the prior host \
         ({prior_host:?}) or the distractor 1/1 ({distractor:?}); attached_to={:?}",
        runner.state().objects[&sword].attached_to
    );
    assert!(
        runner.state().objects[&one_one]
            .attachments
            .contains(&sword),
        "the entering 1/1 must list the Sword as attached"
    );
    assert!(
        !consumed_effect_zone_choice,
        "a SelfRef attachment must not consume a resolution-time attachment choice"
    );
}

/// CR 301.5e + CR 608.2c: "return …, **then** attach it" performs the return
/// unconditionally — only the attach can fail. This is the observable that
/// distinguishes it from the Aura "return … **attached to** that creature"
/// family, whose CR 303.4i/CR 704.5m denial keeps the card in the graveyard
/// (`gift_of_immortality_stays_in_graveyard_when_host_gone`, above). The rebind
/// routes the Sword through the same `enter_attached_to` delivery slot those
/// Auras use, so this guard pins that the slot stays a delivery mechanism for an
/// Equipment rather than becoming an entry gate.
///
/// Not revert-failing (reverted, the Sword also enters unattached) — Claim 1a
/// above carries that burden. The prior host is retained so the `AttachedTo`
/// fallback would bind it if the primary referent ever stopped resolving.
#[test]
fn sword_of_the_meek_returns_unattached_when_the_entering_creature_leaves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let prior_host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let one_one = scenario.add_creature_to_hand(P0, "Ornithopter", 1, 1).id();
    let sword = scenario
        .add_creature(P0, "Sword of the Meek", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(SWORD_OF_THE_MEEK_ORACLE)
        .id();

    let mut runner = scenario.build();
    attach_to(runner.state_mut(), sword, prior_host);

    let mut gy_events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), sword, Zone::Graveyard, &mut gy_events);
    process_triggers(runner.state_mut(), &gy_events);
    drain_priority(&mut runner);

    let mut etb_events = Vec::new();
    engine::game::zones::move_to_zone(
        runner.state_mut(),
        one_one,
        Zone::Battlefield,
        &mut etb_events,
    );
    process_triggers(runner.state_mut(), &etb_events);
    // Reach-guard: the trigger is actually pending before the host is removed,
    // otherwise "the Sword entered" below could pass without the trigger firing.
    assert!(
        !runner.state().stack.is_empty()
            || matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. } | WaitingFor::OrderTriggers { .. }
            ),
        "the return trigger must be pending; stack={} waiting={:?}",
        runner.state().stack.len(),
        runner.state().waiting_for
    );

    let mut death_events = Vec::new();
    engine::game::zones::move_to_zone(
        runner.state_mut(),
        one_one,
        Zone::Graveyard,
        &mut death_events,
    );
    process_triggers(runner.state_mut(), &death_events);
    assert_eq!(runner.state().objects[&one_one].zone, Zone::Graveyard);
    drain_priority(&mut runner);

    assert_eq!(
        runner.state().objects[&sword].zone,
        Zone::Battlefield,
        "CR 608.2c: the return is not gated on the attach — unlike an Aura's \
         CR 303.4i return, the Equipment enters even with no legal host"
    );
    assert_eq!(
        runner.state().objects[&sword].attached_to,
        None,
        "CR 301.5e: with an undefined host the Equipment enters unattached — \
         not re-bound to the stale prior host ({prior_host:?})"
    );
}

/// Bonesplitter `{1}` Artifact — Equipment — verbatim MTGJSON Oracle text.
const BONESPLITTER_ORACLE: &str = "Equipped creature gets +2/+0.\nEquip {1}";

/// Murder `{1}{B}{B}` Instant — verbatim MTGJSON Oracle text.
const MURDER_ORACLE: &str = "Destroy target creature.";

/// How an Auriok Survivors row answers its enters trigger.
#[derive(Clone, Copy)]
enum SurvivorsCase {
    /// Accept the return and the attach.
    AcceptBoth,
    /// Accept the return, decline the attach.
    DeclineAttach,
    /// P1 casts Murder at Survivors in response to its enters trigger; every
    /// "you may" prompt offered is accepted.
    MurderedInResponse,
}

/// What a [`cast_auriok_survivors`] run observed.
struct SurvivorsRun {
    runner: GameRunner,
    survivors: ObjectId,
    equipment: ObjectId,
    murder: Option<ObjectId>,
    optional_prompts: usize,
    trigger_on_stack_when_murder_cast: bool,
}

/// CR 601.2 + CR 603.3: cast Auriok Survivors (`{5}{W}`, six Plains) from P0's
/// hand with Bonesplitter in P0's graveyard, and drive its enters trigger to an
/// empty stack with public actions only. P0 targets Bonesplitter and answers
/// the "you may" prompts per `case`; P1 passes, or casts Murder at Survivors
/// once the stack holds exactly the enters trigger. Any other prompt panics.
fn cast_auriok_survivors(case: SurvivorsCase) -> SurvivorsRun {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let equipment = scenario
        .add_artifact_to_graveyard(P0, "Bonesplitter")
        .from_oracle_text(BONESPLITTER_ORACLE)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id();
    let survivors = scenario
        .add_creature_to_hand(P0, "Auriok Survivors", 4, 6)
        .from_oracle_text(AURIOK_SURVIVORS_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            generic: 5,
            shards: vec![ManaCostShard::White],
        })
        .id();
    let murder = match case {
        SurvivorsCase::MurderedInResponse => {
            for _ in 0..3 {
                scenario.add_basic_land(P1, ManaColor::Black);
            }
            Some(
                scenario
                    .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER_ORACLE)
                    .with_mana_cost(ManaCost::Cost {
                        generic: 1,
                        shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                    })
                    .id(),
            )
        }
        SurvivorsCase::AcceptBoth | SurvivorsCase::DeclineAttach => None,
    };
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&survivors].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: survivors,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts Auriok Survivors");

    let mut optional_prompts = 0;
    let mut murder_cast = false;
    let mut trigger_on_stack_when_murder_cast = false;
    for _ in 0..64 {
        let state = runner.state();
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. }
                if state.stack.is_empty() && state.objects[&survivors].zone != Zone::Stack =>
            {
                return SurvivorsRun {
                    runner,
                    survivors,
                    equipment,
                    murder,
                    optional_prompts,
                    trigger_on_stack_when_murder_cast,
                };
            }
            WaitingFor::Priority { player } if *player == P0 => GameAction::PassPriority,
            WaitingFor::Priority { player } if *player == P1 => match murder {
                Some(murder) if !murder_cast => {
                    let top = state.stack.last().expect("nonempty stack");
                    if state.stack.len() == 1
                        && top.source_id == survivors
                        && matches!(top.kind, StackEntryKind::TriggeredAbility { .. })
                    {
                        murder_cast = true;
                        trigger_on_stack_when_murder_cast = true;
                        GameAction::CastSpell {
                            object_id: murder,
                            card_id: state.objects[&murder].card_id,
                            targets: vec![],
                            payment_mode: CastPaymentMode::Auto,
                        }
                    } else {
                        GameAction::PassPriority
                    }
                }
                Some(_) | None => GameAction::PassPriority,
            },
            WaitingFor::TriggerTargetSelection { player, .. }
            | WaitingFor::TargetSelection { player, .. }
                if *player == P0 =>
            {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(equipment)),
                }
            }
            WaitingFor::TargetSelection { player, .. } if *player == P1 => {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(survivors)),
                }
            }
            WaitingFor::OptionalEffectChoice { player, .. } if *player == P0 => {
                optional_prompts += 1;
                let accept = match case {
                    SurvivorsCase::AcceptBoth | SurvivorsCase::MurderedInResponse => true,
                    SurvivorsCase::DeclineAttach => optional_prompts == 1,
                };
                GameAction::DecideOptionalEffect { accept }
            }
            other => panic!("unexpected prompt while casting Auriok Survivors: {other:?}"),
        };
        let label = format!("{action:?}");
        runner
            .act(action)
            .unwrap_or_else(|err| panic!("{label} refused: {err:?}"));
    }
    panic!(
        "the enters trigger did not finish; waiting_for = {:?}",
        runner.state().waiting_for
    );
}

/// The final boundary of every Survivors row: P0's priority, empty stack.
fn assert_settled_at_p0_priority(runner: &GameRunner) {
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().stack.is_empty());
}

/// CR 400.7j + CR 201.5 + CR 301.5c: "you may return target Equipment card from
/// your graveyard to the battlefield. If you do, you may attach it to this
/// creature." — "it" is the returned Equipment, which CR 400.7j lets the effect
/// find, and "this creature" is Auriok Survivors itself. Accepting both
/// optional instructions equips Survivors. Before the fix the host collapsed
/// onto the returned card, so the attach was a self-attachment no-op and the
/// Equipment entered unattached.
#[test]
fn auriok_survivors_attaches_returned_equipment_to_itself() {
    let run = cast_auriok_survivors(SurvivorsCase::AcceptBoth);
    let (runner, survivors, equipment) = (&run.runner, run.survivors, run.equipment);
    assert_settled_at_p0_priority(runner);
    assert_eq!(
        run.optional_prompts, 2,
        "the return and the attach are each optional"
    );
    assert_eq!(runner.state().objects[&survivors].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&equipment].zone,
        Zone::Battlefield,
        "the targeted Equipment returns from the graveyard"
    );
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(AttachTarget::Object(survivors)),
        "\"attach it to this creature\" equips Auriok Survivors"
    );
    assert!(runner.state().objects[&survivors]
        .attachments
        .contains(&equipment));
}

/// Ruling: "If Auriok Survivors is no longer on the battlefield when its
/// "enters" ability resolves, the Equipment will return to the battlefield and
/// remain unattached." P1 Murders Survivors in response to its enters trigger.
/// CR 400.7: Survivors in the graveyard is a new object, so "this creature"
/// names nothing on the battlefield and CR 701.3b leaves the Equipment unmoved.
#[test]
fn auriok_survivors_murdered_in_response_returns_equipment_unattached() {
    let run = cast_auriok_survivors(SurvivorsCase::MurderedInResponse);
    let (runner, survivors, equipment) = (&run.runner, run.survivors, run.equipment);
    assert_settled_at_p0_priority(runner);
    assert!(
        run.trigger_on_stack_when_murder_cast,
        "P1 cast Murder in response to the enters trigger"
    );
    // Two optional prompts: "you may return" and "you may attach it to this
    // creature". The attach prompt is still offered after Survivors died, although
    // CR 608.2d forbids choosing an impossible option: the engine's optional-
    // feasibility authority has no Attach arm yet (pre-existing, disclosed in the
    // PR). Accepting it moves nothing (CR 701.3b), which the asserts below pin.
    assert_eq!(
        run.optional_prompts, 2,
        "the return prompt and the (impossible) attach prompt for the departed Survivors"
    );
    assert_eq!(runner.state().objects[&survivors].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&run.murder.expect("Murder")].zone,
        Zone::Graveyard
    );
    assert_eq!(
        runner.state().objects[&equipment].zone,
        Zone::Battlefield,
        "the Equipment still returns"
    );
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        None,
        "with Survivors gone, the returned Equipment stays unattached"
    );
    assert!(runner.state().objects[&survivors].attachments.is_empty());
}

/// CR 608.2c + CR 608.2d: "If you do, you may attach it" — accepting the return
/// but declining the second "you may" leaves the returned Equipment unattached.
#[test]
fn auriok_survivors_declined_attach_returns_equipment_unattached() {
    let run = cast_auriok_survivors(SurvivorsCase::DeclineAttach);
    let (runner, survivors, equipment) = (&run.runner, run.survivors, run.equipment);
    assert_settled_at_p0_priority(runner);
    assert_eq!(
        run.optional_prompts, 2,
        "the return and the attach are each optional"
    );
    assert_eq!(runner.state().objects[&equipment].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        None,
        "the declined attach leaves the Equipment unattached"
    );
    assert!(runner.state().objects[&survivors].attachments.is_empty());
}

/// CR 400.7 + CR 400.7f: Gift of Immortality's dies trigger can find the
/// graveyard card the Aura became, but not what that card becomes next. Exiled
/// from the graveyard in response, it is a new object, and the end-step return
/// must not bring it back from exile.
#[test]
fn gift_of_immortality_exiled_from_graveyard_before_its_trigger_resolves_stays_exiled() {
    const MURDER: &str = "Destroy target creature.";
    const GRAVE_EXILE: &str = "Exile target card from a graveyard.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let gift = scenario
        .add_creature(P0, "Gift of Immortality", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text(GIFT_ORACLE)
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )))
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let grave_exile = scenario
        .add_spell_to_hand_from_oracle(P0, "Grave Exile", true, GRAVE_EXILE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), gift, host);

    {
        let mut commit = runner.cast(murder).target_object(host).commit();
        commit.act(GameAction::PassPriority).expect("pass");
        commit.act(GameAction::PassPriority).expect("pass");
    }
    assert_eq!(
        runner.state().objects[&gift].zone,
        Zone::Graveyard,
        "reach: SBA moved the Aura"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: Gift's dies trigger waits on the stack"
    );
    {
        let mut commit = runner.cast(grave_exile).target_object(gift).commit();
        commit.act(GameAction::PassPriority).expect("pass");
        commit.act(GameAction::PassPriority).expect("pass");
    }
    assert_eq!(runner.state().objects[&gift].zone, Zone::Exile);
    drain_priority(&mut runner);
    assert_eq!(
        runner.state().objects[&host].zone,
        Zone::Battlefield,
        "the dies trigger returned the host"
    );
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "the delayed return was created"
    );

    runner.advance_to_end_step();
    advance_through_delayed_end(&mut runner);

    assert!(
        runner.state().delayed_triggers.is_empty(),
        "the delayed return fired"
    );
    assert_eq!(
        runner.state().objects[&gift].zone,
        Zone::Exile,
        "the exiled card is a new object; the return does not find it"
    );
}
