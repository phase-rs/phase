use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCost, AdditionalCost, AdditionalCostOrigin, ContinuousModification, StaticDefinition,
    TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;
use engine::types::GameEvent;

fn setup() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 20);
    scenario.with_library_top(P0, &["First", "Second", "Third", "Fourth"]);
    scenario
}

fn card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        crate::support::shared_card_db().expect("integration fixture"),
    )
}

fn cast(runner: &mut GameRunner, spell: ObjectId, targets: Vec<ObjectId>) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast spell");
}

fn assert_priority(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

#[test]
fn sacrifice_riders_read_the_paid_objects_historical_supertype() {
    for (name, core_type, mana, land_count, base_draw) in [
        ("Nasty End", CoreType::Creature, ManaColor::Black, 2, 2),
        (
            "Splitting the Powerstone",
            CoreType::Artifact,
            ManaColor::Blue,
            3,
            0,
        ),
    ] {
        for legendary in [false, true] {
            let mut scenario = setup();
            let spell = card(&mut scenario, P0, name, Zone::Hand);
            for _ in 0..land_count {
                scenario.add_basic_land(P0, mana);
            }
            let mut payment = |name, is_legendary| {
                let mut permanent = scenario.add_creature(P0, name, 2, 2);
                if core_type == CoreType::Artifact {
                    permanent.as_artifact_creature();
                }
                if is_legendary {
                    permanent.as_legendary();
                }
                permanent.id()
            };
            // The battlefield-only effect makes the paid permanent's supertype
            // differ from its printed supertype in the graveyard.
            let paid = payment("Paid permanent", !legendary);
            let decoy = payment("Other legendary permanent", true);
            let modification = if legendary {
                ContinuousModification::AddSupertype {
                    supertype: Supertype::Legendary,
                }
            } else {
                ContinuousModification::RemoveSupertype {
                    supertype: Supertype::Legendary,
                }
            };
            scenario
                .add_creature(P0, "Supertype modifier", 2, 2)
                .with_static_definition(
                    StaticDefinition::continuous()
                        .affected(TargetFilter::SpecificObject { id: paid })
                        .affected_zone(Zone::Battlefield)
                        .modifications(vec![modification]),
                );
            let mut runner = scenario.build();
            cast(&mut runner, spell, vec![]);
            let WaitingFor::PayCost {
                player: P0,
                kind: PayCostKind::Sacrifice,
                choices,
                ..
            } = &runner.state().waiting_for
            else {
                panic!(
                    "expected sacrifice prompt: {:?}",
                    runner.state().waiting_for
                );
            };
            assert!(choices.contains(&paid) && choices.contains(&decoy));
            runner
                .act(GameAction::SelectCards { cards: vec![paid] })
                .unwrap();
            assert_eq!(runner.state().objects[&paid].zone, Zone::Graveyard);
            assert_eq!(
                runner.state().objects[&paid]
                    .card_types
                    .supertypes
                    .contains(&Supertype::Legendary),
                !legendary
            );
            assert_eq!(runner.state().stack.len(), 1);
            runner.resolve_top();
            assert_priority(&runner);
            assert!(runner.state().stack.is_empty());
            assert_eq!(
                runner.state().players[0].hand.len(),
                base_draw + usize::from(legendary),
                "{name}"
            );
            assert_eq!(runner.state().objects[&decoy].zone, Zone::Battlefield);
        }
    }
}

#[test]
fn grima_only_amasses_for_a_legendary_sacrifice() {
    for legendary in [false, true] {
        let mut scenario = setup();
        let grima = card(&mut scenario, P0, "Gríma Wormtongue", Zone::Battlefield);
        let paid = {
            let mut sacrifice = scenario.add_creature(P0, "Sacrifice", 2, 2);
            if legendary {
                sacrifice.as_legendary();
            }
            sacrifice.id()
        };
        let decoy = scenario.add_creature(P0, "Decoy", 2, 2).as_legendary().id();
        let mut runner = scenario.build();
        runner
            .act(GameAction::ActivateAbility {
                source_id: grima,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        for _ in 0..2 {
            match &runner.state().waiting_for {
                WaitingFor::TargetSelection { player: P0, .. } => {
                    runner
                        .act(GameAction::SelectTargets {
                            targets: vec![TargetRef::Player(P1)],
                        })
                        .unwrap();
                }
                WaitingFor::PayCost {
                    player: P0,
                    kind: PayCostKind::Sacrifice,
                    choices,
                    ..
                } => {
                    assert!(choices.contains(&paid) && choices.contains(&decoy));
                    runner
                        .act(GameAction::SelectCards { cards: vec![paid] })
                        .unwrap();
                }
                other => panic!("unexpected activation prompt: {other:?}"),
            }
        }
        assert_priority(&runner);
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(runner.state().objects[&paid].zone, Zone::Graveyard);
        runner.resolve_top();
        assert_priority(&runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().players[1].life, 19);
        assert_eq!(
            runner
                .state()
                .objects
                .values()
                .filter(|o| {
                    o.zone == Zone::Battlefield && o.card_types.subtypes.iter().any(|s| s == "Army")
                })
                .count(),
            usize::from(legendary)
        );
    }
}

#[test]
fn behold_damage_reads_the_selected_occurrence() {
    for (name, optional, choice, response, damage) in [
        ("Dragon's Fire", true, None, None, 3),
        ("Dragon's Fire", true, Some(Zone::Hand), None, 5),
        ("Dragon's Fire", true, Some(Zone::Battlefield), None, 4),
        (
            "Dragon's Fire",
            true,
            Some(Zone::Battlefield),
            Some("Song of the Dryads"),
            0,
        ),
        (
            "Dragon's Fire",
            true,
            Some(Zone::Battlefield),
            Some("Boomerang"),
            0,
        ),
        (
            "Dragon's Fire",
            true,
            Some(Zone::Battlefield),
            Some("Giant Growth"),
            7,
        ),
        (
            "Dragon's Fire",
            true,
            Some(Zone::Battlefield),
            Some("Ephemerate"),
            7,
        ),
        (
            "Dragon's Fire",
            true,
            Some(Zone::Battlefield),
            Some("Unsummon"),
            7,
        ),
        (
            "Monstrous Emergence",
            false,
            Some(Zone::Battlefield),
            Some("Giant Growth"),
            7,
        ),
    ] {
        let mut scenario = setup();
        let spell = card(&mut scenario, P0, name, Zone::Hand);
        let growth = card(&mut scenario, P0, "Giant Growth", Zone::Hand);
        let motion = match response {
            Some("Boomerang") => {
                scenario.add_basic_land(P1, ManaColor::Blue);
                scenario.add_basic_land(P1, ManaColor::Blue);
                Some(card(&mut scenario, P1, "Boomerang", Zone::Hand))
            }
            Some(name @ ("Ephemerate" | "Unsummon")) => {
                Some(card(&mut scenario, P0, name, Zone::Hand))
            }
            _ => None,
        };
        let song = matches!(response, Some("Song of the Dryads" | "Boomerang")).then(|| {
            card(&mut scenario, P0, "Sigarda's Aid", Zone::Battlefield);
            card(&mut scenario, P0, "Song of the Dryads", Zone::Hand)
        });
        for mana in [
            ManaColor::Red,
            ManaColor::Green,
            ManaColor::Green,
            ManaColor::White,
            ManaColor::White,
            ManaColor::Blue,
            ManaColor::Blue,
        ] {
            scenario.add_basic_land(P0, mana);
        }
        let chosen = scenario
            .add_creature(P0, "Chosen Dragon", 4, 7)
            .with_subtypes(vec!["Dragon"])
            .id();
        let other = scenario
            .add_creature(P0, "Other Dragon", 9, 9)
            .with_subtypes(vec!["Dragon"])
            .id();
        let revealed = scenario
            .add_creature_to_hand(P0, "Revealed Dragon", 5, 5)
            .with_subtypes(vec!["Dragon"])
            .id();
        let target = scenario.add_creature(P1, "Damage target", 1, 20).id();
        let opposing_dragon = scenario
            .add_creature(P1, "Opposing Dragon", 2, 2)
            .with_subtypes(vec!["Dragon"])
            .id();
        let mut runner = scenario.build();
        let incarnation = runner.state().objects[&chosen].incarnation;

        cast(&mut runner, spell, vec![target]);
        let mut announced = false;
        let mut elected = false;
        let mut selected = false;
        for _ in 0..5 {
            let action = match &runner.state().waiting_for {
                WaitingFor::Priority { .. } => break,
                WaitingFor::TargetSelection {
                    player: P0,
                    target_slots,
                    ..
                } => {
                    assert!(!announced);
                    announced = true;
                    assert_eq!(target_slots.len(), 1);
                    GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(target)],
                    }
                }
                WaitingFor::OptionalCostChoice {
                    player: P0,
                    origin: AdditionalCostOrigin::Printed,
                    cost,
                    ..
                } => {
                    assert!(optional && !elected);
                    assert!(matches!(
                        cost,
                        AdditionalCost::Optional {
                            cost: AbilityCost::Behold { count: 1, .. },
                            ..
                        }
                    ));
                    elected = true;
                    GameAction::DecideOptionalCost {
                        index: usize::from(choice.is_none()),
                    }
                }
                WaitingFor::PayCost {
                    player: P0,
                    kind: PayCostKind::Behold { .. },
                    choices,
                    count: 1,
                    ..
                } => {
                    assert!(!selected);
                    selected = true;
                    assert!([chosen, other, revealed]
                        .iter()
                        .all(|id| choices.contains(id)));
                    assert!(!choices.contains(&opposing_dragon));
                    GameAction::SelectCards {
                        cards: vec![match choice {
                            Some(Zone::Hand) => revealed,
                            Some(Zone::Battlefield) => chosen,
                            other => panic!("unexpected selection for {other:?}"),
                        }],
                    }
                }
                other => panic!("{name}: unexpected casting prompt {other:?}"),
            };
            runner.act(action).unwrap();
        }
        assert_priority(&runner);
        assert_eq!(elected, optional);
        assert_eq!(selected, choice.is_some());
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(
            runner
                .state()
                .stack
                .last()
                .unwrap()
                .ability()
                .unwrap()
                .targets,
            vec![TargetRef::Object(target)]
        );
        if let Some(song) = song {
            let _ = runner.cast(song).target_object(chosen).commit();
            assert_eq!(runner.state().stack.len(), 2);
            runner.resolve_top();
            assert_eq!(runner.state().stack.len(), 1);
            let dragon = &runner.state().objects[&chosen];
            assert_eq!(dragon.incarnation, incarnation);
            assert_eq!(dragon.zone, Zone::Battlefield);
            assert_eq!(dragon.card_types.core_types, vec![CoreType::Land]);
        } else if response.is_some() {
            let _ = runner.cast(growth).target_objects(&[chosen]).commit();
            runner.resolve_top();
            assert_eq!(runner.state().stack.len(), 1);
            assert_eq!(runner.state().objects[&chosen].power, Some(7));
        }
        if let Some(motion) = motion {
            if response == Some("Boomerang") {
                // CR 608.2h + CR 208.3 + CR 107.2: The chosen permanent
                // leaves as a land, so its last known power is undetermined.
                runner.act(GameAction::PassPriority).unwrap();
            }
            let _ = runner.cast(motion).target_objects(&[chosen]).commit();
            runner.resolve_top();
            assert_eq!(runner.state().stack.len(), 1);
            assert_ne!(runner.state().objects[&chosen].incarnation, incarnation);
            if response == Some("Ephemerate") {
                assert_eq!(runner.state().objects[&chosen].zone, Zone::Battlefield);
                assert_eq!(runner.state().objects[&chosen].power, Some(4));
            } else {
                assert_eq!(runner.state().objects[&chosen].zone, Zone::Hand);
            }
        }
        let mut hits = Vec::new();
        for _ in 0..2 {
            assert_priority(&runner);
            let result = runner.act(GameAction::PassPriority).unwrap();
            hits.extend(result.events.into_iter().filter_map(|event| match event {
                GameEvent::DamageDealt {
                    source_id,
                    target,
                    amount,
                    ..
                } if source_id == spell => Some((target, amount)),
                _ => None,
            }));
        }
        assert_priority(&runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&target].damage_marked, damage);
        // CR 120.8: Dealing zero damage produces no damage event.
        let expected_hits = if damage == 0 {
            vec![]
        } else {
            vec![(TargetRef::Object(target), damage)]
        };
        assert_eq!(hits, expected_hits, "{name} {choice:?} {response:?}");
    }
}

