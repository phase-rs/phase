//! Archghoul of Thraben — "Whenever this creature or another Zombie you
//! control dies, look at the top card of your library. If it's a Zombie card,
//! you may reveal it and put it into your hand. If you don't put the card
//! into your hand, you may put it into your graveyard." (CR 608.2c +
//! CR 205.3a/m).
//!
//! These tests drive the dies trigger through the production zone-change and
//! trigger pipeline and prove the Zombie check reads the looked-at card, the
//! hand move happens only on accept, and the graveyard fallback appears
//! exactly when the hand move did not happen.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::process_triggers;
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const ARCHGHOUL: &str = "Whenever this creature or another Zombie you control dies, look at the top card of your library. If it's a Zombie card, you may reveal it and put it into your hand. If you don't put the card into your hand, you may put it into your graveyard.";

struct ArchghoulBoard {
    fodder: ObjectId,
    top_card: ObjectId,
}

fn setup(top_name: &str, top_is_zombie: bool) -> (GameRunner, ArchghoulBoard) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut archghoul =
        scenario.add_creature_from_oracle(P0, "Archghoul of Thraben", 3, 2, ARCHGHOUL);
    archghoul.with_subtypes(vec!["Zombie", "Cleric"]);
    archghoul.id();
    let mut fodder = scenario.add_creature(P0, "Fodder Zombie", 2, 2);
    fodder.with_subtypes(vec!["Zombie"]);
    let fodder = fodder.id();
    // Library filler under the staged top card so draws never run dry.
    for i in 0..5 {
        scenario.add_card_to_library_top(P0, &format!("Library Filler {i}"));
    }
    for i in 0..5 {
        scenario.add_card_to_library_top(P1, &format!("P1 Filler {i}"));
    }
    let top_card = scenario.add_card_to_library_top(P0, top_name);
    let mut runner = scenario.build();
    if top_is_zombie {
        let state = runner.state_mut();
        let obj = state.objects.get_mut(&top_card).unwrap();
        obj.card_types
            .core_types
            .push(engine::types::card_type::CoreType::Creature);
        obj.card_types.subtypes.push("Zombie".to_string());
        obj.base_card_types = obj.card_types.clone();
    }
    (runner, ArchghoulBoard { fodder, top_card })
}

/// Move the fodder to the graveyard through the real zone pipeline and queue
/// the resulting triggers; resolution is driven prompt by prompt below.
fn kill_fodder(runner: &mut GameRunner, fodder: ObjectId) {
    let mut events = Vec::new();
    assert!(!move_object_for_test(
        runner.state_mut(),
        ZoneMoveRequest::effect(fodder, Zone::Graveyard, fodder),
        &mut events
    ));
    process_triggers(runner.state_mut(), &events);
    runner.advance_until_stack_empty();
}

fn assert_optional_prompt(runner: &GameRunner, what: &str) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "expected {what} optional prompt, got {:?}",
        runner.state().waiting_for
    );
}

fn accept(runner: &mut GameRunner) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept");
    runner.advance_until_stack_empty();
}

fn decline(runner: &mut GameRunner) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline");
    runner.advance_until_stack_empty();
}

