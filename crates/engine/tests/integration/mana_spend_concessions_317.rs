use engine::ai_support::legal_actions;
use engine::game::mana_sources::{
    activatable_land_mana_options, activatable_mana_source_selections,
};
use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, ManaChoice, WaitingFor};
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
fn recipient_mana_activation_revokes_an_earlier_tap_undo_from_the_same_source() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // The untap cost lets the same land tap again without leaving the mana
    // activation window. Paying life prevents the untap ability from recording
    // an undo of its own.
    let land = scenario
        .add_land_from_oracle(
            P0,
            "Recipient Mana Land",
            "{T}: Add {G}.\n{Q}, Pay 1 life: Add {U}.\n{T}: A player of your choice adds {C}.",
        )
        .id();
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: land,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(runner.state().objects[&land].tapped);
    let mut undo_witness = GameRunner::from_state(runner.state().clone());
    undo_witness
        .act(GameAction::UntapLandForMana { object_id: land })
        .expect("the first tap has a live undo");
    assert!(!undo_witness.state().objects[&land].tapped);
    assert!(undo_witness.state().players[0].mana_pool.is_empty());

    runner
        .act(GameAction::ActivateAbility {
            source_id: land,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(!runner.state().objects[&land].tapped);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );

    runner
        .act(GameAction::ActivateAbility {
            source_id: land,
            ability_index: 2,
            payment_mode: CastPaymentMode::Auto,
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
            vec![(land, ManaType::Green), (land, ManaType::Blue)],
            vec![(land, ManaType::Colorless)]
        ]
    );
    assert!(
        runner
            .act(GameAction::UntapLandForMana { object_id: land })
            .is_err(),
        "the recipient activation must revoke the earlier tap undo"
    );
    assert!(runner.state().objects[&land].tapped);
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
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(
        P0,
        "Ashaya, Soul of the Wild",
        0,
        0,
        "Ashaya's power and toughness are each equal to the number of lands you control.\nNontoken creatures you control are Forest lands in addition to their other types. (They're still affected by summoning sickness.)",
    );
    let valleymaker = scenario.add_creature_from_oracle(
        P0,
        "Valleymaker",
        5,
        5,
        "{T}, Sacrifice a Mountain: This creature deals 3 damage to target creature.\n{T}, Sacrifice a Forest: Choose a player. That player adds {G}{G}{G}.",
    ).id();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    engine::game::layers::flush_layers(runner.state_mut());
    assert!(runner.state().objects[&valleymaker]
        .card_types
        .core_types
        .contains(&CoreType::Land));
    let tap_rows = activatable_land_mana_options(runner.state(), valleymaker, P0);
    assert!(tap_rows.iter().any(|row| row.mana_type == ManaType::Green));
    assert!(tap_rows.iter().all(|row| row.ability_index != Some(1)));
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
        matches!(&runner.state().waiting_for, WaitingFor::PayCost { player: P0, choices, .. } if choices.contains(&forest))
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .unwrap();
    assert_eq!(runner.state().objects[&forest].zone, Zone::Graveyard);
    assert!(runner.state().objects[&valleymaker].tapped);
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
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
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
    assert_eq!(runner.state().objects[&shrieker].power, Some(4));
    assert!(runner.state().players[0].mana_pool.is_empty());
}
