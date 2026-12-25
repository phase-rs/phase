//! The record behind the end-of-game screen: who left, when, why and with whom (CR 104.3,
//! CR 800.4a), and the places in a finished game (CR 104.2c, CR 104.4a, CR 810.8a).
//!
//! Every row plays through `GameRunner` and reads the record the viewers receive.

use std::collections::BTreeSet;

use engine::game::deck_loading::{load_deck_into_state, DeckEntry, DeckPayload, PlayerDeckPayload};
use engine::game::derived_views::{derive_filtered_views, derive_views, ClientGameStateRef};
use engine::game::match_flow::{apply_trusted_match_forfeit, apply_trusted_match_settlement};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::game::zones::create_object;
use engine::types::actions::GameAction;
use engine::types::events::LossReason;
use engine::types::format::{ChallengeDeck, FormatConfig};
use engine::types::game_record::{FinishedGame, GameDeparture, GameRecord};
use engine::types::game_state::{
    GameState, LoopDetectionMode, PersistedGameState, PersistedRestoreFinalization,
    TrustedGameStateEnvelope, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::match_config::{
    DeckCardCount, MatchConfig, MatchForfeitCause, MatchPhase, MatchType,
};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn main_phase_game(format: FormatConfig, seats: u8) -> GameRunner {
    let mut scenario = GameScenario::new_with_format(format, seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.build()
}

fn free_for_all(seats: u8) -> GameRunner {
    let mut scenario = GameScenario::new_n_player(seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.build()
}

fn set_life(runner: &mut GameRunner, players: &[PlayerId], life: i32) {
    for seat in runner.state_mut().players.iter_mut() {
        if players.contains(&seat.id) {
            seat.life = life;
        }
    }
}

fn concede(runner: &mut GameRunner, player_id: PlayerId) {
    runner
        .act(GameAction::Concede { player_id })
        .expect("concede");
}

fn pass(runner: &mut GameRunner) {
    runner.pass_holding_team().expect("pass priority");
}

fn assert_over(runner: &GameRunner, drawn: bool) {
    match runner.state().waiting_for {
        WaitingFor::GameOver { winner } => assert_eq!(winner.is_none(), drawn),
        ref other => panic!("reach guard: the game is over, got {other:?}"),
    }
}

fn record(state: &GameState) -> GameRecord {
    derive_views(state, None)
        .game_record
        .expect("something is recorded")
        .as_ref()
        .clone()
}

fn only_result(runner: &GameRunner) -> FinishedGame {
    let record = record(runner.state());
    assert_eq!(record.finished.len(), 1);
    assert_eq!(
        record.departures, record.finished[0].departures,
        "the board still shows the game that ended"
    );
    record.finished[0].clone()
}

/// `(players, place, won)` per standing, in the recorded order.
fn places(result: &FinishedGame) -> Vec<(Vec<PlayerId>, usize, bool)> {
    result
        .standings
        .iter()
        .map(|standing| (standing.players.clone(), standing.place, standing.won))
        .collect()
}

fn lives(result: &FinishedGame) -> Vec<Option<i32>> {
    result
        .standings
        .iter()
        .map(|standing| standing.life)
        .collect()
}

/// `(player, place, with_teammate)` per departed player.
fn departed(departure: &GameDeparture) -> Vec<(PlayerId, Option<usize>, bool)> {
    departure
        .players
        .iter()
        .map(|departed| (departed.player, departed.place, departed.with_teammate))
        .collect()
}

#[test]
fn four_players_are_placed_by_when_they_left() {
    let mut runner = free_for_all(4);
    assert!(derive_views(runner.state(), None).game_record.is_none());

    runner.state_mut().turn_number = 5;
    set_life(&mut runner, &[P3], 17);
    concede(&mut runner, P3);
    let early = record(runner.state());
    assert!(early.finished.is_empty(), "the game goes on");
    assert_eq!(early.departures.len(), 1);
    assert_eq!(early.departures[0].turn, Some(5));
    assert_eq!(departed(&early.departures[0]), [(P3, Some(4), false)]);

    runner.state_mut().turn_number = 8;
    set_life(&mut runner, &[P1, P2], 0);
    // CR 104.3: P1 also lost by drawing from an empty library, in the same check.
    runner.state_mut().players[1].drew_from_empty_library = true;
    pass(&mut runner);
    assert_over(&runner, false);

    let result = only_result(&runner);
    assert_eq!(result.game_number, 1);
    assert_eq!(result.winners, [P0]);
    assert_eq!(result.turn, Some(8));
    assert!(!result.partial);
    assert_eq!(
        places(&result),
        [
            (vec![P0], 1, true),
            (vec![P1], 2, false),
            (vec![P2], 2, false),
            (vec![P3], 4, false),
        ]
    );
    assert_eq!(lives(&result), [Some(20), Some(0), Some(0), Some(17)]);
    assert_eq!(result.departures.len(), 2, "P1 and P2 left together");
    let last = &result.departures[1];
    assert_eq!(last.turn, Some(8));
    assert_eq!(departed(last), [(P1, Some(2), false), (P2, Some(2), false)]);
    assert_eq!(
        last.players[0].reasons,
        BTreeSet::from([LossReason::LifeTotal, LossReason::DrewFromEmptyLibrary])
    );
    assert_eq!(
        last.players[1].reasons,
        BTreeSet::from([LossReason::LifeTotal])
    );
}

/// CR 810.8b: a conceding head takes the team along. CR 810.8c: at a shared life total of 0
/// the team loses, and the record gives both heads that reason.
#[test]
fn a_two_headed_team_has_one_standing() {
    let mut runner = main_phase_game(FormatConfig::two_headed_giant(), 4);
    set_life(&mut runner, &[P2], 10);
    concede(&mut runner, P2);
    assert_over(&runner, false);
    let result = only_result(&runner);
    assert_eq!(
        places(&result),
        [(vec![P0, P1], 1, true), (vec![P2, P3], 2, false)]
    );
    assert_eq!(
        departed(&result.departures[0]),
        [(P2, Some(2), false), (P3, Some(2), true)]
    );
    assert_eq!(
        lives(&result),
        [Some(30), Some(25)],
        "the team's total, not one head's share"
    );

    let mut runner = main_phase_game(FormatConfig::two_headed_giant(), 4);
    set_life(&mut runner, &[P2, P3], 0);
    pass(&mut runner);
    assert_over(&runner, false);
    assert_eq!(
        departed(&only_result(&runner).departures[0]),
        [(P2, Some(2), false), (P3, Some(2), false)]
    );
}

/// CR 104.2c: a hero who left earlier wins with the others, so their departure has no place.
#[test]
fn an_archenemy_hero_who_left_earlier_still_wins() {
    let mut runner = main_phase_game(FormatConfig::archenemy(), 4);
    concede(&mut runner, P3);
    assert_eq!(
        departed(&record(runner.state()).departures[0]),
        [(P3, None, false)]
    );
    set_life(&mut runner, &[P0], 0);
    pass(&mut runner);
    assert_over(&runner, false);

    let result = only_result(&runner);
    assert_eq!(
        places(&result),
        [
            (vec![P1], 1, true),
            (vec![P2], 1, true),
            (vec![P3], 1, true),
            (vec![P0], 4, false),
        ]
    );
    assert_eq!(departed(&result.departures[1]), [(P0, Some(4), false)]);
}

/// CR 104.3g: a losing side shares its place too, whenever its members left.
#[test]
fn heroes_beaten_one_by_one_share_a_place() {
    let mut runner = main_phase_game(FormatConfig::archenemy(), 4);
    for hero in [P3, P2, P1] {
        concede(&mut runner, hero);
    }
    assert_over(&runner, false);

    let result = only_result(&runner);
    assert_eq!(
        places(&result),
        [
            (vec![P0], 1, true),
            (vec![P1], 2, false),
            (vec![P2], 2, false),
            (vec![P3], 2, false),
        ]
    );
    let left: Vec<_> = result.departures.iter().flat_map(departed).collect();
    assert_eq!(
        left,
        [(P3, None, false), (P2, None, false), (P1, Some(2), false)],
        "a hero has no place while another is still in"
    );
}

/// The archenemy and one hero leave together while another hero wins: their places differ.
#[test]
fn places_differ_inside_one_departure() {
    let mut runner = main_phase_game(FormatConfig::archenemy(), 4);
    set_life(&mut runner, &[P0, P1], 0);
    pass(&mut runner);
    assert_over(&runner, false);
    let result = only_result(&runner);
    assert_eq!(
        departed(&result.departures[0]),
        [(P0, Some(4), false), (P1, None, false)]
    );
    assert!(result.winners.contains(&P1) && !result.winners.contains(&P0));
}

/// CR 104.4a: everyone who left in the drawing event shares first place; nobody won.
#[test]
fn a_draw_shares_the_best_place() {
    let mut runner = free_for_all(3);
    concede(&mut runner, P1);
    set_life(&mut runner, &[P0, P2], 0);
    pass(&mut runner);
    assert_over(&runner, true);
    let result = only_result(&runner);
    assert!(result.winners.is_empty());
    assert_eq!(
        places(&result),
        [
            (vec![P0], 1, false),
            (vec![P2], 1, false),
            (vec![P1], 3, false),
        ]
    );
}

/// CR 104.4d: a side draws together, also with a hero who left earlier.
#[test]
fn a_drawn_archenemy_game_ranks_the_heroes_together() {
    let mut runner = main_phase_game(FormatConfig::archenemy(), 4);
    concede(&mut runner, P3);
    set_life(&mut runner, &[P0, P1, P2], 0);
    pass(&mut runner);
    assert_over(&runner, true);
    let result = only_result(&runner);
    assert_eq!(result.departures.len(), 2);
    assert_eq!(
        places(&result),
        [
            (vec![P0], 1, false),
            (vec![P1], 1, false),
            (vec![P2], 1, false),
            (vec![P3], 1, false),
        ]
    );
}

/// A single-Horde game (P0 the Horde) at the survivors' upkeep, with the Horde beaten: its
/// library is empty and it controls no creature.
fn beaten_horde() -> GameState {
    let mut state = GameState::new(
        FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset()),
        4,
        42,
    );
    for survivor in [P1, P2, P3] {
        for _ in 0..5 {
            let card = CardId(state.next_object_id);
            create_object(&mut state, card, survivor, "Card".into(), Zone::Library);
        }
    }
    state.turn_number = 5;
    state.phase = Phase::Upkeep;
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    state
}

#[test]
fn a_beaten_horde_is_last_without_a_departure() {
    let mut runner = GameRunner::from_state(beaten_horde());
    runner.act(GameAction::PassPriority).expect("pass priority");
    assert_over(&runner, false);
    let result = only_result(&runner);
    assert!(result.departures.is_empty());
    assert_eq!(
        places(&result),
        [(vec![P1, P2, P3], 1, true), (vec![P0], 2, false)]
    );
    assert_eq!(lives(&result)[1], None, "the Horde has no life total");
}

#[test]
fn a_horde_beaten_with_the_last_survivors_shares_first_place() {
    let mut state = beaten_horde();
    for seat in state.players.iter_mut().filter(|seat| seat.id != P0) {
        seat.life = 0;
    }
    let mut runner = GameRunner::from_state(state);
    runner.act(GameAction::PassPriority).expect("pass priority");
    assert_over(&runner, true);
    assert_eq!(
        places(&only_result(&runner)),
        [(vec![P0], 1, false), (vec![P1, P2, P3], 1, false)]
    );
}

/// The record is public: the same for every seat and for a spectator, and sent once.
#[test]
fn every_viewer_receives_the_same_record() {
    let mut runner = free_for_all(3);
    let wire = |runner: &GameRunner, viewer| {
        serde_json::to_value(ClientGameStateRef::wrap(runner.state(), viewer)).expect("wire")
    };
    assert!(wire(&runner, None)["derived"].get("game_record").is_none());

    concede(&mut runner, P1);
    let expected = serde_json::json!({
        "departures": [{
            "turn": runner.state().turn_number,
            "players": [{
                "player": 1,
                "reasons": ["Conceded"],
                "with_teammate": false,
                "place": 3,
                "life": 20
            }]
        }],
        "finished": []
    });
    for viewer in [None, Some(P0), Some(P1), Some(P2)] {
        let wire = wire(&runner, viewer);
        assert_eq!(
            wire["derived"]["game_record"], expected,
            "viewer {viewer:?}"
        );
        assert!(wire["state"].get("game_record").is_none());
    }

    // The finished game, through the server's route: it derives from the state it filtered.
    concede(&mut runner, P2);
    assert_over(&runner, false);
    let authority = runner.state();
    let expected = record(authority);
    assert_eq!(expected.finished.len(), 1);
    for viewer in [None, Some(P0), Some(P1), Some(P2)] {
        let filtered = match viewer {
            Some(viewer) => filter_state_for_viewer(authority, viewer),
            None => filter_state_for_unseated_viewer(authority),
        };
        assert!(filtered.game_record.is_none());
        let views = derive_filtered_views(authority, &filtered, viewer);
        assert_eq!(views.game_record.as_deref(), Some(&expected));
        assert_eq!(views.shown_result, Some(0));
    }
}

/// A save as the engine's hosts write it.
fn save(state: &GameState) -> serde_json::Value {
    serde_json::to_value(TrustedGameStateEnvelope::capture(state.clone())).expect("save")
}

/// The checked restore of [`save`], with its finalization.
fn restore(save: serde_json::Value) -> GameState {
    let save: PersistedGameState = serde_json::from_value(save).expect("read the save");
    assert!(matches!(save, PersistedGameState::Trusted(_)));
    save.prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .and_then(|prepared| prepared.finalize_immediately())
        .expect("restore")
}

/// A display-only value always compares equal, so this compares what it holds.
#[test]
fn a_save_keeps_the_record_and_an_older_save_is_marked() {
    let mut runner = free_for_all(4);
    assert!(
        save(runner.state())["state"].get("game_record").is_none(),
        "a game nobody left saves no new key"
    );
    concede(&mut runner, P3);
    let mut saved = save(runner.state());
    let restored = restore(saved.clone());
    assert_eq!(record(&restored).departures.len(), 1);
    assert_eq!(restored.game_record.get(), runner.state().game_record.get());

    saved["state"]
        .as_object_mut()
        .expect("an object")
        .remove("game_record")
        .expect("the key an older version did not write");
    let restored = restore(saved);
    assert!(derive_views(&restored, None).game_record.is_none());

    let mut runner = GameRunner::from_state(restored);
    concede(&mut runner, P2);
    concede(&mut runner, P1);
    assert_over(&runner, false);
    let result = only_result(&runner);
    assert!(result.partial, "nobody recorded why P3 left");
    assert_eq!(
        places(&result),
        [
            (vec![P0], 1, true),
            (vec![P1], 2, false),
            (vec![P2], 3, false),
            (vec![P3], 4, false),
        ]
    );
    assert_eq!(lives(&result), [Some(20), Some(20), Some(20), None]);

    // The save of a finished game keeps its result.
    let restored = restore(save(runner.state()));
    assert_eq!(record(&restored).finished, [result]);
    assert_eq!(restored.game_record.get(), runner.state().game_record.get());
    assert_eq!(derive_views(&restored, None).shown_result, Some(0));
}

// The finished games of a best-of-three.

/// Game one of a best-of-three between two decks of Mountains.
fn best_of_three(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    let db = crate::support::shared_card_db().expect("the card fixture");
    let mountains = || PlayerDeckPayload {
        main_deck: vec![DeckEntry {
            card: db.get_face_by_name("Mountain").expect("a card").clone(),
            count: 60,
        }],
        ..Default::default()
    };
    let decks = DeckPayload {
        player: mountains(),
        opponent: mountains(),
        ..Default::default()
    };
    load_deck_into_state(runner.state_mut(), &decks);
    runner.state_mut().set_match_config(MatchConfig {
        match_type: MatchType::Bo3,
        loop_detection: LoopDetectionMode::Interactive,
    });
    runner
}

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(kind, ObjectId(0), false, vec![]); count]
}

