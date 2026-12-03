use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;

const FINALITY: &str = "You may put two +1/+1 counters on a creature you control. Then all creatures get -4/-4 until end of turn.";

#[test]
fn finality_without_a_recipient_still_reduces_all_creatures() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Forest"]);
    }
    let giant = scenario.add_creature(P1, "Giant", 5, 5).id();
    let beast = scenario.add_creature(P1, "Beast", 6, 6).id();
    let finality = scenario
        .add_spell_to_hand_from_oracle(P0, "Finality", false, FINALITY)
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Black, ManaCostShard::Green],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Black,
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .into_iter()
        .enumerate()
        .map(|(index, mana)| ManaUnit::new(mana, ObjectId(9000 + index as u64), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();
    runner.cast(finality).commit();
    assert_eq!(runner.state().stack.len(), 1);
    for _ in 0..16 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("Finality advances");
            }
            other => panic!("Finality with no creature should have no offer: {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty());
    for (id, expected) in [(giant, 1), (beast, 2)] {
        let creature = &runner.state().objects[&id];
        assert_eq!(
            (creature.power, creature.toughness),
            (Some(expected), Some(expected))
        );
    }
}