#[test]
fn paying_bargain_does_not_enable_the_declined_behold_rider() {
    let mut scenario = setup();
    let fire = card(&mut scenario, P0, "Dragon's Fire", Zone::Hand);
    // Grant an unrelated optional cost to the fixture spell during casting.
    scenario
        .add_creature(P0, "Bargain source", 2, 2)
        .with_static(StaticMode::CastWithKeyword {
            keyword: Keyword::Bargain,
        });
    let artifact = scenario
        .add_creature(P0, "Bargain payment", 2, 2)
        .as_artifact()
        .id();
    let dragon = scenario
        .add_creature(P0, "Unchosen Dragon", 5, 5)
        .with_subtypes(vec!["Dragon"])
        .id();
    let target = scenario.add_creature(P1, "Target", 1, 12).id();
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Red);
    let mut runner = scenario.build();
    cast(&mut runner, fire, vec![target]);
    let mut paid_bargain = false;
    let mut declined_behold = false;
    for _ in 0..6 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => break,
            WaitingFor::TargetSelection { player: P0, .. } => GameAction::SelectTargets {
                targets: vec![TargetRef::Object(target)],
            },
            WaitingFor::OptionalCostChoice {
                player: P0,
                origin: AdditionalCostOrigin::Bargain,
                ..
            } => {
                assert!(!paid_bargain);
                paid_bargain = true;
                GameAction::DecideOptionalCost { index: 0 }
            }
            WaitingFor::OptionalCostChoice {
                player: P0,
                origin: AdditionalCostOrigin::Printed,
                ..
            } => {
                assert!(!declined_behold);
                declined_behold = true;
                GameAction::DecideOptionalCost { index: 1 }
            }
            WaitingFor::PayCost {
                player: P0,
                kind: PayCostKind::Sacrifice,
                choices,
                ..
            } => {
                assert!(choices.contains(&artifact));
                GameAction::SelectCards {
                    cards: vec![artifact],
                }
            }
            other => panic!("unexpected casting prompt: {other:?}"),
        };
        runner.act(action).unwrap();
    }
    assert_priority(&runner);
    assert!(paid_bargain && declined_behold);
    assert_eq!(runner.state().objects[&artifact].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert_priority(&runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&dragon].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&target].damage_marked, 3);
}