/// CR 100.4 + CR 103.1: both players keep their decks, and the chooser takes the first turn.
fn start_the_next_game(runner: &mut GameRunner) {
    let game_number = runner.state().game_number;
    for _ in 0..2 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::BetweenGamesSideboard { .. }
        ));
        let main = vec![DeckCardCount {
            name: "Mountain".into(),
            count: 60,
        }];
        runner
            .act(GameAction::SubmitSideboard {
                main,
                sideboard: vec![],
            })
            .expect("keep the deck");
    }
    runner
        .act(GameAction::ChoosePlayDraw { play_first: true })
        .expect("start the next game");
    let state = runner.state();
    assert_eq!(
        (state.match_phase, state.game_number),
        (MatchPhase::InGame, game_number)
    );
}

/// `(game number, winners)` per finished game of the match.
fn finished(state: &GameState) -> Vec<(u8, Vec<PlayerId>)> {
    record(state)
        .finished
        .iter()
        .map(|game| (game.game_number, game.winners.clone()))
        .collect()
}

fn shown(state: &GameState) -> Option<usize> {
    derive_views(state, Some(P0)).shown_result
}

/// The match after P0 forfeits it.
fn forfeited(state: &GameState) -> GameState {
    let mut state = state.clone();
    apply_trusted_match_forfeit(&mut state, P0, MatchForfeitCause::MatchConcede).expect("forfeit");
    state
}

