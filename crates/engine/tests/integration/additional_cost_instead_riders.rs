use engine::game::object_reads::Reader;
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
            let (ordinary, printed_legend) = if core_type == CoreType::Artifact {
                ("Memnite", "Traxos, Scourge of Kroog")
            } else {
                ("Grizzly Bears", "Isamaru, Hound of Konda")
            };
            let copy_source = card(&mut scenario, P0, ordinary, Zone::Battlefield);
            let decoy = card(&mut scenario, P0, "Hope of Ghirapur", Zone::Battlefield);
            let (paid, alteration, leyline) = if legendary {
                let leyline = card(
                    &mut scenario,
                    P0,
                    "Leyline of Singularity",
                    Zone::Battlefield,
                );
                (copy_source, None, Some(leyline))
            } else {
                let paid = card(&mut scenario, P0, printed_legend, Zone::Battlefield);
                for _ in 0..3 {
                    scenario.add_basic_land(P0, ManaColor::Blue);
                }
                let aura = card(&mut scenario, P0, "Metamorphic Alteration", Zone::Hand);
                (paid, Some(aura), None)
            };
            let remove_leyline =
                leyline
                    .filter(|_| core_type == CoreType::Artifact)
                    .map(|leyline| {
                        scenario.add_basic_land(P1, ManaColor::White);
                        scenario.add_basic_land(P1, ManaColor::White);
                        let disenchant = card(&mut scenario, P1, "Disenchant", Zone::Hand);
                        (disenchant, leyline)
                    });
            let mut runner = scenario.build();
            if let Some(aura) = alteration {
                runner
                    .cast(aura)
                    .target_object(paid)
                    .copy_target(copy_source)
                    .resolve();
                assert_priority(&runner);
                assert!(runner.state().stack.is_empty());
                assert_eq!(runner.state().objects[&aura].zone, Zone::Battlefield);
                assert_eq!(runner.state().objects[&paid].name, ordinary);
            }
            cast(&mut runner, spell, vec![]);
            assert_eq!(
                runner.state().objects[&paid]
                    .card_types
                    .supertypes
                    .contains(&Supertype::Legendary),
                legendary
            );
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
            if let Some((disenchant, leyline)) = remove_leyline {
                // CR 704.5j: Without this response, Leyline would also make
                // both Powerstones legendary and force a legend-rule choice.
                runner.act(GameAction::PassPriority).unwrap();
                let _ = runner.cast(disenchant).target_object(leyline).commit();
                assert_eq!(runner.state().stack.len(), 2);
                runner.resolve_top();
                assert_priority(&runner);
                assert_eq!(runner.state().objects[&leyline].zone, Zone::Graveyard);
                assert_eq!(runner.state().stack.len(), 1);
            }
            runner.resolve_top();
            assert_priority(&runner);
            assert!(runner.state().stack.is_empty());
            assert_eq!(
                runner.state().players[0].hand.len(),
                base_draw + usize::from(legendary),
                "{name}"
            );
            assert_eq!(runner.state().objects[&decoy].zone, Zone::Battlefield);
            if core_type == CoreType::Artifact {
                let powerstones: Vec<_> = runner
                    .state()
                    .objects
                    .values()
                    .filter(|object| {
                        object.zone == Zone::Battlefield
                            && object.is_token
                            && object.name == "Powerstone Token"
                    })
                    .collect();
                assert_eq!(powerstones.len(), 2);
                assert!(powerstones
                    .iter()
                    .all(|token| token.controller == P0 && token.tapped));
            }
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
            assert_eq!(
                runner.state().objects[&chosen].power(Reader::Outside),
                Some(7)
            );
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
                assert_eq!(
                    runner.state().objects[&chosen].power(Reader::Outside),
                    Some(4)
                );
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
        assert_eq!(
            runner.state().objects[&target].damage_marked(Reader::Outside),
            damage
        );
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
fn retrace_keeps_the_chosen_or_revealed_cost_object() {
    let db = crate::support::shared_card_db().expect("integration fixture");
    let oracle = db
        .get_face_by_name("Wrenn and Six")
        .unwrap()
        .oracle_text
        .as_deref()
        .unwrap();
    for (name, optional, mana) in [
        ("Dragon's Fire", true, ManaColor::Red),
        ("Monstrous Emergence", false, ManaColor::Green),
    ] {
        for choice_zone in [Zone::Battlefield, Zone::Hand] {
            let mut scenario = setup();
            let wrenn = scenario
                .add_planeswalker_from_oracle(P0, "Wrenn and Six", "Wrenn", 7, oracle)
                .id();
            let spell = card(&mut scenario, P0, name, Zone::Graveyard);
            let dragon = card(&mut scenario, P0, "Shivan Dragon", choice_zone);
            let target = card(&mut scenario, P1, "Hill Giant", Zone::Battlefield);
            let forest = card(&mut scenario, P0, "Forest", Zone::Hand);
            let other_land = card(&mut scenario, P0, "Forest", Zone::Hand);
            scenario.add_basic_land(P0, mana);
            scenario.add_basic_land(P0, mana);

            let mut runner = scenario.build();
            let ultimate = runner.state().objects[&wrenn]
                .abilities
                .iter()
                .position(|ability| {
                    matches!(ability.cost, Some(AbilityCost::Loyalty { amount: -7 }))
                })
                .expect("Wrenn and Six's emblem ability");
            runner.activate(wrenn, ultimate).resolve();
            assert_priority(&runner);
            assert!(runner.state().stack.is_empty());
            assert!(runner.state().command_zone.iter().any(|id| {
                let object = &runner.state().objects[id];
                object.is_emblem && object.controller == P0
            }));

            cast(&mut runner, spell, vec![target]);
            let mut elected = false;
            let mut selected = false;
            let mut discarded = false;
            for _ in 0..6 {
                let action = match &runner.state().waiting_for {
                    WaitingFor::Priority { .. } => break,
                    WaitingFor::OptionalCostChoice {
                        player: P0,
                        origin: AdditionalCostOrigin::Printed,
                        ..
                    } => {
                        assert!(optional && !elected);
                        elected = true;
                        GameAction::DecideOptionalCost { index: 0 }
                    }
                    WaitingFor::PayCost {
                        player: P0,
                        kind: PayCostKind::Behold { .. },
                        choices,
                        count: 1,
                        ..
                    } => {
                        assert!(!selected);
                        assert!(choices.contains(&dragon));
                        selected = true;
                        GameAction::SelectCards {
                            cards: vec![dragon],
                        }
                    }
                    WaitingFor::TargetSelection { player: P0, .. } => GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(target)],
                    },
                    WaitingFor::PayCost {
                        player: P0,
                        kind: PayCostKind::Discard,
                        choices,
                        count: 1,
                        ..
                    } => {
                        assert!(!discarded);
                        assert!(choices.contains(&forest) && choices.contains(&other_land));
                        assert!(!choices.contains(&dragon));
                        discarded = true;
                        GameAction::SelectCards {
                            cards: vec![forest],
                        }
                    }
                    other => panic!("{name}: unexpected casting prompt {other:?}"),
                };
                runner.act(action).unwrap();
            }
            assert_priority(&runner);
            assert_eq!(elected, optional);
            assert!(selected && discarded);
            assert_eq!(runner.state().objects[&forest].zone, Zone::Graveyard);
            assert_eq!(runner.state().objects[&other_land].zone, Zone::Hand);
            assert_eq!(runner.state().objects[&dragon].zone, choice_zone);
            assert_eq!(runner.state().stack.len(), 1);
            assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
            let mut hits = Vec::new();
            for _ in 0..2 {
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
            assert_eq!(
                hits,
                [(TargetRef::Object(target), 5)],
                "{name} {choice_zone:?}"
            );
            assert_eq!(runner.state().objects[&target].zone, Zone::Graveyard);
            assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
            assert_priority(&runner);
            assert!(runner.state().stack.is_empty());
        }
    }
}