#[test]
fn foul_tongue_invocation_gains_life_for_revealing_or_controlling_a_dragon() {
    for (dragon_zone, bounce, life_gain) in [
        (Some(Zone::Hand), false, 4),
        (Some(Zone::Battlefield), false, 4),
        (Some(Zone::Battlefield), true, 4),
        (None, false, 0),
    ] {
        let mut scenario = setup();
        let spell = card(&mut scenario, P0, "Foul-Tongue Invocation", Zone::Hand);
        let dragon = match dragon_zone {
            Some(Zone::Hand) => Some(
                scenario
                    .add_creature_to_hand(P0, "Dragon", 4, 4)
                    .with_subtypes(vec!["Dragon"])
                    .id(),
            ),
            Some(Zone::Battlefield) => Some(
                scenario
                    .add_creature(P0, "Dragon", 4, 4)
                    .with_subtypes(vec!["Dragon"])
                    .id(),
            ),
            _ => None,
        };
        let revealed_dragon = dragon.filter(|_| dragon_zone == Some(Zone::Hand));
        let unsummon = bounce.then(|| {
            scenario.add_basic_land(P1, ManaColor::Blue);
            card(&mut scenario, P1, "Unsummon", Zone::Hand)
        });
        let sacrifice = scenario.add_vanilla(P1, 2, 2);
        let survivor = scenario.add_vanilla(P1, 3, 3);
        for _ in 0..3 {
            scenario.add_basic_land(P0, ManaColor::Black);
        }
        let mut runner = scenario.build();
        let life_before = runner.life(P0);
        cast(&mut runner, spell, vec![]);

        let mut targeted = false;
        let mut accepted_reveal = false;
        let mut revealed = false;
        for _ in 0..4 {
            let action = match &runner.state().waiting_for {
                WaitingFor::Priority { .. } => break,
                WaitingFor::TargetSelection { player: P0, .. } => {
                    assert!(!targeted);
                    targeted = true;
                    GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(P1)],
                    }
                }
                WaitingFor::OptionalCostChoice {
                    player: P0,
                    cost:
                        AdditionalCost::Optional {
                            cost: AbilityCost::Reveal { .. },
                            ..
                        },
                    ..
                } => {
                    assert!(revealed_dragon.is_some() && !accepted_reveal);
                    accepted_reveal = true;
                    GameAction::DecideOptionalCost { index: 0 }
                }
                WaitingFor::PayCost {
                    player: P0,
                    kind: PayCostKind::Reveal { .. },
                    choices,
                    count: 1,
                    ..
                } => {
                    let dragon = revealed_dragon.expect("Dragon to reveal");
                    assert!(accepted_reveal && !revealed);
                    assert!(choices.contains(&dragon));
                    revealed = true;
                    GameAction::SelectCards {
                        cards: vec![dragon],
                    }
                }
                other => panic!("unexpected Invocation casting prompt: {other:?}"),
            };
            runner.act(action).unwrap();
        }
        assert_priority(&runner);
        assert!(targeted);
        assert_eq!(revealed, revealed_dragon.is_some());
        assert_eq!(runner.state().stack.len(), 1);
        if let Some(unsummon) = unsummon {
            // CR 601.2i: Invocation checks control when it becomes cast.
            let dragon = dragon.expect("Dragon controlled when Invocation was cast");
            runner.act(GameAction::PassPriority).unwrap();
            let _ = runner.cast(unsummon).target_object(dragon).commit();
            assert_eq!(runner.state().stack.len(), 2);
            runner.resolve_top();
            assert_priority(&runner);
            assert_eq!(runner.state().stack.len(), 1);
            assert_eq!(runner.state().objects[&dragon].zone, Zone::Hand);
        }
        runner.resolve_top();

        let WaitingFor::EffectZoneChoice {
            player: P1,
            cards,
            count: 1,
            zone: Zone::Battlefield,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Invocation sacrifice choice: {:?}",
                runner.state().waiting_for
            );
        };
        assert!(cards.contains(&sacrifice) && cards.contains(&survivor));
        runner
            .act(GameAction::SelectCards {
                cards: vec![sacrifice],
            })
            .unwrap();
        assert_priority(&runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&sacrifice].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&survivor].zone, Zone::Battlefield);
        assert_eq!(
            runner.life(P0) - life_before,
            life_gain,
            "{dragon_zone:?}, bounce={bounce}"
        );
    }
}

