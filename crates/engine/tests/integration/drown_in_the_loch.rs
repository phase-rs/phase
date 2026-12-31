use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const ORACLE: &str = "Choose one —\n• Counter target spell with mana value less than or equal to the number of cards in its controller's graveyard.\n• Destroy target creature with mana value less than or equal to the number of cards in its controller's graveyard.";

fn scenario(graveyard: &[&str]) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_graveyard(P0, &["A", "B", "C", "D", "E"]);
    scenario.with_graveyard(P1, graveyard);
    let drown = scenario
        .add_spell_to_hand_from_oracle(P0, "Drown in the Loch", true, ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Black],
            generic: 0,
        })
        .id();
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Black);
    (scenario, drown)
}

fn p1_main(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    runner
}

fn pass_to_p0(runner: &mut GameRunner) {
    if matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ) {
        runner.act(GameAction::PassPriority).expect("pass to P0");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

fn begin_drown(runner: &mut GameRunner, drown: ObjectId, mode: usize) -> Vec<TargetRef> {
    let card_id = runner.state().objects[&drown].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: drown,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Drown");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ModeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::SelectModes {
            indices: vec![mode],
        })
        .expect("choose mode");
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Drown's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    target_slots[0].legal_targets.clone()
}

fn choose_target(runner: &mut GameRunner, drown: ObjectId, target: ObjectId) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("choose target");
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner.act(GameAction::PassPriority).expect("pay for Drown");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().stack.last().unwrap().source_id, drown);
}

fn zone(runner: &GameRunner, card: ObjectId) -> Zone {
    runner.state().objects[&card].zone
}

#[test]
fn counter_mode_uses_target_spells_controllers_graveyard() {
    let (mut scenario, drown) = scenario(&["A", "B"]);
    let large = scenario
        .add_spell_to_hand(P1, "Large", true)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let small = scenario
        .add_spell_to_hand(P1, "Small", true)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    for _ in 0..5 {
        scenario.add_basic_land(P1, ManaColor::Green);
    }
    let decoy = scenario.add_spell_to_hand(P1, "MV 0", true).id();
    let mut runner = p1_main(scenario);
    runner.cast(decoy).commit();
    runner.cast(large).commit();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(small).commit();
    pass_to_p0(&mut runner);
    let targets = begin_drown(&mut runner, drown, 0);
    assert!(targets.contains(&TargetRef::Object(small)));
    assert!(!targets.contains(&TargetRef::Object(large)));
    choose_target(&mut runner, drown, small);
    runner.resolve_top();
    assert_eq!(zone(&runner, small), Zone::Graveyard);
    assert_eq!(zone(&runner, drown), Zone::Graveyard);
    assert_eq!(zone(&runner, large), Zone::Stack);
    assert_eq!(runner.state().stack.len(), 2);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn flashback_does_not_count_drown_in_its_own_graveyard() {
    let db = crate::support::shared_card_db().expect("card fixture");
    for other_card in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let drown = scenario
            .add_spell_to_graveyard(P0, "Drown in the Loch", true)
            .from_oracle_text(ORACLE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue, ManaCostShard::Black],
                generic: 0,
            })
            .id();
        if other_card {
            scenario.add_land_to_graveyard(P0, "Swamp");
        }
        let snapcaster = scenario.add_real_card(P0, "Snapcaster Mage", Zone::Hand, db);
        let ornithopter = scenario.add_real_card(P0, "Ornithopter", Zone::Hand, db);
        let ritual = scenario.add_real_card(P0, "Dark Ritual", Zone::Hand, db);
        let pact = scenario.add_real_card(P0, "Pact of Negation", Zone::Hand, db);
        for _ in 0..3 {
            scenario.add_basic_land(P0, ManaColor::Blue);
            scenario.add_basic_land(P0, ManaColor::Black);
        }
        let mut runner = scenario.build();
        runner.cast(snapcaster).target_object(drown).resolve();
        assert_eq!(zone(&runner, snapcaster), Zone::Battlefield);
        assert_eq!(zone(&runner, drown), Zone::Graveyard);
        assert!(runner.state().stack.is_empty());

        // Two zero-mana-value spells keep target selection interactive at cap
        // zero, where the engine would automatically choose a sole legal target.
        runner.cast(ornithopter).commit();
        runner.cast(ritual).commit();
        runner.cast(pact).target_object(ritual).commit();
        pass_to_p0(&mut runner);
        assert_eq!(
            runner.state().graveyard_of(P0).len(),
            1 + usize::from(other_card)
        );
        assert_eq!(zone(&runner, ritual), Zone::Stack);
        let targets = begin_drown(&mut runner, drown, 0);
        assert!(targets.contains(&TargetRef::Object(pact)));
        assert!(targets.contains(&TargetRef::Object(ornithopter)));
        assert_eq!(
            targets.contains(&TargetRef::Object(ritual)),
            other_card,
            "Dark Ritual is legal only if a card other than Drown remains in the graveyard"
        );

        if !other_card {
            assert!(
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(ritual)),
                    })
                    .is_err(),
                "the reducer also rejects Dark Ritual at cap zero"
            );
        }
        let chosen = if other_card { ritual } else { pact };
        choose_target(&mut runner, drown, chosen);
        runner.resolve_top();
        assert_eq!(zone(&runner, drown), Zone::Exile);
        assert_eq!(zone(&runner, chosen), Zone::Graveyard);
    }
}

