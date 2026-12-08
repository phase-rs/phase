use engine::game::scenario::GameScenario;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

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
