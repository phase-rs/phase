use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const ORACLE: &str = "At the beginning of your upkeep, you may put a fungus counter on target nontoken creature.\nWhenever a creature with a fungus counter on it dies, create a 1/1 green Saproling creature token for each fungus counter on that creature.\nWhen this enchantment leaves the battlefield, remove all fungus counters from all creatures.";

fn saprolings(runner: &GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|object| {
            object.name == "Saproling Token"
                && object.is_token
                && object.zone == Zone::Battlefield
                && object.controller == P0
        })
        .count()
}

fn saprolings_from_deaths(copies: usize, fungus_counts: &[u32], expected: &[usize]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::White,
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .into_iter()
        .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect(),
    );
    for _ in 0..copies {
        scenario
            .add_enchantment_from_oracle(P0, "Sporogenesis", ORACLE)
            .with_mana_cost(parse_mtgjson_mana_cost("{3}{G}"));
    }
    let deaths: Vec<_> = fungus_counts
        .iter()
        .map(|&count| {
            let victim = scenario
                .add_creature(P0, "Fungus host", 2, 2)
                .with_plus_counters(1)
                .id();
            scenario.with_counter(victim, CounterType::Generic("fungus".into()), count);
            victim
        })
        .collect();
    let wrath = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Wrath of God",
            false,
            "Destroy all creatures. They can't be regenerated.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}{W}"))
        .id();

    let mut runner = scenario.build();
    runner.cast(wrath).commit();
    for _ in 0..8 {
        if deaths
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Graveyard)
        {
            break;
        }
        runner.pass_holding_team().unwrap();
    }
    assert!(deaths
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Graveyard));
    if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        assert_eq!(triggers.len(), expected.len());
        let order = (0..triggers.len()).collect();
        runner
            .act(engine::types::actions::GameAction::OrderTriggers { order })
            .unwrap();
    }
    assert_eq!(runner.state().stack.len(), expected.len());
    let mut deltas = Vec::new();
    for _ in expected {
        let before = saprolings(&runner);
        runner.resolve_top();
        deltas.push(saprolings(&runner) - before);
    }
    deltas.sort_unstable();
    assert_eq!(deltas, expected);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn sporogenesis_counts_only_fungus_counters() {
    saprolings_from_deaths(1, &[2], &[2]);
}

#[test]
fn two_sporogenesis_each_count_the_same_death() {
    saprolings_from_deaths(2, &[2], &[2, 2]);
}

#[test]
fn sporogenesis_reads_each_simultaneous_deaths_counter_snapshot() {
    saprolings_from_deaths(1, &[2, 3], &[2, 3]);
}
