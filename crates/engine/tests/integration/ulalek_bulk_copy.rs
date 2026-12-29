use engine::game::combat::AttackTarget;
use engine::game::derived_views::ClientGameStateRef;
use engine::game::game_object::{AttachTarget, ObjectIncarnationRefExt};
use engine::game::quantity::resolve_quantity;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_viewer, HIDDEN_CARD_NAME};
use engine::game::zones::{move_to_zone, remove_from_zone};
use engine::types::ability::{
    AbilityCondition, AbilityCost, AbilityDefinition, AbilityKind, ControllerRef,
    CopyRetargetPermission, Effect, EffectOutcomeSignal, FilterProp, KeywordAction, QuantityExpr,
    QuantityRef, SubAbilityLink, TargetFilter, TargetRef, TriggerDefinition, TypeFilter,
    TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, MemberOrderPurpose, PersistedGameState, PersistedRestoreError, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

const INFILTRATOR: &str = "Devoid (This card has no color.)\nFlash\nFlying\n{1}{C}: Target opponent exiles the top card of their library. If it's a land card, you may return this creature to its owner's hand. ({C} represents colorless mana.)";
const DISPLAY: &str = "This spell can't be copied.\nCopy any number of target instant and/or sorcery spells. You may choose new targets for the copies.";

fn stack_count(filter: TargetFilter) -> QuantityExpr {
    QuantityExpr::Ref {
        qty: QuantityRef::ObjectCount { filter },
    }
}

fn mass_copy(filter: TargetFilter, retarget: CopyRetargetPermission) -> AbilityDefinition {
    let mut ability = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::CopySpell {
            target: TargetFilter::ParentTarget,
            retarget,
            copier: None,
            additional_modifications: vec![],
            starting_loyalty_from_casualty_sacrifice: false,
        },
    )
    .condition(AbilityCondition::EffectOutcome {
        signal: EffectOutcomeSignal::OptionalEffectPerformed,
    });
    ability.repeat_for = Some(stack_count(filter));
    ability
}

fn ulalek(
    scenario: &mut GameScenario,
    retarget: CopyRetargetPermission,
    tail: Option<AbilityDefinition>,
) -> ObjectId {
    let mut abilities = mass_copy(
        TargetFilter::StackAbility {
            controller: Some(ControllerRef::You),
            tag: None,
            kind: None,
        },
        retarget.clone(),
    );
    abilities.sub_link = SubAbilityLink::SequentialSibling;
    if let Some(tail) = tail {
        abilities = abilities.sub_ability(tail);
    }
    let spells = mass_copy(
        TargetFilter::And {
            filters: vec![
                TargetFilter::StackSpell,
                TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
            ],
        },
        retarget,
    )
    .sub_ability(abilities);
    let payment = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::PayCost {
            cost: AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Colorless; 2],
                    generic: 0,
                },
            },
            scale: None,
            payer: TargetFilter::Controller,
        },
    )
    .optional()
    .sub_ability(spells);
    scenario
        .add_creature(P0, "Ulalek, Fused Atrocity", 2, 5)
        .with_subtypes(vec!["Eldrazi"])
        .with_trigger_definition(
            TriggerDefinition::new(TriggerMode::SpellCast)
                .valid_card(TargetFilter::Typed(TypedFilter::new(TypeFilter::Subtype(
                    "Eldrazi".into(),
                ))))
                .valid_target(TargetFilter::Controller)
                .trigger_zones(vec![Zone::Battlefield])
                .optional()
                .execute(payment),
        )
        .id()
}

fn infiltrator(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "Dimensional Infiltrator", 2, 1, INFILTRATOR)
        .with_subtypes(vec!["Eldrazi"])
        .flash()
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        })
        .id()
}

fn mana(mana: ManaType, count: usize) -> impl Iterator<Item = ManaUnit> {
    (0..count).map(move |_| ManaUnit::new(mana, ObjectId(0), false, vec![]))
}

fn act(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    runner.act(action).expect("legal action").events
}

fn top(runner: &GameRunner) -> ObjectId {
    runner.state().stack.last().expect("stack entry").id
}

fn activate(runner: &mut GameRunner, source_id: ObjectId) -> ObjectId {
    act(
        runner,
        GameAction::ActivateAbility {
            source_id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    top(runner)
}

fn pay_for_batch(runner: &mut GameRunner) -> Vec<GameEvent> {
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    act(runner, GameAction::DecideOptionalEffect { accept: true })
}

fn choose_copy(
    runner: &mut GameRunner,
    expected: &[ObjectId],
    selected: ObjectId,
) -> Vec<GameEvent> {
    let WaitingFor::MemberOrderChoice {
        player: P0,
        purpose: MemberOrderPurpose::SpellCopies,
        choices,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected copy order, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(choices, expected);
    act(
        runner,
        GameAction::SelectCards {
            cards: vec![selected],
        },
    )
}

fn copy_events(events: &[GameEvent]) -> Vec<(ObjectId, ObjectId)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::SpellCopied {
                object_id,
                original_id,
                ..
            } => Some((*object_id, *original_id)),
            _ => None,
        })
        .collect()
}

