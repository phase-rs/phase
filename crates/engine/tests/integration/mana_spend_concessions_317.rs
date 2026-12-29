use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::mana_sources::{
    activatable_land_mana_options, activatable_mana_source_selections,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, ManaChoice, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

fn add_chimes(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(
            P0,
            "Victory Chimes",
            "Untap this artifact during each other player's untap step.\n{T}: A player of your choice adds {C}.",
        )
        .id()
}

fn activate_chimes(runner: &mut GameRunner, chimes: ObjectId, recipient: PlayerId) {
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == chimes)
        .expect("Chimes has an explicit mana source selection");
    runner
        .act(GameAction::ActivateManaSource { selection })
        .unwrap();
    choose_mana_recipient(runner, recipient);
}

fn choose_mana_recipient(runner: &mut GameRunner, recipient: PlayerId) {
    let WaitingFor::NamedChoice {
        player, options, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected recipient choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(options, &["0".to_owned(), "1".to_owned()]);
    runner
        .act(GameAction::ChooseOption {
            choice: recipient.0.to_string(),
        })
        .unwrap();
}

#[test]
fn valleymaker_sacrifices_a_tapped_forest_to_fund_shimmering_grotto_and_cast_bolt() {
    cast_bolt_with_valleymaker(None);
}

#[test]
fn valleymaker_castability_probe_defers_blood_artist_until_bolt_is_paid() {
    cast_bolt_with_valleymaker(Some("Dryad Arbor"));
}

fn cast_bolt_with_valleymaker(creature_forest: Option<&str>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let valleymaker = add_valleymaker(&mut scenario);
    let (forest, artist) = if let Some(name) = creature_forest {
        let db = CardDatabase::from_integration_fixture().unwrap();
        let forest = scenario.add_real_card(P0, name, Zone::Battlefield, &db);
        (forest, Some(add_blood_artist(&mut scenario)))
    } else {
        (scenario.add_basic_land(P0, ManaColor::Green), None)
    };
    let grotto = scenario
        .add_land_from_oracle(
            P0,
            "Shimmering Grotto",
            "{T}: Add {C}.\n{1}, {T}: Add one mana of any color.",
        )
        .id();
    let bolt = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .with_color(vec![ManaColor::Red])
        .id();
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&forest).unwrap().tapped = true;
    assert!(runner.state().players[0].mana_pool.is_empty());
    let cast = legal_actions(runner.state())
        .into_iter()
        .find(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == bolt))
        .expect("sacrificing the tapped Forest funds Grotto's red mana");
    runner.act(cast).unwrap();
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));

    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == valleymaker)
        .expect("Valleymaker has a mana source selection");
    runner
        .act(GameAction::ActivateManaSource { selection })
        .unwrap();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::PayCost {
            player: P0,
            kind: PayCostKind::Sacrifice,
            choices,
            count: 1,
            ..
        } if choices == &[forest]
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .unwrap();
    assert_eq!(runner.state().objects[&forest].zone, Zone::Graveyard);
    choose_mana_recipient(&mut runner, P0);

    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| {
            selection.source.object_id == grotto && selection.ability_index == Some(1)
        })
        .expect("Valleymaker's green funds Grotto's filter ability");
    runner
        .act(GameAction::ActivateManaSource { selection })
        .unwrap();
    if let WaitingFor::PayManaAbilityMana { options, .. } = &runner.state().waiting_for {
        let payment = vec![ManaType::Green];
        assert!(options.contains(&payment));
        runner
            .act(GameAction::PayManaAbilityMana { payment })
            .unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let life = runner.state().players[1].life;
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Stack);
    if let Some(artist) = artist {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection {
                player: P0,
                source_id: Some(source),
                ..
            } if source == artist
        ));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .unwrap();
        assert_eq!(runner.state().stack.len(), 2);
        assert_eq!(runner.state().stack.last().unwrap().source_id, artist);
    }
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().players[1].life,
        life - 3 - i32::from(artist.is_some())
    );
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn add_ashaya(scenario: &mut GameScenario) {
    scenario.add_creature_from_oracle(
        P0,
        "Ashaya, Soul of the Wild",
        0,
        0,
        "Ashaya's power and toughness are each equal to the number of lands you control.\nNontoken creatures you control are Forest lands in addition to their other types. (They're still affected by summoning sickness.)",
    );
}

