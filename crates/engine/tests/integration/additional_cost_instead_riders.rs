use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, AdditionalCost, AdditionalCostOrigin, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::GameEvent;

const DRAGONS_FIRE: &str = "As an additional cost to cast this spell, you may reveal a Dragon card from your hand or choose a Dragon you control.\nDragon's Fire deals 3 damage to target creature or planeswalker. If you revealed a Dragon card or chose a Dragon as you cast this spell, Dragon's Fire deals damage equal to the power of that card or creature instead.";
const NASTY_END: &str = "As an additional cost to cast this spell, sacrifice a creature.\nDraw two cards. If the sacrificed creature was legendary, draw three cards instead.";
const SPLITTING_THE_POWERSTONE: &str = "As an additional cost to cast this spell, sacrifice an artifact.\nCreate two tapped Powerstone tokens. If the sacrificed artifact was legendary, draw a card. (The tokens are artifacts with \"{T}: Add {C}. This mana can't be spent to cast a nonartifact spell.\")";
const GRIMA_WORMTONGUE: &str = "Your opponents can't gain life.\n{T}, Sacrifice another creature: Target player loses 1 life. If the sacrificed creature was legendary, amass Orcs 2.";

fn dragons_fire(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Dragon's Fire", true, DRAGONS_FIRE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id()
}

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
    for (name, oracle, is_instant, core_type, mana, pip, land_count, base_draw) in [
        (
            "Nasty End",
            NASTY_END,
            true,
            CoreType::Creature,
            ManaColor::Black,
            ManaCostShard::Black,
            2,
            2,
        ),
        (
            "Splitting the Powerstone",
            SPLITTING_THE_POWERSTONE,
            false,
            CoreType::Artifact,
            ManaColor::Blue,
            ManaCostShard::Blue,
            3,
            0,
        ),
    ] {
        for legendary in [false, true] {
            let mut scenario = setup();
            let spell = scenario
                .add_spell_to_hand_from_oracle(P0, name, is_instant, oracle)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![pip],
                    generic: land_count - 1,
                })
                .id();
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
            let paid = payment("Paid permanent", legendary);
            let decoy = payment("Other legendary permanent", true);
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
            // Give the graveyard incarnation the opposite supertype, so only
            // the historical battlefield characteristics yield the right draw.
            let object = runner.state_mut().objects.get_mut(&paid).unwrap();
            object.card_types.supertypes = if legendary {
                vec![]
            } else {
                vec![Supertype::Legendary]
            };
            object.base_card_types.supertypes = object.card_types.supertypes.clone();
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
        let grima = scenario
            .add_creature_from_oracle(P0, "Gríma Wormtongue", 1, 4, GRIMA_WORMTONGUE)
            .with_subtypes(vec!["Human", "Advisor"])
            .id();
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
        let spell = if optional {
            dragons_fire(&mut scenario)
        } else {
            card(&mut scenario, P0, name, Zone::Hand)
        };
        let growth = card(&mut scenario, P0, "Giant Growth", Zone::Hand);
        let motion = response
            .filter(|name| *name != "Giant Growth")
            .map(|name| card(&mut scenario, P0, name, Zone::Hand));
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
        if response.is_some() {
            let _ = runner.cast(growth).target_objects(&[chosen]).commit();
            runner.resolve_top();
            assert_eq!(runner.state().stack.len(), 1);
            assert_eq!(runner.state().objects[&chosen].power, Some(7));
        }
        if let Some(motion) = motion {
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
        assert_eq!(
            hits,
            vec![(TargetRef::Object(target), damage)],
            "{name} {choice:?} {response:?}"
        );
    }
}

#[test]
fn paying_bargain_does_not_enable_the_declined_behold_rider() {
    let mut scenario = setup();
    // Synthetic: Bargain on Dragon's Fire is an unrelated paid additional cost.
    let fire = scenario
        .add_spell_to_hand_from_oracle(P0, "Dragon's Fire", true, DRAGONS_FIRE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .with_keyword(engine::types::keywords::Keyword::Bargain)
        .id();
    let artifact = scenario
        .add_artifact_from_oracle(P0, "Bargain payment", "")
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
fn scorn_counters_the_announced_spell_or_offers_its_controller_payment() {
    for (dragon_zone, pay) in [
        (None, false),
        (None, true),
        (Some(Zone::Hand), false),
        (Some(Zone::Battlefield), false),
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
        let target = card(&mut scenario, P0, "Opt", Zone::Hand);
        let other = card(&mut scenario, P0, "Consider", Zone::Hand);
        scenario.with_mana_pool(
            P0,
            (0..3)
                .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
                .collect(),
        );
        for _ in 0..2 {
            scenario.add_basic_land(P1, ManaColor::Blue);
        }
        let mut runner = scenario.build();
        cast(&mut runner, target, vec![]);
        cast(&mut runner, other, vec![]);
        runner.act(GameAction::PassPriority).unwrap();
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
            let WaitingFor::UnlessPayment {
                player: P0,
                cost: AbilityCost::Mana { cost },
                ..
            } = &runner.state().waiting_for
            else {
                panic!(
                    "expected the target's controller to pay: {:?}",
                    runner.state().waiting_for
                );
            };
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