#[test]
fn retrace_nasty_end_draws_for_the_printed_sacrifice() {
    assert_retraced_sacrifice_spell(
        "Nasty End",
        ManaColor::Black,
        2,
        [
            ("Isamaru, Hound of Konda", "Hill Giant", 3),
            ("Hill Giant", "Isamaru, Hound of Konda", 2),
        ],
        0,
    );
}

#[test]
fn retrace_splitting_the_powerstone_draws_for_the_printed_sacrifice() {
    assert_retraced_sacrifice_spell(
        "Splitting the Powerstone",
        ManaColor::Blue,
        3,
        [
            ("Hope of Ghirapur", "Ornithopter", 1),
            ("Ornithopter", "Hope of Ghirapur", 0),
        ],
        2,
    );
}

fn assert_retraced_sacrifice_spell(
    name: &str,
    mana: ManaColor,
    lands: usize,
    cases: [(&str, &str, usize); 2],
    expected_powerstones: usize,
) {
    let db = crate::support::shared_card_db().expect("integration fixture");
    let oracle = db
        .get_face_by_name("Wrenn and Six")
        .unwrap()
        .oracle_text
        .as_deref()
        .unwrap();
    for (victim, decoy, expected_draws) in cases {
        let mut scenario = setup();
        let wrenn = scenario
            .add_planeswalker_from_oracle(P0, "Wrenn and Six", "Wrenn", 7, oracle)
            .id();
        let spell = card(&mut scenario, P0, name, Zone::Graveyard);
        let sacrificed = card(&mut scenario, P0, victim, Zone::Battlefield);
        let kept = card(&mut scenario, P0, decoy, Zone::Battlefield);
        let discarded = card(&mut scenario, P0, "Forest", Zone::Hand);
        let kept_land = card(&mut scenario, P0, "Forest", Zone::Hand);
        for _ in 0..lands {
            scenario.add_basic_land(P0, mana);
        }

        let mut runner = scenario.build();
        let ultimate = runner.state().objects[&wrenn]
            .abilities
            .iter()
            .position(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: -7 })))
            .expect("Wrenn and Six's emblem ability");
        runner.activate(wrenn, ultimate).resolve();
        assert_priority(&runner);
        assert!(runner.state().stack.is_empty());
        assert!(runner.state().command_zone.iter().any(|id| {
            let object = &runner.state().objects[id];
            object.is_emblem && object.controller == P0
        }));

        cast(&mut runner, spell, vec![]);
        let mut selected_sacrifice = false;
        let mut selected_discard = false;
        for _ in 0..2 {
            let WaitingFor::PayCost {
                player: P0,
                kind,
                choices,
                count: 1,
                ..
            } = &runner.state().waiting_for
            else {
                panic!(
                    "{name}: expected sacrifice or discard, got {:?}",
                    runner.state().waiting_for
                );
            };
            let paid = match kind {
                PayCostKind::Sacrifice => {
                    assert!(
                        !selected_sacrifice
                            && choices.contains(&sacrificed)
                            && choices.contains(&kept)
                    );
                    selected_sacrifice = true;
                    sacrificed
                }
                PayCostKind::Discard => {
                    assert!(
                        !selected_discard
                            && choices.contains(&discarded)
                            && choices.contains(&kept_land)
                    );
                    selected_discard = true;
                    discarded
                }
                other => panic!("{name}: unexpected cost {other:?}"),
            };
            runner
                .act(GameAction::SelectCards { cards: vec![paid] })
                .unwrap();
        }
        assert!(selected_sacrifice && selected_discard);
        assert_priority(&runner);
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
        for paid in [sacrificed, discarded] {
            assert_eq!(runner.state().objects[&paid].zone, Zone::Graveyard);
        }
        assert_eq!(runner.state().objects[&kept].zone, Zone::Battlefield);
        assert_eq!(runner.state().players[0].hand.len(), 1);
        assert!(runner.state().players[0].hand.contains(&kept_land));

        runner.resolve_top();
        assert_priority(&runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert_eq!(
            runner.state().players[0].hand.len(),
            1 + expected_draws,
            "{name}, sacrificed {victim}"
        );
        let powerstones: Vec<_> = runner
            .state()
            .objects
            .values()
            .filter(|object| {
                object.zone == Zone::Battlefield
                    && object.is_token
                    && object.name == "Powerstone Token"
            })
            .collect();
        assert_eq!(powerstones.len(), expected_powerstones);
        assert!(powerstones
            .iter()
            .all(|token| token.controller == P0 && token.tapped));
    }
}