#[test]
fn scorn_counters_the_announced_spell_or_offers_its_controller_payment() {
    for (dragon_zone, target_controller, pay) in [
        (None, P0, false),
        (None, P0, true),
        (None, P1, true),
        (Some(Zone::Hand), P0, false),
        (Some(Zone::Battlefield), P0, false),
    ] {
        let mut scenario = setup();
        let scorn = card(&mut scenario, P1, "Silumgar's Scorn", Zone::Hand);
        let dragon = match dragon_zone {
            Some(Zone::Hand) => Some(
                scenario
                    .add_creature_to_hand(P1, "Dragon", 4, 4)
                    .with_subtypes(vec!["Dragon"])
                    .id(),
            ),
            Some(Zone::Battlefield) => Some(
                scenario
                    .add_creature(P1, "Dragon", 4, 4)
                    .with_subtypes(vec!["Dragon"])
                    .id(),
            ),
            _ => None,
        };
        let target = card(&mut scenario, target_controller, "Opt", Zone::Hand);
        let other = card(&mut scenario, P0, "Consider", Zone::Hand);
        scenario.with_mana_pool(
            P0,
            (0..3)
                .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
                .collect(),
        );
        if target_controller == P1 {
            scenario.with_mana_pool(
                P1,
                (0..4)
                    .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
                    .collect(),
            );
        } else {
            for _ in 0..2 {
                scenario.add_basic_land(P1, ManaColor::Blue);
            }
        }
        let mut runner = scenario.build();
        if target_controller == P0 {
            cast(&mut runner, target, vec![]);
        }
        cast(&mut runner, other, vec![]);
        runner.act(GameAction::PassPriority).unwrap();
        if target_controller == P1 {
            let _ = runner.cast(target).commit();
        }
        cast(&mut runner, scorn, vec![target]);
        let mut revealed = false;
        let mut reveal_offered = false;
        for _ in 0..5 {
            let action = match &runner.state().waiting_for {
                WaitingFor::Priority { .. } => break,
                WaitingFor::TargetSelection { player: P1, .. } => GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(target)],
                },
                WaitingFor::OptionalCostChoice { player: P1, .. } => {
                    assert_eq!(dragon_zone, Some(Zone::Hand));
                    assert!(!reveal_offered);
                    reveal_offered = true;
                    GameAction::DecideOptionalCost { index: 0 }
                }
                WaitingFor::PayCost {
                    player: P1,
                    choices,
                    ..
                } => {
                    let dragon = dragon.expect("Dragon in hand");
                    assert!(choices.contains(&dragon));
                    revealed = true;
                    GameAction::SelectCards {
                        cards: vec![dragon],
                    }
                }
                other => panic!("unexpected Scorn cast prompt {other:?}"),
            };
            runner.act(action).unwrap();
        }
        assert_priority(&runner);
        assert_eq!(revealed, dragon_zone == Some(Zone::Hand));
        assert_eq!(runner.state().stack.len(), 3);
        assert_eq!(
            runner
                .state()
                .stack
                .last()
                .unwrap()
                .ability()
                .unwrap()
                .targets,
            vec![TargetRef::Object(target)]
        );
        runner.resolve_top();
        if dragon_zone.is_none() {
            assert_eq!(runner.state().active_player, P0);
            // CR 118.12a: Scorn gives the targeted spell's controller the option to pay.
            let WaitingFor::UnlessPayment {
                player,
                cost: AbilityCost::Mana { cost },
                ..
            } = &runner.state().waiting_for
            else {
                panic!(
                    "expected the target's controller to pay: {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!(*player, target_controller);
            assert_eq!(*cost, ManaCost::generic(1));
            runner.act(GameAction::PayUnlessCost { pay }).unwrap();
        }
        assert_priority(&runner);
        assert_eq!(runner.state().objects[&other].zone, Zone::Stack);
        assert_eq!(
            runner.state().objects[&target].zone,
            if pay { Zone::Stack } else { Zone::Graveyard }
        );
        assert_eq!(runner.state().stack.len(), if pay { 2 } else { 1 });
    }
}
