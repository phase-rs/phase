use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::PlayerActionKind;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);
const NOBLE_HERITAGE: &str = r#"Commander creatures you own have "When this creature enters and at the beginning of your upkeep, each player may put two +1/+1 counters on a creature they control. For each opponent who does, you gain protection from that player until your next turn." (You can't be targeted, dealt damage, or enchanted by anything controlled by that player.)"#;

#[test]
fn noble_heritage_skips_creatureless_opponent_and_records_acceptance() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::Untap);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Forest"]);
    }
    scenario.add_enchantment_from_oracle(P0, "Noble Heritage", NOBLE_HERITAGE);
    let commander = scenario
        .add_creature(P0, "Commander", 2, 2)
        .commander()
        .id();
    let chosen = scenario.add_creature(P1, "Chosen", 2, 2).id();
    let other = scenario.add_creature(P1, "Other", 2, 2).id();
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().stack.len(), 1);

    let mut offered = Vec::new();
    let mut chose = false;
    for _ in 0..32 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                assert_eq!(*source_id, commander);
                offered.push(*player);
                GameAction::DecideOptionalEffect {
                    accept: *player == P1,
                }
            }
            WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
                assert_eq!(*player, P1);
                assert_eq!(cards.len(), 2);
                assert!(cards.contains(&chosen) && cards.contains(&other));
                assert!(runner
                    .state()
                    .player_actions_this_way
                    .contains(&(P1, PlayerActionKind::AcceptedOptionalEffect,)));
                chose = true;
                GameAction::SelectCards {
                    cards: vec![chosen],
                }
            }
            other => panic!("unexpected Noble Heritage prompt: {other:?}"),
        };
        runner.act(action).expect("Noble Heritage action");
        assert!(!runner
            .state()
            .player_actions_this_way
            .contains(&(P2, PlayerActionKind::AcceptedOptionalEffect,)));
    }
    assert!(chose && runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&chosen]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&2)
    );
    assert_eq!(offered, [P0, P1]);
}