#[test]
fn flashback_offer_requires_a_legal_drown_mode_after_announcement() {
    let db = crate::support::shared_card_db().expect("card fixture");
    for other_card in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let drown = scenario.add_real_card(P0, "Drown in the Loch", Zone::Graveyard, db);
        if other_card {
            scenario.add_land_to_graveyard(P0, "Swamp");
        }
        let snapcaster = scenario.add_real_card(P0, "Snapcaster Mage", Zone::Hand, db);
        let ritual = scenario.add_real_card(P0, "Dark Ritual", Zone::Hand, db);
        for _ in 0..3 {
            scenario.add_basic_land(P0, ManaColor::Blue);
            scenario.add_basic_land(P0, ManaColor::Black);
        }
        let mut runner = scenario.build();
        runner.cast(snapcaster).target_object(drown).resolve();
        assert_eq!(zone(&runner, snapcaster), Zone::Battlefield);
        assert!(runner.state().stack.is_empty());
        runner.cast(ritual).commit();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(zone(&runner, ritual), Zone::Stack);
        assert_eq!(
            runner.state().graveyard_of(P0).len(),
            1 + usize::from(other_card)
        );

        let offer = engine::ai_support::legal_actions(runner.state())
            .into_iter()
            .find(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == drown));
        // CR 601.2a + CR 700.2a: Drown leaves the graveyard before its modes
        // are chosen. Snapcaster costs two, and Ritual costs one.
        assert_eq!(offer.is_some(), other_card, "Drown's flashback offer");
        if let Some(offer) = offer {
            runner.act(offer).expect("announce the offered flashback");
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ModeChoice { player: P0, .. }
            ));
            runner
                .act(GameAction::SelectModes { indices: vec![0] })
                .expect("choose the counter mode targeting Dark Ritual");
            assert_eq!(runner.state().stack.last().unwrap().source_id, drown);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            runner.resolve_top();
            assert_eq!(zone(&runner, drown), Zone::Exile);
            assert_eq!(zone(&runner, ritual), Zone::Graveyard);
            assert!(runner.state().stack.is_empty());
        }
    }
}