fn assert_departed_order_projection(
    runner: &GameRunner,
    members: &[ObjectId],
    departing: ObjectId,
) {
    let mut retarget = GameRunner::from_state(runner.state().clone());
    let description = "Snapshot spell description";
    retarget
        .state_mut()
        .stack
        .iter_mut()
        .find(|entry| entry.id == departing)
        .unwrap()
        .ability_mut()
        .unwrap()
        .description = Some(description.to_owned());
    choose_copy(&mut retarget, members, departing);
    assert!(matches!(
        retarget.state().waiting_for,
        WaitingFor::CopyRetarget { player: P0, .. }
    ));
    let id = departing.0.to_string();
    for destination in [Zone::Graveyard, Zone::Library] {
        let mut branch = GameRunner::from_state(retarget.state().clone());
        let state = branch.state_mut();
        move_to_zone(state, departing, destination, &mut Vec::new());
        if destination == Zone::Graveyard {
            remove_from_zone(state, departing, destination, P0);
            state.objects.remove(&departing);
            // The repeat frame's exact snapshot must suffice on its own.
            state.departed_stack_spells.remove(&departing);
        }
        act(&mut branch, GameAction::KeepAllCopyTargets);
        let state = branch.state();
        let WaitingFor::MemberOrderChoice {
            player: P0,
            purpose: MemberOrderPurpose::SpellCopies,
            choices,
            ..
        } = &state.waiting_for
        else {
            panic!("expected another copy order prompt");
        };
        assert!(
            choices.contains(&departing),
            "remaining copy is still offered"
        );
        let filtered = filter_state_for_viewer(state, P0);
        let wire = serde_json::to_value(ClientGameStateRef::wrap_filtered(
            state,
            &filtered,
            Some(P0),
        ))
        .unwrap();
        assert!(wire["derived"]["stack_entry_details"][&id].is_null());
        let row = &wire["derived"]["departed_copy_order_details"][&id];
        assert_eq!(row["kind_label"], "Spell");
        if destination == Zone::Graveyard {
            assert!(!filtered.objects.contains_key(&departing));
            assert_eq!(row["source_name"], "Lightning Bolt");
            assert_eq!(row["ability_description"], description);
        } else {
            assert_eq!(row["source_name"], HIDDEN_CARD_NAME);
            assert!(row["ability_description"].is_null());
        }
        let choices = choices.clone();
        choose_copy(&mut branch, &choices, departing);
        assert!(matches!(
            branch.state().waiting_for,
            WaitingFor::CopyRetarget { player: P0, .. }
        ));
    }
}

fn ulalek_from_oracle(scenario: &mut GameScenario) -> ObjectId {
    const ORACLE: &str = "Devoid (This card has no color.)\nWhenever you cast an Eldrazi spell, you may pay {C}{C}. If you do, copy all spells you control, then copy all other activated and triggered abilities you control. You may choose new targets for the copies. (Mana abilities can't be copied.)";
    scenario
        .add_creature_from_oracle(P0, "Ulalek, Fused Atrocity", 2, 5, ORACLE)
        .with_subtypes(vec!["Eldrazi"])
        .as_legendary()
        .id()
}