/// The match after its event settled it without a winner.
fn settled(state: &GameState) -> GameState {
    let mut state = state.clone();
    apply_trusted_match_settlement(&mut state, None).expect("settle the match");
    state
}

/// Each finished game of a match keeps its result through sideboarding and the next game.
/// Neither a concession in the sideboarding window nor a match forfeit adds one.
#[test]
fn a_match_keeps_the_record_of_its_finished_games() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 3);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 1));
    let bolt = scenario.add_bolt_to_hand(P0);
    let mut runner = best_of_three(scenario);
    assert!(
        forfeited(runner.state()).game_record.is_none(),
        "a forfeit in game one"
    );

    runner.cast(bolt).target_player(P1).resolve();
    let state = runner.state();
    assert_eq!(state.match_phase, MatchPhase::BetweenGames);
    let first = (1, vec![P0]);
    assert_eq!(finished(state), std::slice::from_ref(&first));
    assert_eq!(shown(state), Some(0));
    let game_one = record(state);
    assert_eq!(game_one.departures.len(), 1);
    assert_eq!(departed(&game_one.departures[0]), [(P1, Some(2), false)]);
    for decided in [forfeited(state), settled(state)] {
        assert_eq!(finished(&decided), std::slice::from_ref(&first));
        assert_eq!(shown(&decided), None, "game one did not decide the match");
    }

    // `game_end` is not saved, so after a load only the match phase says that game one is over.
    let mut left = GameRunner::from_state(restore(save(state)));
    assert!(left.state().game_end.is_none());
    assert_eq!(left.state().match_phase, MatchPhase::BetweenGames);
    concede(&mut left, P0);
    assert!(left.state().players[0].is_eliminated);
    assert_eq!(record(left.state()), game_one);

    start_the_next_game(&mut runner);
    let state = runner.state();
    let game_two = record(state);
    assert_eq!(game_two.finished, game_one.finished);
    assert!(game_two.departures.is_empty(), "nobody has left game two");
    assert_eq!(shown(state), None, "game two is being played");
    for decided in [forfeited(state), settled(state)] {
        assert_eq!(finished(&decided), std::slice::from_ref(&first));
        assert_eq!(shown(&decided), None, "game one did not decide the match");
    }

    let mut won = GameRunner::from_state(state.clone());
    concede(&mut won, P1);
    assert_eq!(won.state().match_phase, MatchPhase::Completed);
    assert_eq!(finished(won.state()), [first.clone(), (2, vec![P0])]);
    assert_eq!(shown(won.state()), Some(1));
    assert_eq!(
        shown(&settled(won.state())),
        None,
        "the event took the result back"
    );

    concede(&mut runner, P0);
    assert_eq!(finished(runner.state()), [first, (2, vec![P1])]);
    assert_eq!(shown(runner.state()), Some(1));
}

