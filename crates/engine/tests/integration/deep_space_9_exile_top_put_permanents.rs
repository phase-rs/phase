//! Regression for issue #11582 — Deep Space 9: "When Deep Space 9 enters and
//! at the beginning of your upkeep, exile the top four cards of your library.
//! Put all permanent cards exiled this way onto the battlefield."
//!
//! The report: Deep Space 9 entered through Arcum Dagsson's library search and
//! exiled four cards, but none of the permanent cards among them entered the
//! battlefield. Both triggers carry the same chain — `ExileTop` then a
//! `ChangeZoneAll` over the "exiled this way" tracked set filtered to permanent
//! cards linked as exiled by the source (`ExiledBySource`). That chain reads
//! cards the trigger itself linked during its own resolution, which a trigger's
//! linked-exile pile has included since #11475 (f05ff2faae) made it read a live
//! source's newer links; before that the pile was the empty snapshot taken when
//! the trigger was put on the stack. These tests drive the chain through the
//! production pipeline with the real card records:
//!
//! - the reported path: Arcum Dagsson's activated ability puts Deep Space 9
//!   onto the battlefield, and its enters trigger resolves;
//! - the upkeep path, with a fixed library order so the card below the top
//!   four proves only four cards were exiled;
//! - the upkeep path with Deep Space 9 gone before the trigger resolves, so the
//!   chain reads a source that changed zones. That branch reads the pile
//!   through the source's departure and already passed before #11475; it
//!   guards the other half of the same read.
//!
//! CR references (verified against the Comprehensive Rules text):
//!   - CR 603.6a: enters-the-battlefield abilities trigger when a permanent
//!     enters, however it entered (here, from a library search).
//!   - CR 503.1a: "at the beginning of the upkeep" triggers go on the stack
//!     before the active player gets priority.
//!   - CR 113.7a: a triggered ability on the stack exists independently of its
//!     source; removing the source doesn't affect it.
//!   - CR 701.13a: to exile an object, move it to the exile zone.
//!   - CR 608.2c: "this way" reads the cards the earlier instruction exiled.
//!   - CR 110.4a: a "permanent card" is an artifact, battle, creature,
//!     enchantment, land, or planeswalker card — an instant is not one.
//!   - CR 110.2a: an object an effect instructs a player to put onto the
//!     battlefield enters under that player's control.

use engine::database::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// CR 603.6a + CR 608.2c + CR 110.4a + CR 110.2a: Deep Space 9 enters from
/// Arcum Dagsson's search; its enters trigger exiles the top four cards of the
/// shuffled library and puts every permanent card among them onto the
/// battlefield under its controller's control, leaving the instant in exile.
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
    let anthem = scenario.add_real_card(P0, "Glorious Anthem", Zone::Library, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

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
        ("Glorious Anthem", anthem),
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

/// Deep Space 9 on P0's battlefield since before this turn, with P0's library
/// (top first) Forest, Lightning Bolt, Grizzly Bears, Sol Ring, then the
/// Ornithopter P0 draws after the upkeep trigger resolves, and a Shatter in
/// P0's hand. The game is staged at P0's untap step, so advancing reaches the
/// upkeep trigger.
struct UpkeepBoard {
    runner: GameRunner,
    deep_space_9: ObjectId,
    forest: ObjectId,
    bolt: ObjectId,
    bears: ObjectId,
    sol_ring: ObjectId,
    fifth: ObjectId,
    shatter: ObjectId,
}

fn upkeep_board(db: &CardDatabase) -> UpkeepBoard {
    let mut scenario = GameScenario::new();
    let deep_space_9 = scenario.add_real_card(P0, "Deep Space 9", Zone::Battlefield, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Library, db);
    let fifth = scenario.add_real_card(P0, "Ornithopter", Zone::Library, db);
    let shatter = scenario.add_real_card(P0, "Shatter", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let state = runner.state_mut();
    // Library order, top (index 0) first.
    state.players[0].library = [forest, bolt, bears, sol_ring, fifth].into_iter().collect();
    // Deep Space 9 was on the battlefield before this turn began.
    state.turn_number = 2;
    state.phase = Phase::Untap;
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };

    UpkeepBoard {
        runner,
        deep_space_9,
        forest,
        bolt,
        bears,
        sol_ring,
        fifth,
        shatter,
    }
}

/// CR 608.2c + CR 110.4a: the upkeep trigger exiled the top four cards and put
/// the three permanent cards among them onto the battlefield; the instant
/// stays in exile.
fn assert_top_four_resolved(board: &UpkeepBoard) {
    let runner = &board.runner;
    assert_eq!(
        zone_of(runner, board.bolt),
        Zone::Exile,
        "the instant exiled this way is not a permanent card and stays in exile"
    );
    for (name, id) in [
        ("Forest", board.forest),
        ("Grizzly Bears", board.bears),
        ("Sol Ring", board.sol_ring),
    ] {
        assert_eq!(
            zone_of(runner, id),
            Zone::Battlefield,
            "{name}, a permanent card exiled this way, must be put onto the battlefield"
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
    let mut board = upkeep_board(db);

    board.runner.auto_advance_to_main_phase();
    board.runner.advance_until_stack_empty();

    assert_top_four_resolved(&board);
    assert_eq!(
        zone_of(&board.runner, board.fifth),
        Zone::Hand,
        "only the top four cards are exiled; the fifth is drawn in the draw step"
    );
}

/// CR 113.7a + CR 608.2c + CR 110.4a: Shatter destroys Deep Space 9
/// while its upkeep trigger is on the stack. The trigger still resolves in
/// full: it exiles the top four cards and puts the permanent cards among them
/// onto the battlefield, though its source is no longer the object it was.
#[test]
fn deep_space_9_upkeep_trigger_resolves_after_deep_space_9_leaves() {
    let Some(db) = load_db() else {
        return;
    };
    let mut board = upkeep_board(db);

    board.runner.advance_to_upkeep();
    assert_eq!(
        board.runner.state().stack.len(),
        1,
        "reach guard: Deep Space 9's upkeep trigger is on the stack"
    );
    // P0 holds priority with the trigger on the stack and destroys Deep Space
    // 9 with Shatter ("Destroy target artifact."), paid from a {1}{R} pool.
    for kind in [ManaType::Red, ManaType::Colorless] {
        let _ = board
            .runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(kind, ObjectId(0), false, vec![]));
    }
    board
        .runner
        .cast(board.shatter)
        .target_object(board.deep_space_9)
        .commit();
    board.runner.resolve_top();
    assert_eq!(
        zone_of(&board.runner, board.deep_space_9),
        Zone::Graveyard,
        "reach guard: Deep Space 9 left the battlefield before its trigger resolved"
    );
    board.runner.advance_until_stack_empty();

    assert_eq!(
        zone_of(&board.runner, board.fifth),
        Zone::Library,
        "reach guard: the trigger resolved in the upkeep, before the draw step"
    );
    assert_top_four_resolved(&board);
}
