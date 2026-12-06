//! Issue #9096: Black Market's "At the beginning of your first main phase, add {B} for each
//! charge counter on this enchantment." must put the mana in the controller's pool.

use engine::game::scenario::GameScenario;
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::counter::CounterType;
use engine::types::mana::ManaType;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P0: PlayerId = PlayerId(0);

#[test]
fn black_market_adds_black_for_each_charge_counter_at_first_main() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    scenario.with_library_top(P0, &["Swamp", "Swamp"]);
    let db = crate::support::shared_card_db().expect("the committed card fixture loads");
    let market = scenario.add_real_card(P0, "Black Market", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&market)
        .unwrap()
        .counters
        .insert(CounterType::Generic("charge".to_string()), 7);

    runner.advance_to_phase(Phase::PreCombatMain);
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    // CR 106.4: the mana stays in the pool until the end of the phase.
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Black),
        7,
        "seven charge counters produce {{B}}{{B}}{{B}}{{B}}{{B}}{{B}}{{B}}"
    );
}

#[test]
fn black_market_counters_earned_from_real_deaths_feed_first_main_mana() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    scenario.with_library_top(P0, &["Swamp", "Swamp"]);
    let db = crate::support::shared_card_db().expect("the committed card fixture loads");
    let market = scenario.add_real_card(P0, "Black Market", Zone::Battlefield, db);
    let bears = [
        scenario.add_real_card(PlayerId(1), "Grizzly Bears", Zone::Battlefield, db),
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db),
    ];
    let mut runner = scenario.build();
    for id in bears {
        runner
            .state_mut()
            .objects
            .get_mut(&id)
            .unwrap()
            .damage_marked = 2;
    }
    runner.advance_to_phase(Phase::Draw);
    runner.advance_until_stack_empty();
    let charge = runner.state().objects[&market]
        .counters
        .get(&CounterType::Generic("charge".to_string()))
        .copied()
        .unwrap_or(0);
    assert_eq!(charge, 2, "each death put a charge counter");

    runner.advance_to_phase(Phase::PreCombatMain);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Black),
        2
    );
}