#[test]
fn paying_casualty_does_not_enable_the_declined_behold_rider() {
    let mut scenario = setup();
    let fire = card(&mut scenario, P0, "Dragon's Fire", Zone::Hand);
    card(&mut scenario, P0, "Anhelo, the Painter", Zone::Battlefield);
    let fodder = card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let dragon = card(&mut scenario, P0, "Shivan Dragon", Zone::Battlefield);
    let target = scenario.add_creature(P1, "Target", 1, 12).id();
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Red);
    let mut runner = scenario.build();
    cast(&mut runner, fire, vec![target]);
    let mut paid_casualty = false;
    let mut declined_behold = false;
    for _ in 0..6 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => break,
            WaitingFor::TargetSelection { player: P0, .. } => GameAction::SelectTargets {
                targets: vec![TargetRef::Object(target)],
            },
            WaitingFor::OptionalCostChoice {
                player: P0,
                origin: AdditionalCostOrigin::Casualty,
                ..
            } => {
                assert!(!paid_casualty);
                paid_casualty = true;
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
                assert!(choices.contains(&fodder));
                GameAction::SelectCards {
                    cards: vec![fodder],
                }
            }
            other => panic!("unexpected casting prompt: {other:?}"),
        };
        runner.act(action).unwrap();
    }
    assert_priority(&runner);
    assert!(paid_casualty && declined_behold);
    assert_eq!(runner.state().objects[&fodder].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 2);
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CopyRetarget { player: P0, .. }
    ));
    runner.act(GameAction::KeepAllCopyTargets).unwrap();
    assert_eq!(runner.state().stack.len(), 2);
    for damage in [3, 6] {
        runner.resolve_top();
        assert_priority(&runner);
        assert_eq!(
            runner.state().objects[&target].damage_marked(Reader::Outside),
            damage
        );
    }
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&dragon].zone, Zone::Battlefield);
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

