use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::process_triggers;
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const P2: PlayerId = PlayerId(2);
const DRAGON: &str = "Flying\nAt the beginning of your end step, exile the top card of each opponent's library. You may play those cards for as long as they remain exiled. If you cast a spell this way, you may spend mana as though it were mana of any color to cast it.\nWhenever a nonland permanent an opponent owns enters the battlefield under your control, they lose life equal to its mana value.";

fn enter_under_dragon_controller(runner: &mut GameRunner, entrant: ObjectId, dragon: ObjectId) {
    let mut events = Vec::new();
    assert!(!move_object_for_test(
        runner.state_mut(),
        ZoneMoveRequest::effect(entrant, Zone::Battlefield, dragon).under_control_of(P0),
        &mut events,
    ));
    assert_eq!(runner.state().objects[&entrant].controller, P0);
    process_triggers(runner.state_mut(), &events);
    runner.advance_to_priority_window();
}

/// CR 110.2 + CR 608.2h: the two entrants keep separate owners and characteristic reads.
#[test]
fn cz309_brainstealer_drains_each_entrant_owner_using_live_or_last_known_mana_value() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario
        .add_creature_from_oracle(P0, "Brainstealer Dragon", 6, 6, DRAGON)
        .id();
    let first = scenario
        .add_artifact_to_hand_from_oracle(P1, "First entrant", "")
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let second = scenario
        .add_artifact_to_hand_from_oracle(P2, "Second entrant", "")
        .with_mana_cost(ManaCost::generic(5))
        .id();
    let own = scenario
        .add_artifact_to_hand_from_oracle(P0, "Self-owned entrant", "")
        .with_mana_cost(ManaCost::generic(7))
        .id();
    let mut runner = scenario.build();
    enter_under_dragon_controller(&mut runner, first, dragon);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "first entrant queues a trigger without targeting"
    );
    enter_under_dragon_controller(&mut runner, second, dragon);
    assert_eq!(
        runner.state().stack.len(),
        2,
        "second entrant queues its own trigger"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.iter().all(|entry| entry
        .ability()
        .is_some_and(|ability| ability.targets.is_empty())));

    enter_under_dragon_controller(&mut runner, own, dragon);
    assert_eq!(
        runner.state().stack.len(),
        2,
        "self-owned entrants do not trigger"
    );

    // Vary the live reading independently of the arrival record.
    let live = runner.state_mut().objects.get_mut(&first).unwrap();
    live.mana_cost = ManaCost::generic(3);
    live.base_mana_cost = ManaCost::generic(3);
    let mut events = Vec::new();
    assert!(!move_object_for_test(
        runner.state_mut(),
        ZoneMoveRequest::effect(second, Zone::Graveyard, dragon),
        &mut events,
    ));
    assert_eq!(runner.state().objects[&second].zone, Zone::Graveyard);
    runner
        .state_mut()
        .objects
        .get_mut(&second)
        .unwrap()
        .mana_cost = ManaCost::generic(1);
    process_triggers(runner.state_mut(), &events);

    runner.resolve_top();
    assert_eq!(
        [runner.life(P0), runner.life(P1), runner.life(P2)],
        [20, 20, 15]
    );
    runner.resolve_top();
    assert_eq!(
        [runner.life(P0), runner.life(P1), runner.life(P2)],
        [20, 17, 15]
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}