#[test]
fn ulalek_bulk_copy_from_oracle_pays_and_copies_spells_before_abilities() {
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ulalek = ulalek_from_oracle(&mut scenario);
    let first_bell = scenario
        .add_artifact_from_oracle(P0, "Ghoulcaller's Bell", "{T}: Each player mills a card.")
        .id();
    let second_bell = scenario
        .add_artifact_from_oracle(P0, "Ghoulcaller's Bell", "{T}: Each player mills a card.")
        .id();
    let boots = scenario.add_real_card(P0, "Swiftfoot Boots", Zone::Battlefield, db);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let other_bear = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let eldrazi = infiltrator(&mut scenario);
    scenario.with_mana_pool(
        P0,
        mana(ManaType::Blue, 1)
            .chain(mana(ManaType::Colorless, 4))
            .chain(mana(ManaType::Red, 1))
            .collect(),
    );

    let mut runner = scenario.build();
    let equip = GameAction::Equip {
        equipment_id: boots,
        target_id: bear,
    };
    act(&mut runner, equip.clone());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::EquipTarget { player: P0, .. }
    ));
    act(&mut runner, equip);
    let original_equip = top(&runner);
    let first = activate(&mut runner, first_bell);
    let second = activate(&mut runner, second_bell);
    runner.cast(bolt).target_player(P1).commit();
    runner.cast(eldrazi).commit();
    let firing = runner.state().stack.last().unwrap();
    assert_eq!(firing.source_id, ulalek);
    assert!(firing.ability().unwrap().targets.is_empty());

    let colorless_before = runner.state().players[0]
        .mana_pool
        .count_color(ManaType::Colorless);
    pay_for_batch(&mut runner);
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        colorless_before - 2
    );
    choose_copy(&mut runner, &[bolt, eldrazi], bolt);
    let bolt_copy = retarget_copy(&mut runner, TargetRef::Player(P1), TargetRef::Player(P0));
    choose_copy(
        &mut runner,
        &[original_equip, first, second],
        original_equip,
    );
    retarget_copy(
        &mut runner,
        TargetRef::Object(bear),
        TargetRef::Object(other_bear),
    );
    choose_copy(&mut runner, &[first, second], second);

    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 10);
    assert_eq!(
        stack
            .iter()
            .take(6)
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        [original_equip, first, second, bolt, eldrazi, bolt_copy],
    );
    assert_eq!(stack[3].ability().unwrap().targets, [TargetRef::Player(P1)]);
    assert_eq!(stack[5].ability().unwrap().targets, [TargetRef::Player(P0)]);
    assert!(matches!(stack[6].kind, StackEntryKind::Spell { .. }));
    for (index, target) in [(0, bear), (7, other_bear)] {
        assert!(matches!(
            &stack[index].kind,
            StackEntryKind::KeywordAction { action: KeywordAction::Equip { target_creature, .. } }
                if target_creature.object_id == target
        ));
    }
    for (entry, source) in stack.iter().skip(8).zip([second_bell, first_bell]) {
        assert!(matches!(
            entry.kind,
            StackEntryKind::ActivatedAbility { source_id, .. } if source_id == source
        ));
        assert_ne!(entry.id, first);
        assert_ne!(entry.id, second);
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn retarget_copy(runner: &mut GameRunner, current: TargetRef, replacement: TargetRef) -> ObjectId {
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected new-target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    let copy_id = *copy_id;
    let [slot] = target_slots.as_slice() else {
        panic!("expected one target slot");
    };
    assert_eq!(slot.current, Some(current));
    assert!(slot.legal_alternatives.contains(&replacement));
    act(
        runner,
        GameAction::ChooseTarget {
            target: Some(replacement),
        },
    );
    copy_id
}

#[test]
fn ulalek_bulk_copy_publishes_spells_then_abilities_with_deferred_observers() {
    for (staff, retarget) in [
        (false, CopyRetargetPermission::KeepOriginalTargets),
        (true, CopyRetargetPermission::MayChooseNewTargets),
    ] {
        let db = crate::support::shared_card_db().expect("integration card fixture");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let ulalek = ulalek(&mut scenario, retarget.clone(), None);
        let archmage = scenario.add_real_card(P0, "Archmage Emeritus", Zone::Battlefield, db);
        let own_bell = scenario.add_real_card(P0, "Ghoulcaller's Bell", Zone::Battlefield, db);
        let opposing_bell = scenario.add_real_card(P1, "Ghoulcaller's Bell", Zone::Battlefield, db);
        if staff {
            scenario.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
        }
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let twincast = scenario.add_real_card(P0, "Twincast", Zone::Hand, db);
        let opposing_shock = scenario.add_real_card(P1, "Shock", Zone::Hand, db);
        let display = scenario
            .add_spell_to_hand_from_oracle(P0, "Display of Power", true, DISPLAY)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red; 2],
                generic: 1,
            })
            .id();
        let first_eldrazi = infiltrator(&mut scenario);
        let second_eldrazi = infiltrator(&mut scenario);
        let sol_ring = scenario
            .add_artifact_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.")
            .id();
        scenario.with_mana_pool(
            P0,
            mana(ManaType::Blue, 4)
                .chain(mana(ManaType::Red, 3))
                .chain(mana(ManaType::Colorless, 8))
                .collect(),
        );
        scenario.with_mana_pool(P1, mana(ManaType::Red, 1).collect());
        for _ in 0..8 {
            scenario.add_card_to_library_top(P0, "Island");
        }

        let mut runner = scenario.build();
        runner.cast(bolt).target_player(P1).commit();
        assert_eq!(runner.state().stack.last().unwrap().source_id, archmage);
        runner.resolve_top();
        runner.cast(twincast).target_object(bolt).commit();
        assert_eq!(runner.state().stack.last().unwrap().source_id, archmage);
        runner.resolve_top();
        runner.resolve_top();
        let copies_per_spell = if staff { 2 } else { 1 };
        for _ in 0..copies_per_spell {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::CopyRetarget { player: P0, .. }
            ));
            act(&mut runner, GameAction::KeepAllCopyTargets);
        }
        if let WaitingFor::OrderTriggers {
            player: P0,
            triggers,
        } = &runner.state().waiting_for
        {
            assert_eq!(triggers.len(), copies_per_spell);
            act(
                &mut runner,
                GameAction::OrderTriggers {
                    order: (0..copies_per_spell).collect(),
                },
            );
        }
        for _ in 0..copies_per_spell {
            assert_eq!(runner.state().stack.last().unwrap().source_id, archmage);
            runner.resolve_top();
        }
        let existing_copies: Vec<_> = runner.state().stack.iter().skip(1).map(|e| e.id).collect();
        assert_eq!(existing_copies.len(), copies_per_spell);

        let own_ability = activate(&mut runner, own_bell);
        act(&mut runner, GameAction::PassPriority);
        runner.cast(opposing_shock).target_player(P0).commit();
        let opposing_ability = activate(&mut runner, opposing_bell);
        act(&mut runner, GameAction::PassPriority);

        let card_id = runner.state().objects[&display].card_id;
        act(
            &mut runner,
            GameAction::CastSpell {
                object_id: display,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            },
        );
        act(&mut runner, GameAction::SelectTargets { targets: vec![] });
        assert_eq!(runner.state().stack.last().unwrap().source_id, archmage);
        runner.resolve_top();

        runner.cast(first_eldrazi).commit();
        let older_firing = top(&runner);
        assert_eq!(runner.state().stack.last().unwrap().source_id, ulalek);
        let StackEntryKind::TriggeredAbility { trigger_event, .. } =
            &runner.state().stack.last().unwrap().kind
        else {
            panic!("expected Ulalek's first trigger");
        };
        let older_trigger_event = trigger_event.clone();
        runner.cast(second_eldrazi).commit();
        let resolving_firing = top(&runner);
        assert_ne!(older_firing, resolving_firing);
        assert_eq!(runner.state().stack.last().unwrap().source_id, ulalek);

        // CR 605.3b: Sol Ring adds mana without adding a stack entry.
        let original_stack_len = runner.state().stack.len();
        let before_mana = runner.state().players[0].mana_pool.total();
        assert_eq!(activate(&mut runner, sol_ring), resolving_firing);
        assert_eq!(runner.state().players[0].mana_pool.total(), before_mana + 2);
        assert_eq!(runner.state().stack.len(), original_stack_len);

        let original_stack: Vec<_> = runner.state().stack.iter().map(|e| e.id).collect();
        let mut declining = GameRunner::from_state(runner.state().clone());
        declining.resolve_top();
        assert!(matches!(
            declining.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        let declined = act(
            &mut declining,
            GameAction::DecideOptionalEffect { accept: false },
        );
        assert!(copy_events(&declined).is_empty());
        assert_eq!(
            declining
                .state()
                .stack
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            original_stack[..original_stack_len - 1]
        );
        assert!(matches!(
            declining.state().waiting_for,
            WaitingFor::Priority { .. }
        ));

        let mut spell_members = vec![bolt];
        spell_members.extend(existing_copies);
        spell_members.extend([first_eldrazi, second_eldrazi]);
        let mut expected_spell_order = Vec::new();
        let available_mana = runner.state().players[0].mana_pool.total();
        let mut events = pay_for_batch(&mut runner);
        assert_eq!(
            runner.state().players[0].mana_pool.total(),
            available_mana - 2
        );
        assert_eq!(
            runner.state().resolving_stack_entry.as_ref().map(|e| e.id),
            Some(resolving_firing)
        );
        if staff {
            assert_departed_order_projection(&runner, &spell_members, bolt);
        }

        let mut changed = None;
        while spell_members.len() > 1 {
            let selected = *spell_members.last().unwrap();
            for _ in 0..copies_per_spell {
                events.extend(choose_copy(&mut runner, &spell_members, selected));
                expected_spell_order.push(selected);
                if retarget == CopyRetargetPermission::MayChooseNewTargets
                    && matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. })
                {
                    let action = if changed.is_none() {
                        let WaitingFor::CopyRetarget { copy_id, .. } = runner.state().waiting_for
                        else {
                            unreachable!()
                        };
                        changed = Some(copy_id);
                        GameAction::ChooseTarget {
                            target: Some(TargetRef::Player(P0)),
                        }
                    } else {
                        GameAction::KeepAllCopyTargets
                    };
                    events.extend(act(&mut runner, action));
                }
            }
            spell_members.pop();
        }
        expected_spell_order.extend(std::iter::repeat_n(bolt, copies_per_spell));
        if staff {
            for _ in 0..copies_per_spell {
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::CopyRetarget { player: P0, .. }
                ));
                events.extend(act(&mut runner, GameAction::KeepAllCopyTargets));
            }
            assert!(changed.is_some());
        }

        // CR 608.2c + CR 603.3: spells are live before the ability choice,
        // but all newly fired copy observers are still deferred.
        let copies = copy_events(&events);
        assert_eq!(
            copies.iter().map(|&(_, source)| source).collect::<Vec<_>>(),
            expected_spell_order
        );
        let published_spell_ids: Vec<_> = copies.iter().map(|&(copy, _)| copy).collect();
        let expected_prefix = original_stack[..original_stack_len - 1]
            .iter()
            .copied()
            .chain(published_spell_ids)
            .collect::<Vec<_>>();
        assert_eq!(
            runner
                .state()
                .stack
                .iter()
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            expected_prefix
        );
        if let Some(changed) = changed {
            let copy = runner
                .state()
                .stack
                .iter()
                .find(|e| e.id == changed)
                .unwrap();
            assert_eq!(copy.ability().unwrap().targets, [TargetRef::Player(P0)]);
        }
        let observer_count = copies
            .iter()
            .filter(|(_, original)| ![first_eldrazi, second_eldrazi].contains(original))
            .count();
        assert_eq!(runner.state().deferred_triggers.len(), observer_count);

        // CR 405.3 + CR 707.10: choose the older firing first, placing the
        // activated ability above it. Neither the opponent nor this firing is offered.
        let firing_outcomes = |batch: &[GameEvent]| {
            batch
                .iter()
                .filter_map(|event| match event {
                    GameEvent::StackResolved { object_id, outcome }
                        if *object_id == resolving_firing =>
                    {
                        Some(*outcome)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(
            firing_outcomes(&events).is_empty(),
            "the ability-copy order is still outstanding"
        );
        let ability_events = choose_copy(&mut runner, &[own_ability, older_firing], older_firing);
        let mut outcomes = firing_outcomes(&ability_events);
        assert!(copy_events(&ability_events).is_empty());
        let stack = &runner.state().stack;
        let ability_copies: Vec<_> = stack.iter().skip(expected_prefix.len()).take(2).collect();
        assert_eq!(ability_copies.len(), 2);
        assert!(matches!(
            ability_copies[0].kind,
            StackEntryKind::TriggeredAbility { source_id, ref trigger_event, .. }
                if source_id == ulalek && *trigger_event == older_trigger_event
        ));
        assert!(matches!(
            ability_copies[1].kind,
            StackEntryKind::ActivatedAbility { source_id, .. } if source_id == own_bell
        ));
        assert!(stack.iter().any(|entry| entry.id == opposing_ability));
        if let WaitingFor::OrderTriggers {
            player: P0,
            triggers,
        } = &runner.state().waiting_for
        {
            assert_eq!(triggers.len(), observer_count);
            assert!(triggers.iter().all(|trigger| trigger.source_id == archmage));
            let ordered = act(
                &mut runner,
                GameAction::OrderTriggers {
                    order: (0..observer_count).rev().collect(),
                },
            );
            outcomes.extend(firing_outcomes(&ordered));
        }
        assert_eq!(
            runner.state().stack.len(),
            expected_prefix.len() + 2 + observer_count
        );
        assert!(runner
            .state()
            .stack
            .iter()
            .skip(expected_prefix.len() + 2)
            .all(|entry| entry.source_id == archmage));
        assert_eq!(
            runner
                .state()
                .stack
                .iter()
                .filter(|entry| entry.source_id == archmage)
                .count(),
            observer_count
        );
        assert!(runner.state().deferred_triggers.is_empty());
        assert_eq!(
            outcomes,
            [engine::types::events::StackResolutionOutcome::Resolved]
        );
        assert!(runner.state().resolving_stack_entry.is_none());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        let next_pass = act(&mut runner, GameAction::PassPriority);
        assert!(
            firing_outcomes(&next_pass).is_empty(),
            "the next priority pass cannot resolve Ulalek a second time"
        );
    }
}

#[test]
fn ulalek_bulk_copy_retargets_equip_after_checked_restore() {
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ulalek = ulalek(
        &mut scenario,
        CopyRetargetPermission::MayChooseNewTargets,
        None,
    );
    let equipment = scenario.add_real_card(P0, "Swiftfoot Boots", Zone::Battlefield, db);
    let lithoform = scenario.add_real_card(P0, "Lithoform Engine", Zone::Battlefield, db);
    let original_creature = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let other_creature = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let opponent_creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let eldrazi = infiltrator(&mut scenario);
    scenario.with_mana_pool(
        P0,
        mana(ManaType::Blue, 1)
            .chain(mana(ManaType::Colorless, 4))
            .collect(),
    );

    let mut runner = scenario.build();
    assert!(runner.state().stack.is_empty());
    let equip = GameAction::Equip {
        equipment_id: equipment,
        target_id: original_creature,
    };
    act(&mut runner, equip.clone());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::EquipTarget { player: P0, .. }
    ));
    act(&mut runner, equip);
    let original_equip = top(&runner);
    let equip_pins = |runner: &GameRunner, id| {
        let entry = runner
            .state()
            .stack
            .iter()
            .find(|entry| entry.id == id)
            .unwrap();
        let StackEntryKind::KeywordAction {
            action:
                KeywordAction::Equip {
                    equipment,
                    target_creature,
                },
        } = &entry.kind
        else {
            panic!("expected a keyword Equip entry, got {:?}", entry.kind);
        };
        (*equipment, *target_creature)
    };
    let (equipment_pin, original_pin) = equip_pins(&runner, original_equip);
    assert_eq!(original_pin.object_id, original_creature);
    assert!(original_pin.is_current(runner.state()));

    // CR 400.7: the returned creature has the same storage id but is a
    // different object from the one Equip targeted.
    let mut zone_events = Vec::new();
    for zone in [Zone::Exile, Zone::Battlefield] {
        move_to_zone(
            runner.state_mut(),
            original_creature,
            zone,
            &mut zone_events,
        );
    }
    let returned_pin =
        ObjectIncarnationRef::from_object(&runner.state().objects[&original_creature]);
    assert_ne!(returned_pin, original_pin);

    // CR 707.10c: a single-copy effect uses the same walk with a live copy.
    let mut live = GameRunner::from_state(runner.state().clone());
    act(
        &mut live,
        GameAction::ActivateAbility {
            source_id: lithoform,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if matches!(live.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        act(
            &mut live,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(original_equip)),
            },
        );
    }
    let copy_activation = live.state().stack.last().unwrap();
    assert_eq!(copy_activation.source_id, lithoform);
    assert_eq!(
        copy_activation.ability().unwrap().targets,
        [TargetRef::Object(original_equip)]
    );
    live.resolve_top();
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id,
        ..
    } = live.state().waiting_for
    else {
        panic!("expected the live Equip copy's retarget prompt");
    };
    assert_eq!(top(&live), copy_id);
    act(
        &mut live,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(original_creature)),
        },
    );
    assert!(matches!(
        live.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(equip_pins(&live, copy_id), (equipment_pin, returned_pin));
    assert_eq!(
        equip_pins(&live, original_equip),
        (equipment_pin, original_pin)
    );

    runner.cast(eldrazi).commit();
    assert_eq!(runner.state().stack.last().unwrap().source_id, ulalek);
    pay_for_batch(&mut runner);
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id,
        target_slots,
        can_keep_rest: true,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected the staged Equip copy's retarget prompt");
    };
    let copy_id = *copy_id;
    let [slot] = target_slots.as_slice() else {
        panic!("Equip has one target");
    };
    // CR 702.6a + CR 707.10c: keeping the illegal original is allowed, and
    // choosing the returned creature is a new election. Opposing creatures
    // are ineligible.
    assert!(slot.can_keep);
    assert_eq!(slot.current, Some(TargetRef::Object(original_creature)));
    assert!(slot
        .legal_alternatives
        .contains(&TargetRef::Object(original_creature)));
    assert!(slot
        .legal_alternatives
        .contains(&TargetRef::Object(other_creature)));
    assert!(!slot
        .legal_alternatives
        .contains(&TargetRef::Object(opponent_creature)));
    assert!(!runner.state().stack.iter().any(|entry| entry.id == copy_id));

    let wire = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored = serde_json::from_value::<PersistedGameState>(wire)
        .unwrap()
        .into_game_state()
        .expect("staged Equip retarget restores through the checked walk");
    assert_eq!(restored.waiting_for, runner.state().waiting_for);

    let mut restored_runner = GameRunner::from_state(restored.clone());
    assert!(restored_runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(opponent_creature)),
        })
        .is_err());
    assert_eq!(restored_runner.state().waiting_for, restored.waiting_for);
    assert_eq!(
        equip_pins(&restored_runner, original_equip),
        (equipment_pin, original_pin)
    );

    let other_pin = ObjectIncarnationRef::from_object(&restored.objects[&other_creature]);
    for (answer, expected_pin) in [
        (GameAction::KeepAllCopyTargets, original_pin),
        (
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(original_creature)),
            },
            returned_pin,
        ),
        (
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(other_creature)),
            },
            other_pin,
        ),
    ] {
        let mut branch = GameRunner::from_state(restored.clone());
        act(&mut branch, answer);
        assert!(matches!(
            branch.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(top(&branch), copy_id);
        assert_eq!(equip_pins(&branch, copy_id), (equipment_pin, expected_pin));
        assert_eq!(
            equip_pins(&branch, original_equip),
            (equipment_pin, original_pin)
        );

        branch.resolve_top();
        assert_eq!(
            branch.state().objects[&equipment].attached_to,
            (expected_pin != original_pin).then_some(AttachTarget::Object(expected_pin.object_id))
        );
        assert_eq!(
            equip_pins(&branch, original_equip),
            (equipment_pin, original_pin)
        );
    }
}

#[test]
fn ulalek_bulk_copy_restore_rejects_each_legacy_staged_equip_pin() {
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    ulalek(
        &mut scenario,
        CopyRetargetPermission::MayChooseNewTargets,
        None,
    );
    let equipment = scenario.add_real_card(P0, "Swiftfoot Boots", Zone::Battlefield, db);
    let target = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    scenario.add_creature(P0, "Runeclaw Bear", 2, 2);
    let eldrazi = infiltrator(&mut scenario);
    scenario.with_mana_pool(
        P0,
        mana(ManaType::Blue, 1)
            .chain(mana(ManaType::Colorless, 4))
            .collect(),
    );
    let mut runner = scenario.build();
    let equip = GameAction::Equip {
        equipment_id: equipment,
        target_id: target,
    };
    act(&mut runner, equip.clone());
    act(&mut runner, equip);
    runner.cast(eldrazi).commit();
    pay_for_batch(&mut runner);
    let WaitingFor::CopyRetarget { copy_id, .. } = runner.state().waiting_for else {
        panic!("expected the staged Equip copy's retarget prompt");
    };
    assert!(!runner.state().stack.iter().any(|entry| entry.id == copy_id));

    let saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let decode = |wire| {
        serde_json::from_value::<PersistedGameState>(wire)
            .unwrap()
            .into_game_state()
    };
    assert!(decode(saved.clone()).is_ok());

    let errors = [("equipment", equipment), ("target_creature", target)].map(|(pin, object)| {
        let mut legacy = saved.clone();
        let staged = legacy["state"]["resolution_frames"]["frames"]
            .as_array_mut()
            .expect("serialized resolution frames")
            .iter_mut()
            .filter_map(|frame| frame["data"]["staged_copies"].as_array_mut())
            .flatten()
            .find(|copy| copy["entry"]["id"] == serde_json::json!(copy_id))
            .expect("serialized staged Equip copy");
        let action = &mut staged["entry"]["kind"]["data"]["action"];
        assert_eq!(action["type"], "Equip");
        assert!(action["data"][pin].is_object());
        // A legacy bare ID decodes to the legacy incarnation.
        action["data"][pin] = serde_json::json!(object);
        (pin, decode(legacy).err())
    });
    let unsupported = Some(PersistedRestoreError::UnsupportedStackObject(
        "RESTORE_INCOMPATIBLE_KEYWORD_SOURCE: pending Equip is missing the Equipment or target creature incarnation",
    ));
    assert_eq!(
        errors,
        [
            ("equipment", unsupported.clone()),
            ("target_creature", unsupported),
        ]
    );
}

#[test]
fn ulalek_bulk_copy_paid_empty_populations_continue_without_a_prompt() {
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tail = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
    );
    let ulalek = ulalek(
        &mut scenario,
        CopyRetargetPermission::MayChooseNewTargets,
        Some(tail),
    );
    let eldrazi = infiltrator(&mut scenario);
    let counterspell = scenario.add_real_card(P1, "Counterspell", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        mana(ManaType::Blue, 1)
            .chain(mana(ManaType::Colorless, 3))
            .collect(),
    );
    scenario.with_mana_pool(P1, mana(ManaType::Blue, 2).collect());

    let mut runner = scenario.build();
    runner.cast(eldrazi).commit();
    let firing = top(&runner);
    assert_eq!(runner.state().stack.last().unwrap().source_id, ulalek);
    act(&mut runner, GameAction::PassPriority);
    runner.cast(counterspell).target_object(eldrazi).commit();
    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(top(&runner), firing);

    let before = runner.state().players[0].life;
    let events = pay_for_batch(&mut runner);
    assert!(copy_events(&events).is_empty());
    assert_eq!(runner.state().players[0].life, before + 1);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn ulalek_bulk_copy_defers_the_observer_when_the_spell_batch_publishes_inline() {
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ulalek = ulalek(
        &mut scenario,
        CopyRetargetPermission::MayChooseNewTargets,
        None,
    );
    let archmage = scenario.add_real_card(P0, "Archmage Emeritus", Zone::Battlefield, db);
    let first_bell = scenario.add_real_card(P0, "Ghoulcaller's Bell", Zone::Battlefield, db);
    let second_bell = scenario.add_real_card(P0, "Ghoulcaller's Bell", Zone::Battlefield, db);
    let opt = scenario.add_real_card(P0, "Opt", Zone::Hand, db);
    let eldrazi = infiltrator(&mut scenario);
    let counterspell = scenario.add_real_card(P1, "Counterspell", Zone::Hand, db);
    scenario.add_card_to_library_top(P0, "Island");
    scenario.with_mana_pool(
        P0,
        mana(ManaType::Blue, 2)
            .chain(mana(ManaType::Colorless, 3))
            .collect(),
    );
    scenario.with_mana_pool(P1, mana(ManaType::Blue, 2).collect());

    let mut runner = scenario.build();
    let first_ability = activate(&mut runner, first_bell);
    let second_ability = activate(&mut runner, second_bell);
    runner.cast(opt).commit();
    assert_eq!(runner.state().stack.last().unwrap().source_id, archmage);
    runner.resolve_top();
    runner.cast(eldrazi).commit();
    assert_eq!(runner.state().stack.last().unwrap().source_id, ulalek);
    let firing = top(&runner);
    act(&mut runner, GameAction::PassPriority);
    runner.cast(counterspell).target_object(eldrazi).commit();
    runner.resolve_top();
    assert_eq!(top(&runner), firing);

    // CR 608.2c + CR 603.3: the only spell has no targets, so accepting
    // payment publishes its copy before opening the first order prompt.
    let events = pay_for_batch(&mut runner);
    let copies = copy_events(&events);
    let [(opt_copy, original)] = copies.as_slice() else {
        panic!("expected one spell copy, got {copies:?}");
    };
    assert_eq!(*original, opt);
    assert_eq!(top(&runner), *opt_copy);
    assert_eq!(runner.state().deferred_triggers.len(), 1);

    choose_copy(
        &mut runner,
        &[first_ability, second_ability],
        second_ability,
    );
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .skip(3)
            .map(|e| e.source_id)
            .collect::<Vec<_>>(),
        [*opt_copy, second_bell, first_bell, archmage]
    );
    assert!(runner.state().deferred_triggers.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn stack_exclusive_object_count_keeps_mixed_populations_on_the_object_path() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..2 {
        scenario.add_creature(P0, "Grizzly Bears", 2, 2);
    }
    for _ in 0..3 {
        scenario.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2);
    }
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let spell = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 1).collect());
    let source = scenario
        .add_artifact_from_oracle(P0, "Ghoulcaller's Bell", "{T}: Each player mills a card.")
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).target_player(P1).commit();
    let activation = activate(&mut runner, source);
    let state = runner.state();
    assert_ne!(spell, activation);
    assert!(!state.objects.contains_key(&activation));
    let pending = TargetFilter::Typed(
        TypedFilter::default().properties(vec![FilterProp::InZone { zone: Zone::Stack }]),
    );
    let mixed = TargetFilter::Or {
        filters: vec![
            TargetFilter::StackSpell,
            TargetFilter::Typed(TypedFilter::creature()),
        ],
    };
    let two_zones =
        TargetFilter::Typed(
            TypedFilter::default().properties(vec![FilterProp::InAnyZone {
                zones: vec![Zone::Stack, Zone::Graveyard],
            }]),
        );
    let negated = TargetFilter::Not {
        filter: Box::new(TargetFilter::StackSpell),
    };
    // The legacy mixed disjunction's unzoned branches scan the battlefield.
    // The explicit two-zone population includes the spell and the graveyard cards.
    for (filter, expected) in [(pending, 2), (mixed, 2), (two_zones, 4), (negated, 3)] {
        assert_eq!(
            resolve_quantity(state, &stack_count(filter.clone()), P0, source),
            expected,
            "{filter:?}",
        );
    }
}

