use engine::game::combat::{has_cant_be_blocked_static, AttackTarget};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

#[test]
fn dimir_keyrune_unblockable_animation_expires_after_cleanup() {
    let db = crate::support::shared_card_db().expect("load integration card fixtures");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let keyrune = scenario
        .add_artifact_from_oracle(
            P0,
            "Dimir Keyrune",
            "{T}: Add {U} or {B}.\n{U}{B}: This artifact becomes a 2/2 blue and black Horror artifact creature until end of turn and can't be blocked this turn.",
        )
        .id();
    let attacker = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let blocker = scenario.add_real_card(P1, "Hill Giant", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    scenario.with_mana_pool(
        P0,
        [ManaType::Blue, ManaType::Black]
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .to_vec(),
    );
    let mut runner = scenario.build();

    let outcome = runner.activate(keyrune, 1).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(outcome.state().stack.is_empty());
    let animated = &runner.state().objects[&keyrune];
    assert!(animated.card_types.core_types.contains(&CoreType::Creature));
    assert_eq!(
        (
            animated.power(Reader::Outside),
            animated.toughness(Reader::Outside)
        ),
        (Some(2), Some(2))
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (keyrune, AttackTarget::Player(P1)),
            (attacker, AttackTarget::Player(P1)),
        ])
        .expect("declare both attackers");
    runner.pass_both_players();
    let WaitingFor::DeclareBlockers {
        player: P1,
        valid_blocker_ids,
        valid_block_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the defending player's blocker prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(valid_blocker_ids.contains(&blocker));
    assert!(valid_block_targets[&blocker].contains(&attacker));

    // CR 509.1b: The declaration obeys the restriction only when blocking
    // the other attacker.
    let rejected = runner.act(GameAction::DeclareBlockers {
        assignments: vec![(blocker, keyrune)],
    });
    assert!(rejected.is_err(), "blocking the Keyrune should be rejected");
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(blocker, attacker)],
        })
        .expect("the same blocker can block the other attacker");
    assert!(has_cant_be_blocked_static(runner.state(), keyrune));

    let original_turn = runner.state().turn_number;
    for _ in 0..20 {
        if runner.state().phase == Phase::Upkeep {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority through the rest of the turn");
    }
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().turn_number, original_turn + 1);
    // CR 514.2: Both continuous effects end in cleanup.
    assert!(!has_cant_be_blocked_static(runner.state(), keyrune));
    assert!(!runner.state().objects[&keyrune]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
}