fn assert_resolved_cleanly(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "trigger resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// A Zombie on top: accepting the reveal puts it into hand and the graveyard
/// fallback never appears.
#[test]
fn archghoul_accept_puts_zombie_into_hand() {
    let (mut runner, board) = setup("Top Zombie", true);
    kill_fodder(&mut runner, board.fodder);

    assert_optional_prompt(&runner, "reveal-and-hand");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    assert!(
        runner.state().players[0].hand.contains(&board.top_card),
        "accepted Zombie is in hand"
    );
    assert!(
        !runner.state().players[0]
            .graveyard
            .contains(&board.top_card),
        "nothing falls through to the graveyard"
    );
}

/// A Zombie on top: declining the reveal offers the graveyard instead.
#[test]
fn archghoul_decline_offers_graveyard() {
    let (mut runner, board) = setup("Top Zombie", true);
    kill_fodder(&mut runner, board.fodder);

    assert_optional_prompt(&runner, "reveal-and-hand");
    decline(&mut runner);

    assert_optional_prompt(&runner, "graveyard fallback");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    assert!(
        runner.state().players[0]
            .graveyard
            .contains(&board.top_card),
        "declined Zombie goes to the graveyard"
    );
    assert!(
        !runner.state().players[0].hand.contains(&board.top_card),
        "declined Zombie is not in hand"
    );
}

/// A non-Zombie on top: no reveal is offered and the card may go straight to
/// the graveyard — never to the hand.
#[test]
fn archghoul_non_zombie_skips_hand_for_graveyard() {
    let (mut runner, board) = setup("Top Non-Zombie", false);
    kill_fodder(&mut runner, board.fodder);

    assert_optional_prompt(&runner, "graveyard fallback");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    assert!(
        runner.state().players[0]
            .graveyard
            .contains(&board.top_card),
        "non-Zombie goes to the graveyard"
    );
    assert!(
        !runner.state().players[0].hand.contains(&board.top_card),
        "non-Zombie is never put into hand"
    );
}

/// CR 702.73a + CR 205.3m: "If it's a Zombie card" must match a noncreature
/// Kindred Instant with changeling (Nameless Inversion), not only creatures.
#[test]
fn archghoul_offers_changeling_kindred_instant() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut archghoul =
        scenario.add_creature_from_oracle(P0, "Archghoul of Thraben", 3, 2, ARCHGHOUL);
    archghoul.with_subtypes(vec!["Zombie", "Cleric"]);
    let mut fodder = scenario.add_creature(P0, "Fodder Zombie", 2, 2);
    fodder.with_subtypes(vec!["Zombie"]);
    let fodder = fodder.id();
    for i in 0..5 {
        scenario.add_card_to_library_top(P0, &format!("Library Filler {i}"));
    }
    for i in 0..5 {
        scenario.add_card_to_library_top(P1, &format!("P1 Filler {i}"));
    }
    let nameless = scenario.add_card_to_library_top(P0, "Nameless Inversion");
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = vec!["Zombie".to_string(), "Shapeshifter".to_string()];
    {
        let obj = runner.state_mut().objects.get_mut(&nameless).unwrap();
        obj.card_types.core_types = vec![
            engine::types::card_type::CoreType::Kindred,
            engine::types::card_type::CoreType::Instant,
        ];
        obj.card_types.subtypes = vec!["Shapeshifter".to_string()];
        obj.keywords
            .push(engine::types::keywords::Keyword::Changeling);
        obj.base_card_types = obj.card_types.clone();
        obj.base_keywords = obj.keywords.clone();
    }

    kill_fodder(&mut runner, fodder);
    assert_optional_prompt(&runner, "reveal-and-hand for Nameless Inversion");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);
    assert!(
        runner.state().players[0].hand.contains(&nameless),
        "changeling Kindred instant counts as a Zombie card and is put into hand"
    );
}

/// CR 608.2d: With an empty library, nothing was looked at, so the optional
/// `LastRevealed` graveyard fallback must not prompt.
#[test]
fn archghoul_empty_library_skips_graveyard_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut archghoul =
        scenario.add_creature_from_oracle(P0, "Archghoul of Thraben", 3, 2, ARCHGHOUL);
    archghoul.with_subtypes(vec!["Zombie", "Cleric"]);
    let mut fodder = scenario.add_creature(P0, "Fodder Zombie", 2, 2);
    fodder.with_subtypes(vec!["Zombie"]);
    let fodder = fodder.id();
    for i in 0..5 {
        scenario.add_card_to_library_top(P1, &format!("P1 Filler {i}"));
    }
    let mut runner = scenario.build();
    runner.state_mut().players[0].library.clear();

    kill_fodder(&mut runner, fodder);
    assert_resolved_cleanly(&runner);
    assert!(
        runner.state().last_revealed_ids.is_empty(),
        "empty library publishes no looked-at card"
    );
}