#[test]
fn destroy_mode_uses_a_stolen_creatures_controller() {
    let (mut scenario, drown) = scenario(&["A", "B"]);
    let stolen = scenario
        .add_creature(P0, "Stolen", 2, 2)
        .controlled_by(P1)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let legal = scenario
        .add_creature(P1, "Legal", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let decoy = scenario
        .add_creature(P0, "MV 5", 2, 2)
        .with_mana_cost(ManaCost::generic(5))
        .id();
    let mut runner = scenario.build();
    assert_eq!(runner.state().objects[&stolen].owner, P0);
    assert_eq!(runner.state().objects[&stolen].controller, P1);
    let targets = begin_drown(&mut runner, drown, 1);
    assert!(!targets.contains(&TargetRef::Object(stolen)));
    assert!(targets.contains(&TargetRef::Object(legal)));
    assert!(targets.contains(&TargetRef::Object(decoy)));
    choose_target(&mut runner, drown, legal);
    runner.resolve_top();
    assert_eq!(zone(&runner, legal), Zone::Graveyard);
    assert_eq!(zone(&runner, stolen), Zone::Battlefield);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn counter_mode_rechecks_after_graveyard_exile() {
    let (mut scenario, drown) = scenario(&["A", "B"]);
    let grave_card = scenario.add_land_to_graveyard(P1, "Purge target").id();
    let spell = scenario
        .add_spell_to_hand(P1, "MV 3", true)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let db = crate::support::shared_card_db().expect("card fixture");
    let purge = scenario.add_real_card(P0, "Coffin Purge", Zone::Hand, db);
    scenario.add_basic_land(P0, ManaColor::Black);
    for _ in 0..3 {
        scenario.add_basic_land(P1, ManaColor::Green);
    }
    let decoy = scenario.add_spell_to_hand(P1, "MV 0", true).id();
    let mut runner = p1_main(scenario);
    runner.cast(decoy).commit();
    runner.cast(spell).commit();
    pass_to_p0(&mut runner);
    let targets = begin_drown(&mut runner, drown, 0);
    assert!(targets.contains(&TargetRef::Object(spell)));
    choose_target(&mut runner, drown, spell);
    runner.cast(purge).target_object(grave_card).commit();
    runner.resolve_top();
    assert_eq!(zone(&runner, grave_card), Zone::Exile);
    assert_eq!(runner.state().stack.len(), 3);
    runner.resolve_top();
    assert_eq!(zone(&runner, drown), Zone::Graveyard);
    assert_eq!(zone(&runner, spell), Zone::Stack);
    assert_eq!(runner.state().stack.len(), 2);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn counter_mode_uses_announced_x_on_the_stack() {
    let (mut scenario, drown) = scenario(&["A", "B"]);
    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::X, ManaCostShard::Green],
        generic: 0,
    };
    let large = scenario
        .add_spell_to_hand(P1, "Large X", true)
        .with_mana_cost(cost.clone())
        .id();
    let small = scenario
        .add_spell_to_hand(P1, "Small X", true)
        .with_mana_cost(cost)
        .id();
    for _ in 0..5 {
        scenario.add_basic_land(P1, ManaColor::Green);
    }
    let decoy = scenario.add_spell_to_hand(P1, "MV 0", true).id();
    let mut runner = p1_main(scenario);
    runner.cast(decoy).commit();
    runner.cast(large).x(2).commit();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(small).x(1).commit();
    pass_to_p0(&mut runner);
    let targets = begin_drown(&mut runner, drown, 0);
    assert!(!targets.contains(&TargetRef::Object(large)));
    assert!(targets.contains(&TargetRef::Object(small)));
    choose_target(&mut runner, drown, small);
    runner.resolve_top();
    assert_eq!(zone(&runner, small), Zone::Graveyard);
    assert_eq!(zone(&runner, large), Zone::Stack);
    assert_eq!(runner.state().stack.len(), 2);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn destroy_mode_values_x_at_zero_on_the_battlefield() {
    let (mut scenario, drown) = scenario(&[]);
    let creature = scenario
        .add_creature_to_hand_from_oracle(
            P1,
            "Endless One",
            0,
            0,
            "This creature enters with X +1/+1 counters on it.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X],
            generic: 0,
        })
        .id();
    for _ in 0..3 {
        scenario.add_basic_land(P1, ManaColor::Green);
    }
    let control = scenario
        .add_creature(P1, "MV 1", 2, 2)
        .with_mana_cost(ManaCost::generic(1))
        .id();
    let decoy = scenario
        .add_creature(P0, "MV 5", 2, 2)
        .with_mana_cost(ManaCost::generic(5))
        .id();
    let mut runner = p1_main(scenario);
    let enter = runner.cast(creature).x(3).resolve();
    enter.assert_zone(&[creature], Zone::Battlefield);
    enter.assert_power_toughness(creature, 3, 3);
    assert!(enter.state().stack.is_empty());
    pass_to_p0(&mut runner);
    let targets = begin_drown(&mut runner, drown, 1);
    assert!(targets.contains(&TargetRef::Object(creature)));
    assert!(targets.contains(&TargetRef::Object(decoy)));
    assert!(!targets.contains(&TargetRef::Object(control)));
    choose_target(&mut runner, drown, creature);
    runner.resolve_top();
    assert_eq!(zone(&runner, creature), Zone::Graveyard);
    assert_eq!(zone(&runner, control), Zone::Battlefield);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

// Synthetic spell: isolates the candidate-relative cap of the second target
// from the selected first target's controller in a nested card count. Drown in
// the Loch's destroy mode is the closest printed cap.
#[test]
fn target_slot_and_nested_population_use_their_own_threshold_referents() {
    use engine::types::ability::{
        AbilityDefinition, AbilityKind, Comparator, ControllerRef, CountScope, Effect, FilterProp,
        PlayerScope, QuantityExpr, QuantityRef, SubAbilityLink, TargetFilter, TypedFilter, ZoneRef,
    };
    use engine::types::counter::CounterType;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_graveyard(P1, &["First graveyard card", "Second graveyard card"]);
    scenario.add_spell_to_hand(P0, "Caster hand card", false);
    for name in ["First counted card", "Second counted card"] {
        scenario
            .add_spell_to_hand(P1, name, false)
            .with_mana_cost(ManaCost::generic(1));
    }
    let first = scenario
        .add_creature(P0, "First target", 3, 3)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let own_decoy = scenario
        .add_creature(P0, "Other first-slot candidate", 3, 3)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let second = scenario
        .add_creature(P1, "Second target", 3, 3)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let opponent_decoy = scenario
        .add_creature(P1, "Other second-slot candidate", 3, 3)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let mut destroy = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::Destroy {
            cant_regenerate: false,
            target: TargetFilter::Typed(TypedFilter::creature().properties(vec![
                FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::GraveyardSize {
                            player: PlayerScope::RecipientController,
                        },
                    },
                },
            ])),
        },
    );
    destroy.sub_link = SubAbilityLink::SequentialSibling;
    let count = QuantityExpr::Ref {
        qty: QuantityRef::ZoneCardCount {
            zone: ZoneRef::Hand,
            scope: CountScope::Opponents,
            card_types: vec![],
            filter: Some(TargetFilter::Typed(TypedFilter::card().properties(vec![
                FilterProp::Cmc {
                    comparator: Comparator::EQ,
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::HandSize {
                            player: PlayerScope::RecipientController,
                        },
                    },
                },
            ]))),
        },
    };
    let spell = scenario
        .add_spell_to_hand(P0, "Threshold boundary", true)
        .with_ability_definition(
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count,
                    target: TargetFilter::Typed(
                        TypedFilter::creature().controller(ControllerRef::You),
                    ),
                },
            )
            .sub_ability(destroy),
        )
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the two-slot spell");
    for (slot, target, decoy) in [(0, first, own_decoy), (1, second, opponent_decoy)] {
        let WaitingFor::TargetSelection {
            player,
            target_slots,
            selection,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected target slot {slot}, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert_eq!(selection.current_slot, slot);
        let legal = &target_slots[slot].legal_targets;
        assert_eq!(legal.len(), 2);
        assert!(legal.contains(&TargetRef::Object(target)));
        assert!(legal.contains(&TargetRef::Object(decoy)));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("choose the slot's target");
    }
    assert_eq!(runner.state().stack.last().unwrap().source_id, spell);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(zone(&runner, second), Zone::Graveyard);
    assert_eq!(zone(&runner, opponent_decoy), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&first]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&2),
    );
}
