//! phase-rs/phase#5907: "... instead only <subject> ..." (Kumena's Awakening, Golden Demise).
//!
//! The leading "only" was left on the override body, so Kumena's Awakening drew
//! nobody a card with the city's blessing and Golden Demise lost its subject.

use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const KUMENAS_AWAKENING: &str = "Ascend (If you control ten or more permanents, you get the city's blessing for the rest of the game.)\nAt the beginning of your upkeep, each player draws a card. If you have the city's blessing, instead only you draw a card.";

const GOLDEN_DEMISE: &str = "Ascend (If you control ten or more permanents, you get the city's blessing for the rest of the game.)\nAll creatures get -2/-2 until end of turn. If you have the city's blessing, instead only creatures your opponents control get -2/-2 until end of turn.";

const HULLBREACHER: &str = "Flash\nIf an opponent would draw a card except the first one they draw in each of their draw steps, instead you create a Treasure token. (It's an artifact with \"{T}, Sacrifice this token: Add one mana of any color.\")";

/// Three players with stocked libraries and empty hands, Kumena's Awakening on
/// `controller`'s battlefield, not yet in upkeep.
fn awakening_scenario(controller: PlayerId) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::Untap);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Island", "Island", "Island"]);
    }
    scenario
        .add_enchantment_from_oracle(controller, "Kumena's Awakening", KUMENAS_AWAKENING)
        .from_oracle_text_with_keywords(&["Ascend"], KUMENAS_AWAKENING);
    scenario
}

fn advance_to_trigger(runner: &mut GameRunner) {
    runner.advance_to_upkeep();
    assert_eq!(runner.state().stack.len(), 1, "upkeep trigger on the stack");
}

/// Resolve the upkeep trigger and return every seat's hand size, still in upkeep.
fn resolve_trigger(runner: &mut GameRunner) -> [usize; 3] {
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    [0, 1, 2].map(|seat| runner.state().players[seat].hand.len())
}

#[test]
fn blessed_controller_alone_draws() {
    let mut runner = awakening_scenario(P0).build();
    advance_to_trigger(&mut runner);
    // CR 608.2c: the blessing is read as the ability resolves.
    runner.state_mut().city_blessing.insert(P0);
    assert_eq!(resolve_trigger(&mut runner), [1, 0, 0]);
}

#[test]
fn only_draw_goes_to_the_controller_not_the_first_seat() {
    let mut runner = awakening_scenario(P1).build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.state_mut().city_blessing.insert(P1);
    advance_to_trigger(&mut runner);
    assert_eq!(resolve_trigger(&mut runner), [0, 1, 0]);
}

#[test]
fn an_opponents_blessing_does_not_replace_the_draw() {
    let mut runner = awakening_scenario(P0).build();
    runner.state_mut().city_blessing.insert(P1);
    advance_to_trigger(&mut runner);
    assert_eq!(resolve_trigger(&mut runner), [1, 1, 1]);
}

/// CR 608.2c + CR 614.1a: the draws create the controller's tenth permanent, and
/// the override's condition must not be read again afterwards.
#[test]
fn blessing_gained_during_the_draws_does_not_draw_again() {
    let mut scenario = awakening_scenario(P0);
    scenario
        .add_creature(P0, "Hullbreacher", 3, 2)
        .from_oracle_text_with_keywords(&["Flash"], HULLBREACHER);
    for _ in 0..7 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    advance_to_trigger(&mut runner);
    assert!(!runner.state().city_blessing.contains(&P0));

    assert_eq!(resolve_trigger(&mut runner), [1, 0, 0]);
    let treasures = runner
        .state()
        .objects
        .values()
        .filter(|o| o.zone == Zone::Battlefield && o.controller == P0 && o.name == "Treasure Token")
        .count();
    assert_eq!(treasures, 2);
    assert!(runner.state().city_blessing.contains(&P0));
}

/// Cast Golden Demise from P0 with `blessed` holding the city's blessing.
/// Returns the outcome and the creatures of P0, P1 and P2.
fn cast_golden_demise(blessed: PlayerId) -> (CastOutcome, [ObjectId; 3]) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Golden Demise", false, GOLDEN_DEMISE)
        .from_oracle_text_with_keywords(&["Ascend"], GOLDEN_DEMISE)
        .id();
    let creatures = [
        scenario.add_creature(P0, "Grizzly Bears", 2, 2).id(),
        scenario.add_creature(P1, "Grizzly Bears", 2, 2).id(),
        scenario.add_creature(P2, "Hill Giant", 3, 3).id(),
    ];
    let mut runner = scenario.build();
    runner.state_mut().city_blessing.insert(blessed);
    let outcome = runner.cast(spell).resolve();
    assert_eq!(outcome.zone_of(spell), Zone::Graveyard, "spell resolved");
    (outcome, creatures)
}

#[test]
fn blessed_golden_demise_shrinks_only_opponents_creatures() {
    let (outcome, [mine, bears, giant]) = cast_golden_demise(P0);
    assert_eq!(outcome.zone_of(mine), Zone::Battlefield);
    assert_eq!(outcome.power_toughness(mine), (2, 2));
    // CR 704.5f: toughness 0 or less puts the creature into its owner's graveyard.
    assert_eq!(outcome.zone_of(bears), Zone::Graveyard);
    assert_eq!(outcome.power_toughness(giant), (1, 1));
}

#[test]
fn golden_demise_without_the_blessing_shrinks_every_creature() {
    let (outcome, [mine, bears, giant]) = cast_golden_demise(P1);
    assert_eq!(outcome.zone_of(mine), Zone::Graveyard);
    assert_eq!(outcome.zone_of(bears), Zone::Graveyard);
    assert_eq!(outcome.power_toughness(giant), (1, 1));
}
