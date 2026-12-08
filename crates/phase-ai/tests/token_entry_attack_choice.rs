use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{AttackTargetChoicePurpose, WaitingFor};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use phase_ai::config::AiConfig;
use phase_ai::search::choose_action;
use rand::{rngs::SmallRng, SeedableRng};

#[test]
fn ai_chooses_ragavans_attack_target_and_completes_token_entry() {
    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let kari = scenario.add_real_card(P0, "Kari Zev, Skyship Raider", Zone::Battlefield, &db);

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(kari, AttackTarget::Player(P1))])
        .expect("declare Kari Zev attacking P1");
    runner.advance_until_stack_empty();
    let WaitingFor::EntryAttackTargetChoice {
        player: P0,
        object_id,
        valid_targets,
        purpose: AttackTargetChoicePurpose::EnterAttacking,
    } = &runner.state().waiting_for
    else {
        panic!("Ragavan must prompt the AI to choose a defender");
    };
    let ragavan = *object_id;
    assert_eq!(valid_targets.len(), 2);
    assert!(valid_targets.contains(&AttackTarget::Player(P1)));
    assert!(valid_targets.contains(&AttackTarget::Player(PlayerId(2))));

    let mut rng = SmallRng::seed_from_u64(42);
    let action = choose_action(runner.state(), P0, &AiConfig::default(), &mut rng)
        .expect("AI must answer the entry choice");
    let GameAction::ChooseEntryAttackTarget { target } = action else {
        panic!("expected an entry target choice, got {action:?}");
    };
    assert!(valid_targets.contains(&target));
    let result = runner.act(action).expect("the AI response is legal");
    assert!(
        result.events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, from: None, to: Zone::Battlefield, .. }
                if *object_id == ragavan
        )),
        "the continuation publishes Ragavan's entry"
    );

    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let token = &runner.state().objects[&ragavan];
    assert_eq!(token.zone, Zone::Battlefield);
    assert_eq!(token.name, "Ragavan");
    assert!(token.is_token && token.tapped);
    let attack = runner
        .state()
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .find(|attack| attack.object_id == ragavan)
        .expect("the continuation places Ragavan in combat");
    assert_eq!(attack.attack_target, target);
}