/// A drawn game has no winners, and neither has a match its event settles without one, so only
/// the game's number tells the two results apart. CR 104.4b: Animate Dead on Worldgorger Dragon
/// is a loop of mandatory actions, which draws game one.
#[test]
fn a_drawn_game_is_not_the_result_of_a_match_settled_without_a_winner() {
    let db = crate::support::shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, db);
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(ManaType::Black, 2));
    let mut runner = best_of_three(scenario);
    runner.cast(animate).target_object(dragon).resolve();
    for _ in 0..500 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            _ => break,
        };
        runner.act(action).expect("the loop goes on");
    }

    let state = runner.state();
    assert_eq!(state.match_phase, MatchPhase::BetweenGames);
    assert_eq!(state.match_score.draws, 1, "reach guard: a draw");
    let first = [(1, vec![])];
    assert_eq!(finished(state), first);
    assert_eq!(shown(state), Some(0));
    let decided = settled(state);
    assert!(decided.match_forfeit_result.is_none());
    assert_eq!(finished(&decided), first);
    assert_eq!(shown(&decided), None, "settled between the games");

    start_the_next_game(&mut runner);
    let state = runner.state();
    assert_eq!(finished(state), first);
    assert_eq!(shown(state), None);
    let decided = settled(state);
    assert_eq!(finished(&decided), first);
    assert_eq!(shown(&decided), None, "settled during game two");
}
