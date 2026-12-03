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

#[test]
fn lilianas_scrounger_triggers_with_or_without_an_eligible_planeswalker() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::counter::CounterType;
    use engine::types::zones::Zone;

    let db = crate::support::shared_card_db().expect("Liliana of the Veil fixture");
    for has_liliana in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PostCombatMain);
        let scrounger = scenario
            .add_creature_from_oracle(
                P0,
                "Liliana's Scrounger",
                3,
                2,
                "At the beginning of each end step, if a creature died this turn, you may put a loyalty counter on a Liliana planeswalker you control.",
            )
            .id();
        let liliana = has_liliana
            .then(|| scenario.add_real_card(P0, "Liliana of the Veil", Zone::Battlefield, db));
        let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            [ManaType::Black, ManaType::Black, ManaType::Colorless]
                .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
                .to_vec(),
        );

        let mut runner = scenario.build();
        let outcome = runner.cast(murder).target_objects(&[bear]).resolve();
        outcome.assert_zone(&[bear], Zone::Graveyard);
        runner.advance_to_end_step();
        assert_eq!(runner.state().phase, Phase::End);
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(runner.state().stack[0].source_id, scrounger);
        runner.resolve_top();
        if let Some(liliana) = liliana {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, source_id, .. }
                    if source_id == scrounger
            ));
            let before = runner.state().objects[&liliana].counters[&CounterType::Loyalty];
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .unwrap();
            assert_eq!(
                runner.state().objects[&liliana].counters[&CounterType::Loyalty],
                before + 1
            );
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}
