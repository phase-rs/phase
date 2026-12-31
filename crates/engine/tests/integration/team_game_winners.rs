//! The winning set of an ended game (CR 104.2c + CR 810.8a + CR 904.2a / CR 904.2b).
//!
//! CR 104.2c: in a multiplayer game between teams, each player on the winning
//! team wins the game, even one who had previously lost it. CR 810.8a: in
//! Two-Headed Giant, if either player on a team wins, the entire team wins.
//! CR 904.2a / CR 904.2b: in Archenemy the archenemy is a one-player team and
//! the heroes are the other team. Horde is not a CR variant; its sides (the
//! engine's side grouping) follow CR 104.2c by analogy. The effect-win row
//! reaches the second teammate's upkeep trigger on a shared team turn: in
//! Two-Headed Giant each team, not each player, takes the turn, so the active
//! team's turn is each member's turn (CR 805.4 + CR 805.4a + CR 810.2).
//!
//! Every runtime row drives the production `apply` path through
//! `GameRunner::act` / `GameRunner::pass_holding_team` and asserts the terminal
//! wait it reached before reading the winning set. A multi-seat winning side's
//! set equality fails if the winning-set authority is reverted to the deciding
//! winner alone; the one-seat, draw and between-games rows hold under that
//! revert and pin the preserved siblings.
//! Sets are compared sorted: side order is not the claim. Each row asserts only
//! that the deciding winner is in the set, never which member it is, because
//! the rules name the winning team, not a representative.

use engine::game::derived_views::{derive_views, ClientGameStateRef};
use engine::game::elimination::game_winners;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::create_object;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::{ChallengeDeck, FormatConfig};
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::CardId;
use engine::types::match_config::MatchType;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const BATTLE_OF_WITS_ORACLE: &str =
    "At the beginning of your upkeep, if you have 200 or more cards in your library, you win the game.";

fn sorted(mut players: Vec<PlayerId>) -> Vec<PlayerId> {
    players.sort();
    players
}

/// Pass for the holding team until the game ends, panicking on any other
/// prompt or when `max_passes` passes did not end it.
fn pass_until_game_over(runner: &mut GameRunner, max_passes: usize) {
    for _ in 0..max_passes {
        match &runner.state().waiting_for {
            WaitingFor::GameOver { .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .pass_holding_team()
                    .expect("the holding team passes priority");
            }
            other => panic!("expected a priority window on the way to game over, got {other:?}"),
        }
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
        "the game did not end within {max_passes} passes: {:?}",
        runner.state().waiting_for
    );
}

fn is_eliminated(runner: &GameRunner, player: PlayerId) -> bool {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .is_eliminated
}

/// The deciding winner the terminal wait names, after asserting the game ended
/// with a winner (the completion boundary of every winning row).
fn deciding_winner(runner: &GameRunner) -> PlayerId {
    match &runner.state().waiting_for {
        WaitingFor::GameOver {
            winner: Some(winner),
        } => *winner,
        other => panic!("expected the game to end with a winner, got {other:?}"),
    }
}