#[test]
fn flash_behold_cost_paid_object_has_printed_origin() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Molten Exhale",
            false,
            "You may cast this spell as though it had flash if you behold a Dragon as an additional cost to cast it. (To behold a Dragon, choose a Dragon you control or reveal a Dragon card from your hand.)\nMolten Exhale deals 4 damage to target creature or planeswalker.",
        )
        .with_mana_cost(ManaCost::Cost { generic: 1, shards: vec![ManaCostShard::Red] })
        .id();
    let dragon = scenario
        .add_creature_to_hand(P0, "Dragon Card", 4, 4)
        .with_subtypes(vec!["Dragon"])
        .id();
    scenario.add_creature(P1, "Target", 2, 5);
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Red);

    let mut runner = scenario.build();
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Molten Exhale during upkeep");
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::PayCost { player: P0, kind: PayCostKind::Behold { .. }, choices, .. }
            if choices == &[dragon]
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![dragon],
        })
        .expect("reveal the Dragon to pay for flash");

    let snapshot = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == spell)
        .find_map(|entry| entry.ability()?.cost_paid_object.as_ref())
        .expect("paid behold");
    assert_eq!(snapshot.object_id, dragon);
    assert_eq!(snapshot.cost_origin, AdditionalCostOrigin::Printed);
}

#[test]
fn kicker_discard_cost_paid_object_has_kicker_origin() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pet = scenario
        .add_creature_to_hand(P0, "Dralnu's Pet", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
        })
        .from_oracle_text_with_keywords(
            &["Kicker"],
            "Kicker—{2}{B}, Discard a creature card. (You may pay {2}{B} and discard a creature card in addition to any other costs as you cast this spell.)\nIf this creature was kicked, it enters with flying and with X +1/+1 counters on it, where X is the discarded card's mana value.",
        )
        .id();
    let discarded = scenario
        .add_creature_to_hand(P0, "Discard Fodder", 2, 2)
        .id();
    let kept = scenario
        .add_creature_to_hand(P0, "Kept Creature", 1, 1)
        .id();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Blue);
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let mut runner = scenario.build();
    runner
        .act(GameAction::CastSpell {
            object_id: pet,
            card_id: runner.state().objects[&pet].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Dralnu's Pet");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("accept kicker");
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::PayCost { player: P0, kind: PayCostKind::Discard, choices, .. }
            if choices.len() == 2 && choices.contains(&discarded) && choices.contains(&kept)
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![discarded],
        })
        .expect("discard to pay kicker");

    let snapshot = runner.state().objects[&pet]
        .cast_cost_paid_object
        .as_ref()
        .expect("paid discard");
    assert_eq!(snapshot.object_id, discarded);
    assert_eq!(snapshot.cost_origin, AdditionalCostOrigin::Kicker);
}
