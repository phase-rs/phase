//! Regression for issue #11582 — Deep Space 9: "When Deep Space 9 enters and
//! at the beginning of your upkeep, exile the top four cards of your library.
//! Put all permanent cards exiled this way onto the battlefield."
//!
//! The report: Deep Space 9 entered through Arcum Dagsson's library search and
//! exiled four cards, but none of the permanent cards among them entered the
//! battlefield. Both trigger halves share one effect chain — `ExileTop` then a
//! `ChangeZoneAll` over the "exiled this way" set narrowed to permanent cards —
//! so these tests drive each half through the production pipeline with the
//! real card records:
//!
//! - the reported path: Arcum Dagsson's activated ability puts Deep Space 9
//!   onto the battlefield, and its enters trigger resolves;
//! - the upkeep path, with a fixed library order so the card below the top
//!   four proves only four cards were exiled.
//!
//! CR references (verified against the Comprehensive Rules text):
//!   - CR 603.6a: enters-the-battlefield abilities trigger when a permanent
//!     enters, however it entered (here, from a library search).
//!   - CR 503.1a: "at the beginning of the upkeep" triggers go on the stack
//!     before the active player gets priority.
//!   - CR 701.13a: to exile an object, move it to the exile zone.
//!   - CR 608.2c: "this way" reads the cards the earlier instruction exiled.
//!   - CR 110.4a: a "permanent card" is an artifact, battle, creature,
//!     enchantment, land, or planeswalker card — an instant is not one.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// CR 603.6a + CR 608.2c + CR 110.4a: Deep Space 9 enters from Arcum
/// Dagsson's search; its enters trigger exiles the top four cards of the
/// shuffled library and puts every permanent card among them onto the
/// battlefield, leaving the instant in exile.
///
/// The library holds exactly four cards once Deep Space 9 is found, so all
/// four are exiled whatever order Arcum's shuffle leaves them in.
#[test]
fn deep_space_9_entering_from_arcum_dagsson_puts_exiled_permanents_onto_battlefield() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let arcum = scenario.add_real_card(P0, "Arcum Dagsson", Zone::Battlefield, db);
    let ornithopter = scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    let deep_space_9 = scenario.add_real_card(P0, "Deep Space 9", Zone::Library, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Library, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // Arcum has been under P0's control since the turn began (CR 302.6).
    runner
        .state_mut()
        .objects
        .get_mut(&arcum)
        .expect("Arcum Dagsson")
        .summoning_sick = false;

    // The search offers only Deep Space 9 (the lone noncreature artifact card).
    runner
        .activate(arcum, 0)
        .target_object(ornithopter)
        .accept_optional()
        .search_first_legal()
        .resolve();
    runner.advance_until_stack_empty();

    assert_eq!(
        zone_of(&runner, ornithopter),
        Zone::Graveyard,
        "reach guard: Arcum's controller sacrificed the targeted artifact creature"
    );
    assert_eq!(
        zone_of(&runner, deep_space_9),
        Zone::Battlefield,
        "reach guard: Arcum's search put Deep Space 9 onto the battlefield"
    );
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Deep Space 9's enters trigger resolved without a pending prompt, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        zone_of(&runner, bolt),
        Zone::Exile,
        "the enters trigger exiled the top four cards; the instant stays exiled"
    );
    for (name, id) in [
        ("Forest", forest),
        ("Grizzly Bears", bears),
        ("Sol Ring", sol_ring),
    ] {
        assert_eq!(
            zone_of(&runner, id),
            Zone::Battlefield,
            "{name}, a permanent card exiled this way, must be put onto the battlefield"
        );
        assert_eq!(
            runner.state().objects[&id].controller,
            P0,
            "{name} enters under Deep Space 9's controller"
        );
    }
}

/// CR 503.1a + CR 608.2c + CR 110.4a: at the beginning of P0's upkeep Deep
/// Space 9 exiles exactly the top four cards and puts the permanent cards
/// among them onto the battlefield. The fifth card stays in the library until
/// the draw step, and the instant stays in exile.
#[test]
fn deep_space_9_upkeep_trigger_puts_only_exiled_permanents_onto_battlefield() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.add_real_card(P0, "Deep Space 9", Zone::Battlefield, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Library, db);
    let fifth = scenario.add_real_card(P0, "Ornithopter", Zone::Library, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let state = runner.state_mut();
    // Library order, top (index 0) first; the fifth card is the one P0 draws
    // after the trigger resolves.
    state.players[0].library = [forest, bolt, bears, sol_ring, fifth].into_iter().collect();
    // Deep Space 9 was on the battlefield before this turn began.
    state.turn_number = 2;
    state.phase = Phase::Untap;
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };

    runner.auto_advance_to_main_phase();
    runner.advance_until_stack_empty();

    assert_eq!(
        zone_of(&runner, bolt),
        Zone::Exile,
        "the instant exiled this way is not a permanent card and stays in exile"
    );
    for (name, id) in [
        ("Forest", forest),
        ("Grizzly Bears", bears),
        ("Sol Ring", sol_ring),
    ] {
        assert_eq!(
            zone_of(&runner, id),
            Zone::Battlefield,
            "{name}, a permanent card exiled this way, must be put onto the battlefield"
        );
    }
    assert_eq!(
        zone_of(&runner, fifth),
        Zone::Hand,
        "only the top four cards are exiled; the fifth is drawn in the draw step"
    );
}