fn add_valleymaker(scenario: &mut GameScenario) -> ObjectId {
    scenario.add_creature_from_oracle(
        P0,
        "Valleymaker",
        5,
        5,
        "{T}, Sacrifice a Mountain: This creature deals 3 damage to target creature.\n{T}, Sacrifice a Forest: Choose a player. That player adds {G}{G}{G}.",
    ).id()
}

fn add_blood_artist(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(
            P0,
            "Blood Artist",
            0,
            1,
            "Whenever this creature or another creature dies, target player loses 1 life and you gain 1 life.",
        )
        .id()
}

fn add_blood_artists(scenario: &mut GameScenario) -> [ObjectId; 2] {
    std::array::from_fn(|_| add_blood_artist(scenario))
}

fn finish_blood_artist_placement(runner: &mut GameRunner, artists: [ObjectId; 2]) {
    if let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for {
        assert_eq!(*player, P0);
        assert_eq!(triggers.len(), artists.len());
        for artist in artists {
            assert_eq!(
                triggers
                    .iter()
                    .filter(|trigger| trigger.source_id == artist)
                    .count(),
                1
            );
        }
        runner
            .act(GameAction::OrderTriggers { order: vec![1, 0] })
            .unwrap();
    }

    // The ordering boundary may auto-order identical copies. Both still
    // require a target before their placement can finish.
    let mut prompted = Vec::new();
    for _ in artists {
        let WaitingFor::TriggerTargetSelection {
            player: P0,
            source_id: Some(artist),
            ..
        } = runner.state().waiting_for
        else {
            panic!("expected a Blood Artist target prompt");
        };
        prompted.push(artist);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .unwrap();
    }
    assert_eq!(runner.state().stack.len(), artists.len());
    for artist in artists {
        assert_eq!(prompted.iter().filter(|&&id| id == artist).count(), 1);
        assert_eq!(
            runner
                .state()
                .stack
                .iter()
                .filter(|entry| entry.source_id == artist)
                .count(),
            1
        );
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

#[test]
fn chosen_player_mana_from_a_two_color_source_pays_experiment_five() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_valleymaker(&mut scenario);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let marvin = scenario
        .add_creature_from_oracle(
            P0,
            "Marvin, Murderous Mimic",
            2,
            2,
            "Marvin has all activated abilities of creatures you control that don't have the same name as this creature.",
        )
        .id();
    scenario.add_creature_from_oracle(P0, "Iron Myr", 1, 1, "{T}: Add {R}.");
    let experiment = scenario
        .add_creature_from_oracle(
            P0,
            "Experiment Five",
            1,
            1,
            "{1}{Z}: Put a +1/+2 counter on Experiment Five. ({Z} is paid with one mana from any source that could produce two or more colors of mana.)",
        )
        .id();
    let mut runner = scenario.build();
    engine::game::layers::flush_layers(runner.state_mut());

    let ability_index = runner.state().objects[&marvin]
        .abilities
        .iter()
        .position(|ability| {
            ability
                .description
                .as_deref()
                .is_some_and(|description| description.contains("Sacrifice a Forest"))
        })
        .expect("Marvin borrows Valleymaker's mana ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: marvin,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::PayCost { player: P0, choices, .. } if choices.contains(&forest))
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .unwrap();
    assert_eq!(runner.state().objects[&forest].zone, Zone::Graveyard);
    choose_mana_recipient(&mut runner, P0);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .units()
            .map(|unit| (unit.source_id, unit.color))
            .collect::<Vec<_>>(),
        [(marvin, ManaType::Green); 3]
    );

    runner
        .activate(experiment, 0)
        .resolve()
        .assert_power_toughness(experiment, 2, 3);
    assert_eq!(runner.state().players[0].mana_pool.units().count(), 1);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

#[test]
fn contamination_prevents_shimmering_grotto_from_paying_z() {
    for contaminated in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        if contaminated {
            scenario.add_enchantment_from_oracle(
                P0,
                "Contamination",
                "At the beginning of your upkeep, sacrifice this enchantment unless you sacrifice a creature.\nIf a land is tapped for mana, it produces {B} instead of any other type and amount.",
            );
        }
        let grottos: [ObjectId; 2] = std::array::from_fn(|_| {
            scenario
                .add_land_from_oracle(
                    P0,
                    "Shimmering Grotto",
                    "{T}: Add {C}.\n{1}, {T}: Add one mana of any color.",
                )
                .id()
        });
        let experiment = scenario
            .add_creature_from_oracle(
                P0,
                "Experiment Five",
                1,
                1,
                "{1}{Z}: Put a +1/+2 counter on Experiment Five. ({Z} is paid with one mana from any source that could produce two or more colors of mana.)",
            )
            .id();
        let mut runner = scenario.build();

        for grotto in grottos {
            let selection = activatable_mana_source_selections(runner.state(), P0)
                .into_iter()
                .find(|selection| {
                    selection.source.object_id == grotto && selection.ability_index == Some(0)
                })
                .expect("Grotto's free tap ability is offered");
            runner
                .act(GameAction::TapLandForMana {
                    selection,
                    payment_mode: CastPaymentMode::Auto,
                })
                .unwrap();
        }
        let mana_type = if contaminated {
            ManaType::Black
        } else {
            ManaType::Colorless
        };
        let pool = runner.state().players[0].mana_pool.clone();
        assert_eq!(
            pool.units()
                .map(|unit| (unit.source_id, unit.color))
                .collect::<Vec<_>>(),
            grottos.map(|source| (source, mana_type))
        );
        assert_eq!(
            legal_actions(runner.state()).iter().any(|action| matches!(
                action,
                GameAction::ActivateAbility { source_id, ability_index: 0, .. }
                    if *source_id == experiment
            )),
            !contaminated
        );
        if contaminated {
            assert!(runner
                .act(GameAction::ActivateAbility {
                    source_id: experiment,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .is_err());
            assert_eq!(runner.state().players[0].mana_pool, pool);
            assert!(runner.state().stack.is_empty());
        } else {
            runner
                .activate(experiment, 0)
                .resolve()
                .assert_power_toughness(experiment, 2, 3);
        }
    }
}

/// The activation boundary now withdraws the Forest tap's undo at the paid
/// {2}, {Q} activation, so the final refusal no longer isolates the
/// recipient-choice revoke in `mana_abilities`, which is redundant with it.
#[test]
fn paid_mana_activation_withdraws_an_earlier_tap_undo_from_the_same_source() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Ashaya supplies Marvin's reversible Forest tap. Marvin borrows Pili-Pala's
    // untap-for-mana ability and Valleymaker's recipient ability.
    add_ashaya(&mut scenario);
    add_valleymaker(&mut scenario);
    scenario.add_creature_from_oracle(
        P0,
        "Pili-Pala",
        1,
        1,
        "Flying\n{2}, {Q}: Add one mana of any color. ({Q} is the untap symbol.)",
    );
    let marvin = scenario
        .add_creature_from_oracle(
            P0,
            "Marvin, Murderous Mimic",
            2,
            2,
            "Marvin has all activated abilities of creatures you control that don't have the same name as this creature.",
        )
        .id();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let ring = scenario
        .add_artifact_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.")
        .id();
    let mut runner = scenario.build();
    engine::game::layers::flush_layers(runner.state_mut());

    runner
        .act(GameAction::ActivateAbility {
            source_id: ring,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    let tap = activatable_land_mana_options(runner.state(), marvin, P0)
        .into_iter()
        .find(|row| row.mana_type == ManaType::Green)
        .expect("Ashaya gives Marvin the intrinsic Forest mana ability");
    runner
        .act(GameAction::TapLandForMana {
            selection: tap.semantic_selection(runner.state()).unwrap(),
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(runner.state().objects[&marvin].tapped);
    let mut undo_witness = GameRunner::from_state(runner.state().clone());
    undo_witness
        .act(GameAction::UntapLandForMana { object_id: marvin })
        .expect("the first tap has a live undo");
    assert!(!undo_witness.state().objects[&marvin].tapped);
    assert_eq!(undo_witness.state().players[0].mana_pool.units().count(), 2);
    assert!(undo_witness.state().players[0]
        .mana_pool
        .units()
        .all(|unit| unit.source_id == ring));

    let borrowed_ability = |runner: &GameRunner, text: &str| {
        runner.state().objects[&marvin]
            .abilities
            .iter()
            .position(|ability| {
                ability
                    .description
                    .as_deref()
                    .is_some_and(|description| description.contains(text))
            })
            .expect("Marvin has the borrowed mana ability")
    };
    let untap = borrowed_ability(&runner, "{2}, {Q}");
    runner
        .act(GameAction::ActivateAbility {
            source_id: marvin,
            ability_index: untap,
            payment_mode: CastPaymentMode::Manual,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaAbilityManaPayment { player: P0, .. }
    ));
    let ring_pips: Vec<_> = runner.state().players[0]
        .mana_pool
        .units()
        .filter(|unit| unit.source_id == ring)
        .map(|unit| unit.pip_id)
        .collect();
    assert_eq!(ring_pips.len(), 2);
    for pip_id in ring_pips {
        runner.act(GameAction::SpendPoolMana { pip_id }).unwrap();
    }
    runner.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        })
        .unwrap();
    assert!(!runner.state().objects[&marvin].tapped);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    // CR 605.3b: the paid {2}, {Q} activation of the same source withdraws the
    // Forest tap's undo; the undo would remove the {U} it made (PR #12992 F1).
    assert!(
        !runner
            .state()
            .lands_tapped_for_mana
            .get(&P0)
            .is_some_and(|taps| taps.contains(&marvin)),
        "the paid activation withdraws the Forest tap's undo"
    );

    let recipient = borrowed_ability(&runner, "Sacrifice a Forest");
    runner
        .act(GameAction::ActivateAbility {
            source_id: marvin,
            ability_index: recipient,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::PayCost { choices, .. } if choices.contains(&forest))
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .unwrap();
    choose_mana_recipient(&mut runner, P1);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    let pools = |runner: &GameRunner| {
        runner
            .state()
            .players
            .iter()
            .map(|player| {
                player
                    .mana_pool
                    .units()
                    .map(|unit| (unit.pip_id, unit))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    let before = pools(&runner);
    assert_eq!(
        before
            .iter()
            .map(|pool| pool
                .iter()
                .map(|(_, unit)| (unit.source_id, unit.color))
                .collect::<Vec<_>>())
            .collect::<Vec<_>>(),
        [
            vec![(marvin, ManaType::Green), (marvin, ManaType::Blue)],
            vec![(marvin, ManaType::Green); 3]
        ]
    );
    assert!(
        runner
            .act(GameAction::UntapLandForMana { object_id: marvin })
            .is_err(),
        "the withdrawn undo stays refused after the recipient activation"
    );
    assert!(runner.state().objects[&marvin].tapped);
    assert_eq!(pools(&runner), before);
}

#[test]
fn victory_chimes_funds_shimmering_grotto_to_cast_lightning_bolt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let chimes = add_chimes(&mut scenario);
    let grotto = scenario
        .add_land_from_oracle(
            P0,
            "Shimmering Grotto",
            "{T}: Add {C}.\n{1}, {T}: Add one mana of any color.",
        )
        .id();
    let bolt = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .with_color(vec![ManaColor::Red])
        .id();
    let mut runner = scenario.build();
    assert!(runner.state().players[0].mana_pool.is_empty());
    let cast = legal_actions(runner.state())
        .into_iter()
        .find(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == bolt))
        .expect("the Chimes-to-Grotto route makes Bolt castable");
    runner.act(cast).unwrap();
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    activate_chimes(&mut runner, chimes, P0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| {
            selection.source.object_id == grotto && selection.ability_index == Some(1)
        })
        .expect("the Chimes mana funds Grotto's filter ability");
    runner
        .act(GameAction::ActivateManaSource { selection })
        .unwrap();
    if let WaitingFor::PayManaAbilityMana { options, .. } = &runner.state().waiting_for {
        let payment = vec![ManaType::Colorless];
        assert!(options.contains(&payment));
        runner
            .act(GameAction::PayManaAbilityMana { payment })
            .unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let pool = &runner.state().players[0].mana_pool;
    assert_eq!(
        pool.units()
            .map(|unit| (unit.source_id, unit.color))
            .collect::<Vec<_>>(),
        [(grotto, ManaType::Red)]
    );
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Stack);
    let life = runner.state().players[1].life;
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[1].life, life - 3);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert!(runner.state().players[0].mana_pool.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn ashaya_land_valleymaker_offers_its_printed_recipient_choice() {
    assert_ashaya_valleymaker_recipient_choice(false);
}

#[test]
fn ashaya_valleymaker_recipient_choice_keeps_its_sacrificed_source_identity() {
    assert_ashaya_valleymaker_recipient_choice(true);
}

fn assert_ashaya_valleymaker_recipient_choice(sacrifice_source: bool) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_ashaya(&mut scenario);
    let valleymaker = add_valleymaker(&mut scenario);
    let artists = add_blood_artists(&mut scenario);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    engine::game::layers::flush_layers(runner.state_mut());
    assert!(runner.state().objects[&valleymaker]
        .card_types
        .core_types
        .contains(&CoreType::Land));
    let tap_rows = activatable_land_mana_options(runner.state(), valleymaker, P0);
    assert!(tap_rows.iter().any(|row| row.mana_type == ManaType::Green));
    assert!(tap_rows.iter().all(|row| row.ability_index != Some(1)));
    let source_incarnation = runner.state().objects[&valleymaker].incarnation;
    let sacrificed = if sacrifice_source { valleymaker } else { bears };
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| {
            selection.source.object_id == valleymaker && selection.ability_index == Some(1)
        })
        .expect("the printed ability has an explicit selection even on a land");
    runner
        .act(GameAction::ActivateManaSource { selection })
        .unwrap();
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::PayCost { player: P0, choices, .. } if choices.contains(&sacrificed))
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![sacrificed],
        })
        .unwrap();
    assert_eq!(runner.state().objects[&sacrificed].zone, Zone::Graveyard);
    if sacrifice_source {
        assert_ne!(
            runner.state().objects[&valleymaker].incarnation,
            source_incarnation
        );
    } else {
        assert!(runner.state().objects[&valleymaker].tapped);
    }
    let WaitingFor::NamedChoice {
        source: Some(source),
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a source-bound mana recipient prompt");
    };
    assert_eq!(source.prompt.identity.reference.object_id, valleymaker);
    assert_eq!(
        source.prompt.identity.reference.incarnation,
        source_incarnation
    );
    assert_eq!(source.prompt.identity.expected_zone, Zone::Battlefield);
    // CR 605.3b + CR 603.3b: Finish choosing and adding mana before ordering
    // the triggered abilities from paying the activation cost.
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().players[1].mana_pool.is_empty());
    choose_mana_recipient(&mut runner, P1);
    assert!(runner.state().players[0].mana_pool.is_empty());
    assert_eq!(
        runner.state().players[1]
            .mana_pool
            .units()
            .map(|unit| (unit.source_id, unit.color))
            .collect::<Vec<_>>(),
        [(valleymaker, ManaType::Green); 3]
    );
    finish_blood_artist_placement(&mut runner, artists);
}

#[test]
fn wild_cantor_adds_its_chosen_color_before_its_death_triggers_are_ordered() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let artists = add_blood_artists(&mut scenario);
    let cantor = scenario.add_creature_from_oracle(
        P0,
        "Wild Cantor",
        1,
        1,
        "({R/G} can be paid with either {R} or {G}.)\nSacrifice this creature: Add one mana of any color.",
    ).id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: cantor,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert_eq!(runner.state().objects[&cantor].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().players[0].mana_pool.is_empty());
    // CR 605.3b + CR 608.2d + CR 603.3: The color choice is part of
    // resolution, which must finish before ordinary triggers go on the stack.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        })
        .unwrap();
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .units()
            .map(|unit| (unit.source_id, unit.color))
            .collect::<Vec<_>>(),
        [(cantor, ManaType::Blue)]
    );
    finish_blood_artist_placement(&mut runner, artists);
}

