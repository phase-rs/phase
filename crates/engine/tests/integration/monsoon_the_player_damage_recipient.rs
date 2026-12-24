//! Issue #11653: in a triggered ability, a bare "the player" damage recipient
//! names the player the trigger names. Monsoon's "the player" is the active
//! player of that end step, so the damage reaches whoever's Islands it tapped.
//!
//! https://github.com/phase-rs/phase/issues/11653

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const MONSOON: &str = "At the beginning of each player's end step, tap all untapped Islands that player controls and this enchantment deals X damage to the player, where X is the number of Islands tapped this way.";

fn card_db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

fn islands(scenario: &mut GameScenario, player: PlayerId) -> [ObjectId; 2] {
    [(); 2].map(|()| scenario.add_real_card(player, "Island", Zone::Battlefield, card_db()))
}

/// CR 603.2b + CR 608.2c + CR 120.3a: at its controller's end step, Monsoon
/// taps that player's two Islands and deals 2 damage to that player.
#[test]
fn monsoon_damages_its_controller_at_their_end_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Monsoon", MONSOON);
    islands(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.advance_to_phase(Phase::End);
    runner.advance_until_stack_empty();

    assert_eq!(runner.life(P0), 18);
    assert_eq!(runner.life(P1), 20);
}

/// CR 603.2b + CR 608.2c + CR 120.3a: at an opponent's end step, "the player"
/// is that opponent, not Monsoon's controller.
#[test]
fn monsoon_damages_the_opponent_at_the_opponents_end_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Monsoon", MONSOON);
    let opponent_islands = islands(&mut scenario, P1);
    scenario.with_library_top(P0, &["Library Card A", "Library Card B"]);
    scenario.with_library_top(P1, &["Library Card C", "Library Card D"]);
    let mut runner = scenario.build();

    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    runner.advance_to_phase(Phase::End);
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().active_player, P1);
    assert!(opponent_islands
        .iter()
        .all(|island| runner.state().objects[island].tapped));
    assert_eq!(runner.life(P1), 18);
    assert_eq!(runner.life(P0), 20);
}