#[test]
fn ulalek_bulk_copy_uses_the_controller_after_each_chimera_exchange() {
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ulalek = ulalek_from_oracle(&mut scenario);
    let chimera = scenario.add_real_card(P0, "Perplexing Chimera", Zone::Battlefield, db);
    let opt = scenario.add_real_card(P1, "Opt", Zone::Hand, db);
    let consider = scenario.add_real_card(P0, "Consider", Zone::Hand, db);
    let eldrazi = infiltrator(&mut scenario);
    scenario.with_mana_pool(
        P0,
        mana(ManaType::Blue, 2)
            .chain(mana(ManaType::Colorless, 3))
            .collect(),
    );
    scenario.with_mana_pool(P1, mana(ManaType::Blue, 1).collect());

    let mut runner = scenario.build();
    act(&mut runner, GameAction::PassPriority);
    for (spell, controller) in [(opt, P0), (consider, P1)] {
        runner.cast(spell).commit();
        assert_eq!(runner.state().stack.last().unwrap().source_id, chimera);
        runner.resolve_top();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == controller
        ));
        act(
            &mut runner,
            GameAction::DecideOptionalEffect { accept: true },
        );
        assert_eq!(runner.state().objects[&spell].controller, controller);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, source_id, .. }
                if player == controller && source_id == chimera
        ));
        act(
            &mut runner,
            GameAction::DecideOptionalEffect { accept: false },
        );
        assert_eq!(top(&runner), spell);
    }

    assert_eq!(runner.state().objects[&chimera].controller, P0);
    runner.cast(eldrazi).commit();
    assert_eq!(runner.state().stack.last().unwrap().source_id, ulalek);
    pay_for_batch(&mut runner);
    let events = choose_copy(&mut runner, &[opt, eldrazi], opt);
    assert_eq!(
        copy_events(&events)
            .iter()
            .map(|&(_, original)| original)
            .collect::<Vec<_>>(),
        [opt, eldrazi]
    );
    assert!(runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.id == consider));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn ulalek_bulk_copy_preserves_the_skaab_event_batch_through_staged_restore() {
    const P2: PlayerId = PlayerId(2);
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 11723);
    scenario.at_phase(Phase::PreCombatMain);
    let ulalek = ulalek_from_oracle(&mut scenario);
    let skaab = scenario.add_real_card(P0, "Hordewing Skaab", Zone::Battlefield, db);
    let crawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Battlefield, db);
    let first_bell = scenario.add_real_card(P0, "Ghoulcaller's Bell", Zone::Battlefield, db);
    let second_bell = scenario.add_real_card(P0, "Ghoulcaller's Bell", Zone::Battlefield, db);
    let lithoform = scenario.add_real_card(P0, "Lithoform Engine", Zone::Battlefield, db);
    let eldrazi = infiltrator(&mut scenario);
    scenario.add_creature_to_hand(P0, "Grizzly Bears", 2, 2);
    for _ in 0..10 {
        scenario.add_card_to_library_top(P0, "Island");
    }

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (skaab, AttackTarget::Player(P1)),
            (crawler, AttackTarget::Player(P2)),
        ])
        .unwrap();
    for _ in 0..12 {
        if runner
            .state()
            .stack
            .last()
            .is_some_and(|entry| entry.source_id == skaab)
        {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).unwrap();
            }
            WaitingFor::Priority { .. } => {
                act(&mut runner, GameAction::PassPriority);
            }
            WaitingFor::OrderTriggers { ref triggers, .. } => {
                let order = (0..triggers.len()).collect();
                act(&mut runner, GameAction::OrderTriggers { order });
            }
            ref waiting => panic!("unexpected combat prompt {waiting:?}"),
        }
    }
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == skaab)
            .count(),
        1,
        "simultaneous damage to both opponents creates one Skaab trigger"
    );
    let original = top(&runner);
    assert_eq!(runner.state().stack.last().unwrap().source_id, skaab);
    assert_eq!(
        runner.state().stack_trigger_event_batches[&original].len(),
        2
    );
    // Fund the flash spell and Ulalek payment in the combat-damage priority window.
    for unit in mana(ManaType::Blue, 1).chain(mana(ManaType::Colorless, 3)) {
        let _ = runner.state_mut().add_mana_to_pool(P0, unit);
    }
    let mut single = GameRunner::from_state(runner.state().clone());
    let first = activate(&mut runner, first_bell);
    let second = activate(&mut runner, second_bell);
    runner.cast(eldrazi).commit();
    assert_eq!(runner.state().stack.last().unwrap().source_id, ulalek);
    pay_for_batch(&mut runner);
    choose_copy(&mut runner, &[original, first, second], original);
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == skaab)
            .count(),
        1
    );

    let wire = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored = serde_json::from_value::<PersistedGameState>(wire)
        .unwrap()
        .into_game_state()
        .expect("restore the batch with the Skaab copy staged");
    assert_eq!(restored.waiting_for, runner.state().waiting_for);
    for mut branch in [GameRunner::from_state(restored), runner] {
        choose_copy(&mut branch, &[first, second], second);
        for _ in 0..2 {
            branch.resolve_top();
        }
        let copy = top(&branch);
        assert_ne!(copy, original);
        assert_eq!(branch.state().stack.last().unwrap().source_id, skaab);
        resolve_skaab_trigger(&mut branch);
        for _ in 0..4 {
            branch.resolve_top();
        }
        assert_eq!(top(&branch), original);
        resolve_skaab_trigger(&mut branch);
        assert!(branch.state().stack.is_empty());
    }

    activate(&mut single, lithoform);
    if matches!(
        single.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ) {
        act(
            &mut single,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(original)),
            },
        );
    }
    let activation = single.state().stack.last().unwrap();
    assert_eq!(activation.source_id, lithoform);
    assert_eq!(
        activation.ability().unwrap().targets,
        [TargetRef::Object(original)]
    );
    for _ in 0..3 {
        act(&mut single, GameAction::PassPriority);
    }
    assert_ne!(top(&single), original);
    assert_eq!(single.state().stack.last().unwrap().source_id, skaab);
    resolve_skaab_trigger(&mut single);
    assert_eq!(top(&single), original);
    resolve_skaab_trigger(&mut single);
    assert!(single.state().stack.is_empty());
}

fn resolve_skaab_trigger(runner: &mut GameRunner) {
    let library_before = runner.state().players[0].library.len();
    let hand_before = runner.state().players[0].hand.len();
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    act(runner, GameAction::DecideOptionalEffect { accept: true });
    assert_eq!(runner.state().players[0].library.len(), library_before - 2);
    let WaitingFor::DiscardChoice {
        player: P0,
        count: 2,
        cards,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected to discard two, got {:?}",
            runner.state().waiting_for
        );
    };
    let cards = cards.iter().copied().take(2).collect();
    act(runner, GameAction::SelectCards { cards });
    assert_eq!(runner.state().players[0].hand.len(), hand_before);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