#[test]
fn mycosynth_lattice_lets_opponent_pay_colored_spell_and_activation_costs() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_artifact_from_oracle(
        P0,
        "Mycosynth Lattice",
        "All permanents are artifacts in addition to their other types.\nAll cards that aren't on the battlefield, spells, and permanents are colorless.\nPlayers may spend mana as though it were mana of any color.",
    );
    let bolt = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .with_color(vec![ManaColor::Red])
        .id();
    let dragon = scenario
        .add_creature_from_oracle(
            P1,
            "Shivan Dragon",
            5,
            5,
            "Flying\n{R}: This creature gets +1/+0 until end of turn.",
        )
        .id();
    let shrieker = scenario
        .add_creature_from_oracle(P1, "Kozilek's Shrieker", 3, 2, "Devoid (This card has no color.)\n{C}: This creature gets +1/+0 and gains menace until end of turn. (It can't be blocked except by two or more creatures. {C} represents colorless mana.)")
        .id();
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Green, forest, false, vec![]); 3],
    );
    let mut runner = scenario.build();

    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );

    // CR 609.4b: Colorless Lightning Bolt still costs {R}, which the opponent
    // can pay with green mana while the Lattice is on the battlefield.
    let cast = runner.cast(bolt).target_player(P0).commit();
    assert_eq!(cast.state().objects[&bolt].zone, Zone::Stack);
    assert!(cast.state().objects[&bolt].color.is_empty());
    cast.resolve().assert_life_delta(P0, -3);
    assert_eq!(runner.state().players[1].mana_pool.units().count(), 2);

    runner.act(GameAction::PassPriority).unwrap();
    runner
        .activate(dragon, 0)
        .resolve()
        .assert_power_toughness(dragon, 6, 5);
    assert_eq!(runner.state().players[1].mana_pool.units().count(), 1);

    // CR 105.4 + CR 609.4b: “any color” does not let the same green mana pay {C}.
    runner.act(GameAction::PassPriority).unwrap();
    assert!(runner
        .act(GameAction::ActivateAbility {
            source_id: shrieker,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .is_err());
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().players[1].mana_pool.units().count(), 1);

    runner.state_mut().add_mana_to_pool(
        P1,
        ManaUnit::new(ManaType::Colorless, shrieker, false, vec![]),
    );
    runner
        .activate(shrieker, 0)
        .resolve()
        .assert_power_toughness(shrieker, 4, 2);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn chosen_player_mana_abilities_pay_costs_then_choose_without_using_stack() {
    for (is_chimes, selected_player) in [(true, P0), (true, P1), (false, P1)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let (source_id, ability_index, forest, mana, count) = if is_chimes {
            let chimes = scenario.add_artifact_from_oracle(
                P0,
                "Victory Chimes",
                "Untap this artifact during each other player's untap step.\n{T}: A player of your choice adds {C}.",
            ).id();
            (chimes, 0, None, ManaType::Colorless, 1)
        } else {
            let valleymaker = scenario.add_creature_from_oracle(
                P0,
                "Valleymaker",
                5,
                5,
                "{T}, Sacrifice a Mountain: This creature deals 3 damage to target creature.\n{T}, Sacrifice a Forest: Choose a player. That player adds {G}{G}{G}.",
            ).id();
            let forest = scenario.add_basic_land(P0, ManaColor::Green);
            (valleymaker, 1, Some(forest), ManaType::Green, 3)
        };
        let mut runner = scenario.build();
        runner
            .act(GameAction::ActivateAbility {
                source_id,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        if let Some(forest) = forest {
            if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![forest],
                    })
                    .unwrap();
            }
            assert_eq!(runner.state().objects[&forest].zone, Zone::Graveyard);
        }
        assert!(runner.state().objects[&source_id].tapped);
        let WaitingFor::NamedChoice {
            player, options, ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected immediate player choice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert_eq!(options, &["0".to_owned(), "1".to_owned()]);
        assert!(runner.state().stack.is_empty());
        assert!(runner
            .state()
            .players
            .iter()
            .all(|player| player.mana_pool.is_empty()));
        runner
            .act(GameAction::ChooseOption {
                choice: selected_player.0.to_string(),
            })
            .unwrap();
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        for player in &runner.state().players {
            let colors = player
                .mana_pool
                .units()
                .map(|unit| unit.color)
                .collect::<Vec<_>>();
            let expected = if player.id == selected_player {
                vec![mana; count]
            } else {
                vec![]
            };
            assert_eq!(colors, expected);
        }
    }
}

#[test]
fn chosen_player_mana_resumes_the_activation_payment_it_interrupted() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let chimes = scenario
        .add_artifact_from_oracle(
            P0,
            "Victory Chimes",
            "Untap this artifact during each other player's untap step.\n{T}: A player of your choice adds {C}.",
        )
        .id();
    let shrieker = scenario
        .add_creature_from_oracle(P0, "Kozilek's Shrieker", 3, 2, "Devoid (This card has no color.)\n{C}: This creature gets +1/+0 and gains menace until end of turn. (It can't be blocked except by two or more creatures. {C} represents colorless mana.)")
        .id();
    let mut runner = scenario.build();
    assert!(
        engine::game::mana_sources::activatable_mana_options(runner.state(), chimes, P0).is_empty(),
        "the payment planner cannot choose a mana recipient for the activator"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: shrieker,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    assert!(!runner.state().objects[&chimes].tapped);

    let selection =
        engine::game::mana_sources::activatable_mana_source_selections(runner.state(), P0)
            .into_iter()
            .find(|selection| selection.source.object_id == chimes)
            .expect("a player can activate Chimes while paying their own cost");
    runner
        .act(GameAction::ActivateManaSource { selection })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P0, .. }
    ));
    assert!(runner.state().stack.is_empty());
    let projected = engine::game::visibility::filter_state_for_viewer(runner.state(), P1);
    assert!(!projected.waiting_for.is_mana_ability_continuation());

    runner
        .act(GameAction::ChooseOption {
            choice: P0.0.to_string(),
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    assert_eq!(runner.state().players[0].mana_pool.units().count(), 1);
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        runner.state().objects[&shrieker].power(Reader::Outside),
        Some(4)
    );
    assert!(runner.state().players[0].mana_pool.is_empty());
}
