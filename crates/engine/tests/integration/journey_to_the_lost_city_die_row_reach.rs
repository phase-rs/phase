//! CR 706.3b + CR 608.2c: reach guard for Journey to the Lost City's `1—9` row.
//!
//! PR #11706 lets a search's found cards reach a later die roll's results-table
//! rows (Druid of the Emerald Grove). An earlier revision did that by teaching
//! the GENERIC producer predicate to look inside every inline branch, which made
//! Journey's top-four exile start publishing its cards to the rows. The `1—9`
//! row lowers "a land card from among those cards" to a mass move, so accepting
//! put EVERY exiled land onto the battlefield instead of one.
//!
//! The fix scoped the row reach to the search-choice publish site. This file
//! drives the printed card through its real upkeep trigger, with two lands among
//! the exiled cards, and pins that the row can never move both.
//!
//! "A land card from among those cards" now lowers to a one-card,
//! resolution-timed pick (CR 608.2c + CR 608.2d), and the roll no longer hands
//! its bound objects to a row that owns its own zone choice (CR 706.3a). Without
//! that row gate the one-card pick would inherit the exiled cards as targets
//! and move all of them, which this file's `<= 1` guard catches.
//!
//! RECORDED PRE-EXISTING DEFECT (same on `main`): the row's exile antecedent is
//! not visible to the row at all, so accepting moves NEITHER land. Correct play
//! is "exactly the chosen one". Fixing it needs the exile producer to publish
//! for the rows, which is not in this change's scope. When that lands, flip the
//! census below to expect the chosen land on the battlefield, deliberately.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameRng, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Verbatim Oracle text, including the printed em-dash result rows.
const JOURNEY_TO_THE_LOST_CITY: &str = "At the beginning of your upkeep, exile the top four cards of your library, then roll a d20.\n1\u{2014}9 | You may put a land card from among those cards onto the battlefield.\n10\u{2014}19 | Create a 2/2 green Wolf creature token, then put a +1/+1 counter on it for each creature card among those cards.\n20 | Put all permanent cards exiled with this enchantment onto the battlefield, then sacrifice it.";

struct JourneyRun {
    runner: GameRunner,
    face: Option<u8>,
    forest: ObjectId,
    plains: ObjectId,
    /// Whether an optional "you may" prompt surfaced and was answered.
    prompted: bool,
}

fn drive(seed: u64, accept: bool) -> JourneyRun {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    scenario.add_enchantment_from_oracle(P0, "Journey to the Lost City", JOURNEY_TO_THE_LOST_CITY);
    // Spare cards below the exiled four so the draw step that follows has a card.
    for _ in 0..3 {
        scenario.add_card_to_library_top(P0, "Spare Card");
    }
    let forest = scenario
        .add_land_to_library_top(P0, "Forest")
        .with_subtypes(vec!["Forest"])
        .id();
    let plains = scenario
        .add_land_to_library_top(P0, "Plains")
        .with_subtypes(vec!["Plains"])
        .id();
    scenario.add_card_to_library_top(P0, "Exiled Spare A");
    scenario.add_card_to_library_top(P0, "Exiled Spare B");

    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: Journey's upkeep trigger must be on the stack"
    );

    // Reset the RNG immediately before resolution so the seed -> face mapping
    // belongs to the documented seed rather than to setup activity.
    let state = runner.state_mut();
    state.rng_seed = seed;
    state.rng = GameRng::seed_from_u64(seed);

    let mut events: Vec<GameEvent> = Vec::new();
    for _ in 0..2 {
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }
    let mut prompted = false;
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ) {
        prompted = true;
        events.extend(
            runner
                .act(GameAction::DecideOptionalEffect { accept })
                .unwrap()
                .events,
        );
    }
    let face = events.iter().find_map(|event| match event {
        GameEvent::DieRolled {
            sides: 20,
            result: Some(result),
            ..
        } => Some(*result),
        _ => None,
    });
    JourneyRun {
        runner,
        face,
        forest,
        plains,
        prompted,
    }
}

fn low_band_run(accept: bool) -> JourneyRun {
    for seed in 1..=500 {
        let run = drive(seed, accept);
        if run.face.is_some_and(|face| (1..=9).contains(&face)) {
            return run;
        }
    }
    panic!("no seed in 1..=500 rolled the 1-9 band");
}

fn zone_of(run: &JourneyRun, id: ObjectId) -> Zone {
    run.runner.state().objects[&id].zone
}

#[test]
fn journey_low_band_never_puts_every_exiled_land_onto_the_battlefield() {
    for accept in [true, false] {
        let run = low_band_run(accept);
        // REACH GUARD: the trigger resolved through the 1-9 row with both lands
        // exiled first, so the census below describes the row, not a run that
        // never exiled anything.
        assert!(
            matches!(run.runner.state().waiting_for, WaitingFor::Priority { .. }),
            "the trigger must finish resolving, got {:?}",
            run.runner.state().waiting_for
        );
        assert!(run.runner.state().stack.is_empty());

        let on_battlefield = [run.forest, run.plains]
            .into_iter()
            .filter(|&id| zone_of(&run, id) == Zone::Battlefield)
            .count();
        // The F2 regression: "a land card" must never move both.
        assert!(
            on_battlefield <= 1,
            "accept={accept}: the 1-9 row put {on_battlefield} lands onto the battlefield"
        );
        // RECORDED PRE-EXISTING DEFECT (see module doc): the row cannot see its
        // exile antecedent, so neither land moves, as on `main`.
        assert_eq!(
            (zone_of(&run, run.forest), zone_of(&run, run.plains)),
            (Zone::Exile, Zone::Exile),
            "accept={accept} (prompted={}): both lands stay exiled, matching main. If \
             this fails because exactly one land entered on accept, the row was fixed; \
             update this census deliberately",
            run.prompted
        );
    }
}
