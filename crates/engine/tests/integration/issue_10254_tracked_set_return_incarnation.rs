//! Issue #10254: a plain tracked-set delayed return must ignore a card that left
//! exile and was exiled again before the trigger resolves (Disorder in the Court).
//!
//! Disorder in the Court: "Exile X target creatures, then investigate X times.
//! Return the exiled cards to the battlefield tapped under their owners' control
//! at the beginning of the next end step."
//!
//! CR 400.7: an object that moves from one zone to another becomes a new object.
//! CR 603.7c: a delayed triggered ability that refers to a particular object
//! won't affect it if it left the expected zone, including when it left and
//! returned — "it's a new object and thus won't be affected."
//!
//! So of two exiled creatures, the one left in exile returns tapped under its
//! owner's control (the positive reach guard), and the one that went exile →
//! graveyard → exile before the end step stays in exile.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::move_to_zone;
use engine::types::game_state::WaitingFor;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const LIBRARY: [&str; 4] = ["L1", "L2", "L3", "L4"];

/// CR 400.7 + CR 603.7c: the re-exiled card is a new object the delayed return
/// cannot find; the untouched exiled card still returns.
#[test]
fn issue_10254_disorder_in_the_court_return_skips_card_exiled_again() {
    let db = shared_card_db().expect("the committed integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    scenario.with_library_top(P1, &LIBRARY);
    let disorder = scenario.add_real_card(P0, "Disorder in the Court", Zone::Hand, db);
    // {X=2}{W}{U}
    for color in [
        ManaColor::White,
        ManaColor::Blue,
        ManaColor::White,
        ManaColor::Blue,
    ] {
        scenario.add_basic_land(P0, color);
    }
    let stays_exiled = scenario.add_vanilla(P1, 2, 2);
    let reexiled = scenario.add_vanilla(P1, 3, 3);
    let mut runner = scenario.build();

    let outcome = runner
        .cast(disorder)
        .x(2)
        .target_objects(&[stays_exiled, reexiled])
        .resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Disorder in the Court resolves, got {:?}",
        outcome.final_waiting_for()
    );
    outcome.assert_zone(&[stays_exiled, reexiled], Zone::Exile);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach: the end-step return is scheduled"
    );
    let resolve_turn = runner.state().turn_number;

    // The second card leaves exile and is exiled again: a new object (CR 400.7).
    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), reexiled, Zone::Graveyard, &mut events);
    move_to_zone(runner.state_mut(), reexiled, Zone::Exile, &mut events);
    assert_eq!(runner.state().objects[&reexiled].zone, Zone::Exile);

    // Stop upon first entering this turn's end step: neither exiled card has
    // returned early, and the delayed return trigger is on the stack.
    runner.advance_to_end_step();
    assert_eq!(
        runner.state().turn_number,
        resolve_turn,
        "the end step must be on the resolve turn (turn {resolve_turn})"
    );
    assert_eq!(
        runner.state().phase,
        Phase::End,
        "stopped on entry to the next end step"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: the delayed return trigger is on the stack upon entering the end step"
    );
    assert_eq!(
        runner.state().objects[&stays_exiled].zone,
        Zone::Exile,
        "neither creature returned before the end step"
    );
    assert_eq!(
        runner.state().objects[&reexiled].zone,
        Zone::Exile,
        "the re-exiled creature stayed in exile entering the end step"
    );

    // Resolve the delayed return trigger.
    runner.advance_until_stack_empty();
    assert!(runner.state().delayed_triggers.is_empty());
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().turn_number,
        resolve_turn,
        "the return completed during the next end step (turn {resolve_turn})"
    );
    assert_eq!(
        runner.state().phase,
        Phase::End,
        "the return fired at the end step"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "end-step return completes at Priority, got {:?}",
        runner.state().waiting_for
    );

    let state = runner.state();
    assert_eq!(
        state.objects[&stays_exiled].zone,
        Zone::Battlefield,
        "reach: the card still in exile is returned"
    );
    assert!(state.objects[&stays_exiled].tapped, "it returns tapped");
    assert_eq!(state.objects[&stays_exiled].controller, P1);
    assert_eq!(
        state.objects[&reexiled].zone,
        Zone::Exile,
        "CR 603.7c + CR 400.7: the card exiled again is a new object and stays in exile"
    );
}