/// A game in `format` at `seats` seats, in P0's precombat main phase with the
/// listed seats at 0 life.
fn main_phase_game(format: FormatConfig, seats: u8, zero_life: &[PlayerId]) -> GameRunner {
    let mut scenario = GameScenario::new_with_format(format, seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for &player in zero_life {
        scenario.with_life(player, 0);
    }
    scenario.build()
}

/// CR 104.2c + CR 810.8a: team B at 0 shared life loses, and both members of
/// team A win.
///
/// Revert guard: with `winning_side` reduced to the deciding winner, the set is
/// one seat and the `[P0, P1]` equality fails; with the projection line omitted,
/// the `derive_views` equality fails.
#[test]
fn two_headed_giant_team_wins_together() {
    let mut runner = main_phase_game(FormatConfig::two_headed_giant(), 4, &[P2, P3]);
    pass_until_game_over(&mut runner, 8);

    let winner = deciding_winner(&runner);
    assert!(
        [P0, P1].contains(&winner),
        "team A decided the game: {winner:?}"
    );
    assert!(is_eliminated(&runner, P2) && is_eliminated(&runner, P3));
    assert!(!is_eliminated(&runner, P0) && !is_eliminated(&runner, P1));

    assert_eq!(sorted(game_winners(runner.state())), vec![P0, P1]);
    assert_eq!(
        sorted(derive_views(runner.state(), None).game_winners),
        vec![P0, P1],
        "the derived projection publishes the whole team"
    );
}

/// CR 104.2c + CR 810.8a: the mirror — the team holding the active seat loses,
/// so both members of team B win.
#[test]
fn two_headed_giant_second_team_wins_together() {
    let mut runner = main_phase_game(FormatConfig::two_headed_giant(), 4, &[P0, P1]);
    pass_until_game_over(&mut runner, 8);

    let winner = deciding_winner(&runner);
    assert!(
        [P2, P3].contains(&winner),
        "team B decided the game: {winner:?}"
    );
    assert!(is_eliminated(&runner, P0) && is_eliminated(&runner, P1));

    assert_eq!(sorted(game_winners(runner.state())), vec![P2, P3]);
}

/// CR 104.2c + CR 904.2a / CR 904.2b: every hero wins, including one who lost
/// earlier in the game ("even if one or more of those players had previously
/// lost that game").
///
/// Revert guard: a living-only admission gives `[P1, P2]`, and the deciding
/// winner alone gives one seat; both fail the `[P1, P2, P3]` equality.
#[test]
fn archenemy_heroes_win_including_an_earlier_loser() {
    let mut runner = main_phase_game(FormatConfig::archenemy(), 4, &[P3]);

    // Step 1: P3 loses through state-based actions while the game goes on.
    runner
        .pass_holding_team()
        .expect("the archenemy passes priority");
    assert!(is_eliminated(&runner, P3), "reach: P3 lost the game first");
    assert!(!is_eliminated(&runner, P1) && !is_eliminated(&runner, P2));
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
        "one hero's loss does not end the game: {:?}",
        runner.state().waiting_for
    );

    // Step 2: the archenemy loses, so the heroes' team wins.
    runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P0)
        .expect("the archenemy exists")
        .life = 0;
    pass_until_game_over(&mut runner, 8);

    let winner = deciding_winner(&runner);
    assert!(
        [P1, P2].contains(&winner),
        "a living hero decided the game: {winner:?}"
    );
    assert!(is_eliminated(&runner, P0));

    assert_eq!(sorted(game_winners(runner.state())), vec![P1, P2, P3]);
}

/// CR 904.2a: the archenemy is a one-player team, so it wins alone.
#[test]
fn archenemy_wins_alone() {
    let mut runner = main_phase_game(FormatConfig::archenemy(), 4, &[P1, P2, P3]);
    pass_until_game_over(&mut runner, 8);

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(game_winners(runner.state()), vec![P0]);
}

/// CR 104.2b + CR 810.8a: the second teammate's Battle of Wits wins the game for
/// the whole team, and the set does not depend on which member's effect ended
/// it. CR 805.4 + CR 805.4a + CR 810.2: team A takes its turn as a team, so its
/// upkeep is P1's upkeep too and P1's "at the beginning of your upkeep" trigger
/// fires.
///
/// Revert guard: with `winning_side` reduced to the deciding winner, the set is
/// one seat and the `[P0, P1]` equality fails.
#[test]
fn two_headed_giant_effect_win_by_second_teammate() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::Untap);
    for index in 0..200 {
        scenario.add_card_to_library_top(P1, &format!("P1 Library Card {index}"));
    }
    // Hostile: the lower-id active-team seat is one card short, so a trigger or
    // condition bound to the wrong member never fires.
    for index in 0..199 {
        scenario.add_card_to_library_top(P0, &format!("P0 Library Card {index}"));
    }
    let source = {
        let mut builder =
            scenario.add_creature_from_oracle(P1, "Battle of Wits", 0, 0, BATTLE_OF_WITS_ORACLE);
        builder.as_enchantment();
        builder.id()
    };
    let mut runner = scenario.build();

    runner.advance_to_upkeep();
    assert_eq!(
        runner.state().phase,
        Phase::Upkeep,
        "reach: team A's upkeep"
    );
    let triggers: Vec<PlayerId> = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == source)
        .map(|entry| entry.controller)
        .collect();
    assert_eq!(
        triggers,
        vec![P1],
        "reach: P1's Battle of Wits triggered on team A's upkeep"
    );

    runner.advance_until_stack_empty();

    let winner = deciding_winner(&runner);
    assert!(
        [P0, P1].contains(&winner),
        "team A decided the game: {winner:?}"
    );
    assert!(is_eliminated(&runner, P2) && is_eliminated(&runner, P3));

    let winners = sorted(game_winners(runner.state()));
    assert!(winners.contains(&P1), "the effect's winner is in the set");
    assert_eq!(winners, vec![P0, P1]);
}

/// Put `n` distinct cards in `owner`'s library.
fn stock_library(state: &mut GameState, owner: PlayerId, n: usize) {
    for i in 0..n {
        let card_id = CardId(state.next_object_id);
        create_object(state, card_id, owner, format!("Lib {i}"), Zone::Library);
    }
}

