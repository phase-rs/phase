use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{AttackTargetChoicePurpose, CastPaymentMode, WaitingFor};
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

/// CR 509.4 + CR 506.3e: the production AI entry answers the added
/// blocking token's controller choice with one of the offered live attackers
/// and the engine seats that block.
#[test]
fn ai_chooses_a_legal_attacker_for_the_added_blocking_token() {
    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker_a = scenario.add_real_card(P1, "Yoked Ox", Zone::Battlefield, &db);
    let attacker_b = scenario.add_real_card(P1, "Phyrexian Walker", Zone::Battlefield, &db);
    let _allenal = scenario.add_real_card(P0, "Queen Allenal of Ruadach", Zone::Battlefield, &db);
    let mirror = scenario.add_real_card(P0, "Mirror Match", Zone::Hand, &db);
    let islands: Vec<_> = (0..6)
        .map(|_| scenario.add_basic_land(P0, engine::types::mana::ManaColor::Blue))
        .collect();
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (attacker_a, AttackTarget::Player(P0)),
            (attacker_b, AttackTarget::Player(P0)),
        ])
        .expect("P1 declares both attackers attacking P0");
    let mut declared_blockers = false;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } if !declared_blockers => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: Vec::new(),
                    })
                    .expect("P0 declares no blockers");
                declared_blockers = true;
            }
            WaitingFor::Priority { player }
                if player == P0 && runner.state().phase == Phase::DeclareBlockers =>
            {
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward P0's declare-blockers window");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order combat triggers");
            }
            other => panic!("unexpected prompt before P0's cast window: {other:?}"),
        }
    }
    for island in &islands {
        runner
            .act(GameAction::ActivateAbility {
                source_id: *island,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Island for blue mana");
    }
    let _outcome = runner.cast(mirror).resolve();
    let WaitingFor::EntryBlockingAttackerChoice {
        player,
        object_id,
        valid_attackers,
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the added Soldier's blocking choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(valid_attackers.len(), 2);

    let mut rng = SmallRng::seed_from_u64(42);
    let action = choose_action(runner.state(), P0, &AiConfig::default(), &mut rng)
        .expect("AI must answer the blocking attacker choice");
    let GameAction::ChooseTarget {
        target: Some(TargetRef::Object(attacker)),
    } = &action
    else {
        panic!("expected an object ChooseTarget for the blocking choice, got {action:?}");
    };
    let attacker = *attacker;
    assert!(
        valid_attackers.contains(&attacker),
        "AI picked an attacker the engine offered: {attacker:?}"
    );
    runner.act(action).expect("the AI blocking choice is legal");
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat remains active");
    assert_eq!(
        combat
            .blocker_to_attacker
            .get(&object_id)
            .and_then(|attackers| attackers.first()),
        Some(&attacker),
        "the AI's chosen attacker is the entrant's single block"
    );
}