/// A 4-seat single-Horde game (seat 0 the Horde, seats 1–3 the survivors) at the
/// survivors' upkeep with P1 holding priority. The survivors' libraries are
/// stocked; the Horde's library is empty and it controls no creature.
fn horde_game_at_survivor_upkeep() -> GameState {
    let mut state = GameState::new(
        FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset()),
        4,
        42,
    );
    for survivor in [P1, P2, P3] {
        stock_library(&mut state, survivor, 5);
    }
    state.turn_number = 4;
    state.phase = Phase::Upkeep;
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    state
}

/// CR 104.2c by analogy: the defeated Horde leaves every survivor winning as
/// one side.
///
/// Revert guard: the deciding winner alone gives one seat and fails the
/// `[P1, P2, P3]` equality.
#[test]
fn horde_survivors_win_as_a_side() {
    let mut runner = GameRunner::from_state(horde_game_at_survivor_upkeep());
    runner.act(GameAction::PassPriority).expect("pass priority");

    let winner = deciding_winner(&runner);
    assert!(
        [P1, P2, P3].contains(&winner),
        "a survivor decided the game: {winner:?}"
    );
    // Hostile: the Horde has no life total and is never eliminated, so its side
    // is decided by the Horde-defeat condition, not by life.
    assert!(!is_eliminated(&runner, P0));

    assert_eq!(sorted(game_winners(runner.state())), vec![P1, P2, P3]);
}

/// The Horde is a one-seat side: when the survivors lose, it wins alone.
#[test]
fn horde_wins_alone() {
    let mut state = horde_game_at_survivor_upkeep();
    // A stocked library keeps the Horde from being defeated.
    stock_library(&mut state, P0, 5);
    for survivor in state.players.iter_mut().filter(|p| p.id != P0) {
        survivor.life = 0;
    }
    let mut runner = GameRunner::from_state(state);
    pass_until_game_over(&mut runner, 8);

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert!(is_eliminated(&runner, P1) && is_eliminated(&runner, P2) && is_eliminated(&runner, P3));
    assert_eq!(game_winners(runner.state()), vec![P0]);
}

/// CR 104.2a: in an individual format the last player standing wins alone — a
/// team-only change must not widen it.
#[test]
fn free_for_all_last_player_wins_alone() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P1, P2, P3] {
        scenario.with_life(player, 0);
    }
    let mut runner = scenario.build();
    pass_until_game_over(&mut runner, 8);

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(game_winners(runner.state()), vec![P0]);
}

/// CR 104.4a: both players losing at once is a draw, which has no winners — and
/// the wire payload carries no `game_winners` key.
#[test]
fn one_v_one_draw_has_no_winners() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 0);
    scenario.with_life(P1, 0);
    let mut runner = scenario.build();
    pass_until_game_over(&mut runner, 8);

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: None },
        "reach: the game ended in a draw"
    );
    assert!(game_winners(runner.state()).is_empty());
    let wire = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), None))
        .expect("serialize client state");
    assert!(
        wire["derived"].get("game_winners").is_none(),
        "a drawn game omits game_winners"
    );
}

/// CR 104.4d: both Two-Headed Giant teams losing at once is a draw with no
/// winners.
#[test]
fn two_headed_giant_draw_has_no_winners() {
    let mut runner = main_phase_game(FormatConfig::two_headed_giant(), 4, &[P0, P1, P2, P3]);
    pass_until_game_over(&mut runner, 8);

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: None },
        "reach: the game ended in a draw"
    );
    assert!(game_winners(runner.state()).is_empty());
}

/// A Bo3 game-over transition moves the state off the terminal wait: the
/// ended-game set is empty there, while the action's `GameOver` event still
/// names the deciding winner and the match score records the heroes' win.
#[test]
fn archenemy_bo3_between_games_has_no_ended_game_set() {
    let mut runner = main_phase_game(FormatConfig::archenemy(), 4, &[P0]);
    runner.state_mut().match_config.match_type = MatchType::Bo3;

    let mut events = Vec::new();
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        events.extend(
            runner
                .pass_holding_team()
                .expect("the holding team passes priority"),
        );
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::BetweenGamesSideboard { .. }
        ),
        "the Bo3 match moved to sideboarding: {:?}",
        runner.state().waiting_for
    );

    // Reach: the game did end, with a hero as the deciding winner.
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::GameOver { winner: Some(winner) } if [P1, P2, P3].contains(winner)
        )),
        "the action's events name a hero as the deciding winner"
    );
    assert_eq!(runner.state().match_score.p1_wins, 1);

    assert!(game_winners(runner.state()).is_empty());
}
