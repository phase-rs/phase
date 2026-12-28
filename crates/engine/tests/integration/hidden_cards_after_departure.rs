//! Who may read a hidden card once its owner has lost or left, and who may read the hands of a
//! one-against-many game.
//!
//! CR 402.3: a player can't look at the cards in another player's hand. CR 401.2: players can't
//! look at the cards in a library. Losing the game does not turn those cards over, and neither
//! does leaving it (CR 800.4a), so three things must hold:
//!
//! * between the games of a match, the loser's hand stays hidden from the winner and from
//!   anybody watching;
//! * a player who leaves a game of three or more teaches nobody their hand, their library or
//!   their cards exiled face down (CR 406.3), except foretold ones (CR 702.143f), and nobody
//!   forgets a card they already knew;
//! * a watcher has no seat, so a watcher is on nobody's side and reads no hand.
//!
//! Every test plays real cards, and every cast, reveal and departure is a real action; some boards
//! start with the turn already given to a player. A hidden card's name is looked for in the
//! whole serialized projection, so a copy of it in a journal or a record counts too. Each test
//! checks first that the game got to the point it is about, then what must stay visible, and
//! last what must be hidden.

use engine::ai_support::legal_actions_full;
use engine::database::card_db::CardDatabase;
use engine::game::deck_loading::{
    load_and_hydrate_decks, DeckEntry, DeckPayload, PlayerDeckPayload,
};
use engine::game::engine::start_game_winner_plays_first;
use engine::game::merge::MergeSide;
use engine::game::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::turn_decision_maker;
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
};
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction, MulliganChoice};
use engine::types::events::GameEvent;
use engine::types::format::{ChallengeDeck, FormatConfig};
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, GameState, PersistedGameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::match_config::{DeckCardCount, MatchPhase, MatchType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{left_the_game, shared_card_db};

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
/// The id the server uses for everybody who watches a game without a seat in it.
const WATCHER: PlayerId = PlayerId(u8::MAX);

const HIDDEN: &str = "Hidden Card";

/// The key under which a saved game lists the cards that left with their owner from a hand, a
/// library or face down in exile.
const DEPARTED_CARD_LIST: &str = "departed_hidden_cards";

/// The key under which a saved player lists every object that left the game with them.
const DEPARTED_OBJECT_LIST: &str = "departed_objects";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the integration card fixture is committed")
}

fn add_cards(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone, count: usize) {
    for _ in 0..count {
        scenario.add_real_card(player, name, zone, db());
    }
}

/// Gives `players` cards to draw: when the active player leaves, the next turn may start at once,
/// and drawing from an empty library loses the game.
fn stock_libraries(scenario: &mut GameScenario, players: &[PlayerId]) {
    for &player in players {
        add_cards(scenario, player, "Forest", Zone::Library, 3);
    }
}

/// Makes `player` the active player, holding priority in the phase the scenario set.
fn give_turn_to(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

/// Passes priority until the stack is empty or a prompt opens, and returns the events of the
/// last pass alone: the action in which the top of the stack resolved.
fn resolve_stack(runner: &mut GameRunner) -> Vec<GameEvent> {
    assert!(
        !runner.state().stack.is_empty(),
        "reach: something is on the stack"
    );
    for _ in 0..40 {
        let events = runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal")
            .events;
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return events;
        }
    }
    panic!("the stack never resolved");
}

/// Plays on, doing nothing, until `player` holds priority in their own first main phase.
fn pass_to_main_phase_of(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..200 {
        let state = runner.state();
        let action = match &state.waiting_for {
            WaitingFor::Priority { player: holder }
                if *holder == player
                    && state.active_player == player
                    && state.phase == Phase::PreCombatMain
                    && state.stack.is_empty() =>
            {
                return;
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("unexpected prompt while passing turns: {other:?}"),
        };
        runner.act(action).expect("doing nothing is legal");
    }
    panic!("{player:?} never reached their main phase");
}

fn concede(runner: &mut GameRunner, player: PlayerId) -> Departure {
    let events = runner
        .act(GameAction::Concede { player_id: player })
        .expect("a player may concede at any time")
        .events;
    Departure {
        state: runner.state().clone(),
        events,
    }
}

/// The name `viewer` reads on object `id`.
fn viewed_name(state: &GameState, viewer: PlayerId, id: ObjectId) -> String {
    filter_state_for_viewer(state, viewer)
        .objects
        .get(&id)
        .map(|object| object.name.clone())
        .expect("the projection keeps every object")
}

fn state_json(state: &GameState, viewer: PlayerId) -> String {
    serde_json::to_string(&filter_state_for_viewer(state, viewer)).expect("the state serializes")
}

fn unseated_json(state: &GameState) -> String {
    serde_json::to_string(&filter_state_for_unseated_viewer(state)).expect("the state serializes")
}

/// Whether `events` report, by name, that object `id` left the game with its owner.
fn reports_departure(events: &[GameEvent], id: ObjectId, name: &str) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::ZoneChanged { object_id, to: Zone::Exile, record, .. }
                if *object_id == id && record.name == name && record.departure.left_game()
        )
    })
}

/// The names a copy of the game carries for the move by which object `id` left the game with its
/// owner: the journal of this turn's zone changes, which starts afresh with each turn.
fn journaled_departure_names(state: &GameState, id: ObjectId) -> Vec<String> {
    state
        .zone_changes_this_turn
        .iter()
        .filter(|record| record.object_id == id && record.departure.left_game())
        .map(|record| record.name.clone())
        .collect()
}

/// The action in which a player left the game: the authoritative state after it and its events.
struct Departure {
    state: GameState,
    events: Vec<GameEvent>,
}

impl Departure {
    /// Reach: `leaver` is out, the game goes on, and the card `id`, really called `name`, left
    /// the game from `from`. CR 800.4a + CR 400.11: only the records of its departure still name
    /// the card.
    fn assert_left(&self, leaver: PlayerId, id: ObjectId, name: &str, from: Zone) {
        assert!(
            self.state.eliminated_players.contains(&leaver),
            "reach: {leaver:?} left the game"
        );
        assert!(
            !matches!(self.state.waiting_for, WaitingFor::GameOver { .. }),
            "reach: the game goes on"
        );
        assert!(
            left_the_game(&self.state, id),
            "{name} left the game with its owner"
        );
        assert!(
            self.events.iter().any(|event| matches!(
                event,
                GameEvent::ZoneChanged { object_id, from: Some(origin), record, .. }
                    if *object_id == id
                        && *origin == from
                        && record.name == name
                        && record.owner == leaver
                        && record.departure.left_game()
            )),
            "reach: {name} left the game from {from:?}"
        );
    }

    /// What the engine really calls the card `id`, which left unless it is still in the game.
    fn name(&self, id: ObjectId) -> &str {
        if let Some(object) = self.state.objects.get(&id) {
            return &object.name;
        }
        self.events
            .iter()
            .find_map(|event| match event {
                GameEvent::ZoneChanged {
                    object_id, record, ..
                } if *object_id == id && record.departure.left_game() => Some(&*record.name),
                _ => None,
            })
            .expect("reach: the engine reports that the card left")
    }

    /// `viewers` are told by name that the card left, by the event and by their copy of the
    /// turn's journal.
    fn assert_still_named(&self, id: ObjectId, viewers: &[PlayerId]) {
        let name = self.name(id);
        for &viewer in viewers {
            assert_eq!(
                journaled_departure_names(&filter_state_for_viewer(&self.state, viewer), id),
                journaled_departure_names(&self.state, id),
                "{viewer:?} still reads {name} in the state"
            );
            assert!(
                reports_departure(
                    &filter_events_for_viewer(&self.events, &self.state, viewer),
                    id,
                    name
                ),
                "{viewer:?} is still told that {name} left"
            );
        }
    }

    /// Every place where one of `viewers` can read the name of card `id`.
    fn leaks(&self, id: ObjectId, viewers: &[PlayerId]) -> Vec<String> {
        let name = self.name(id);
        let mut leaks = Vec::new();
        for &viewer in viewers {
            if state_json(&self.state, viewer).contains(name) {
                leaks.push(format!("{viewer:?} reads {name} in the state"));
            }
            let events =
                serde_json::to_string(&filter_events_for_viewer(&self.events, &self.state, viewer))
                    .expect("the events serialize");
            if events.contains(name) {
                leaks.push(format!("{viewer:?} reads {name} in the events"));
            }
        }
        leaks
    }

    /// The same for the projection made for a connection that has no seat at all.
    fn unseated_leaks(&self, id: ObjectId) -> Vec<String> {
        let name = self.name(id);
        unseated_json(&self.state)
            .contains(name)
            .then(|| format!("a connection without a seat reads {name}"))
            .into_iter()
            .collect()
    }

    /// CR 708.9: everybody is told the names of exactly these face-down cards of `leaver`.
    fn assert_reveals(&self, leaver: PlayerId, cards: &[(ObjectId, &str)]) {
        for viewer in [P0, P1, P2, WATCHER] {
            let events = filter_events_for_viewer(&self.events, &self.state, viewer);
            let mut revealed = Vec::new();
            for event in &events {
                if let GameEvent::CardsRevealed {
                    player,
                    card_ids,
                    card_names,
                    ..
                } = event
                {
                    assert_eq!(*player, leaver);
                    revealed.extend(
                        card_ids
                            .iter()
                            .copied()
                            .zip(card_names.iter().map(|n| &**n)),
                    );
                }
            }
            assert_eq!(revealed, cards, "{viewer:?}");
        }
    }

    /// CR 800.4a: nobody is shown a pile of the cards `leaver` took out of the game.
    fn assert_no_pile(&self, leaver: PlayerId, viewers: &[PlayerId]) {
        for &viewer in viewers {
            assert!(
                filter_state_for_viewer(&self.state, viewer)
                    .objects
                    .values()
                    .all(|object| object.owner != leaver),
                "{viewer:?} still sees cards {leaver:?} owns"
            );
        }
    }
}

fn assert_no_leaks(leaks: Vec<Vec<String>>) {
    let leaks = leaks.concat();
    assert!(leaks.is_empty(), "hidden cards got out: {leaks:#?}");
}

// ---------------------------------------------------------------------------
// Between the games of a match, and the last board
// ---------------------------------------------------------------------------

fn deck_of(name: &str) -> PlayerDeckPayload {
    PlayerDeckPayload {
        main_deck: vec![DeckEntry {
            card: db()
                .get_face_by_name(name)
                .expect("the card is in the fixture")
                .clone(),
            count: 60,
        }],
        ..Default::default()
    }
}

fn hand_of(state: &GameState, player: PlayerId) -> Vec<ObjectId> {
    state.players[usize::from(player.0)]
        .hand
        .iter()
        .copied()
        .collect()
}

/// CR 402.3 + CR 100.4: the loser's hand is still on the finished board while both players
/// sideboard and the loser chooses who plays first. It is a hand like any other: the winner
/// would learn part of the deck they meet again in the next game.
///
/// The decks are basic lands, whose names repeat, so this test compares objects, not text.
#[test]
fn a_lost_games_hand_stays_hidden_until_the_next_game_starts() {
    let mut state = GameState::new(FormatConfig::standard(), 2, 42);
    state.match_config.match_type = MatchType::Bo3;
    load_and_hydrate_decks(
        &mut state,
        &DeckPayload {
            player: deck_of("Island"),
            opponent: deck_of("Mountain"),
            ..Default::default()
        },
        Some(db()),
    );
    start_game_winner_plays_first(&mut state);
    assert_eq!(state.match_config.match_type, MatchType::Bo3);
    let mut runner = GameRunner::from_state(state);
    for _ in 0..2 {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::MulliganDecision { .. }
            ),
            "reach: a player looks at their opening hand"
        );
        runner
            .act(GameAction::MulliganDecision {
                choice: MulliganChoice::Keep,
            })
            .expect("keeping is legal");
    }

    let mut leaks = Vec::new();
    let mut check_board = |state: &GameState, moment: &str| {
        assert_eq!(
            state.match_phase,
            MatchPhase::BetweenGames,
            "reach: {moment}"
        );
        let hand = hand_of(state, P1);
        assert!(!hand.is_empty(), "reach: the loser still holds cards");
        for id in hand {
            assert_eq!(state.objects[&id].name, "Mountain");
            assert_eq!(viewed_name(state, P1, id), "Mountain", "own hand, {moment}");
            for viewer in [P0, WATCHER] {
                if viewed_name(state, viewer, id) != HIDDEN {
                    leaks.push(format!("{viewer:?} reads {id:?} {moment}"));
                }
            }
        }
    };

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("conceding game one is legal");
    check_board(runner.state(), "right after the concession");
    for (player, name) in [(P0, "Island"), (P1, "Mountain")] {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::BetweenGamesSideboard { player: asked, .. } if asked == player
            ),
            "reach: {player:?} sideboards"
        );
        runner
            .act(GameAction::SubmitSideboard {
                main: vec![DeckCardCount {
                    name: name.to_string(),
                    count: 60,
                }],
                sideboard: vec![],
            })
            .expect("keeping the deck as it was is legal");
        check_board(runner.state(), &format!("after {player:?} sideboarded"));
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::BetweenGamesChoosePlayDraw { player: P1, .. }
        ),
        "reach: the loser chooses who plays first"
    );

    runner
        .act(GameAction::ChoosePlayDraw { play_first: true })
        .expect("choosing to play first starts game two");
    let state = runner.state();
    assert_eq!(state.match_phase, MatchPhase::InGame, "reach: game two");
    assert_eq!(state.game_number, 2);
    let hand = hand_of(state, P1);
    assert!(!hand.is_empty(), "reach: the new hand is drawn");
    for id in hand {
        assert_eq!(viewed_name(state, P1, id), "Mountain");
        assert_eq!(viewed_name(state, P0, id), HIDDEN);
    }

    // Losing game two as well ends the match, and with it the reason to hide the hand.
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("conceding game two is legal");
    let state = runner.state();
    assert_eq!(state.match_phase, MatchPhase::Completed, "reach: 2 to 0");
    let last_hand = hand_of(state, P1);
    assert!(
        !last_hand.is_empty(),
        "reach: the loser still holds their last hand"
    );
    for id in last_hand {
        for viewer in [P0, P1, WATCHER] {
            assert_eq!(
                viewed_name(state, viewer, id),
                "Mountain",
                "{viewer:?} reads the last hand of a finished match"
            );
        }
    }

    assert_no_leaks(vec![leaks]);
}

/// Once the match is over for good, the hand the loser still holds is shown to everybody. That
/// is a choice of this program, not a rule; the winner's hand stays hidden (CR 402.3).
#[test]
fn a_decided_match_shows_the_losers_last_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P1, 3);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    add_cards(&mut scenario, P0, "Mountain", Zone::Battlefield, 1);
    let winners_card = scenario.add_real_card(P0, "Hill Giant", Zone::Hand, db());
    let losers_card = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db());
    let mut runner = scenario.build();

    runner.cast(bolt).target_player(P1).commit();
    resolve_stack(&mut runner);

    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) }),
        "reach: Lightning Bolt won the game"
    );
    assert_eq!(state.match_phase, MatchPhase::Completed);
    assert_eq!(state.objects[&losers_card].zone, Zone::Hand);
    for viewer in [P0, P1, WATCHER] {
        assert_eq!(
            viewed_name(state, viewer, losers_card),
            "Shivan Dragon",
            "{viewer:?} reads the loser's last hand"
        );
    }
    assert_eq!(viewed_name(state, P0, winners_card), "Hill Giant");
    assert!(
        !state_json(state, P1).contains("Hill Giant"),
        "the loser does not read the winner's hand"
    );
}

/// Flame Rift: "Flame Rift deals 4 damage to each player." Both lose, so the game is a draw, and
/// both last hands are shown.
#[test]
fn a_drawn_match_shows_both_last_hands() {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_life(P0, 4)
        .with_life(P1, 4);
    let rift = scenario.add_real_card(P0, "Flame Rift", Zone::Hand, db());
    add_cards(&mut scenario, P0, "Mountain", Zone::Battlefield, 2);
    let giant = scenario.add_real_card(P0, "Hill Giant", Zone::Hand, db());
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db());
    let mut runner = scenario.build();

    runner.cast(rift).commit();
    resolve_stack(&mut runner);

    let state = runner.state();
    assert_eq!(
        state.waiting_for,
        WaitingFor::GameOver { winner: None },
        "reach: the game is a draw"
    );
    assert_eq!(state.match_phase, MatchPhase::Completed);
    for (card, name) in [(giant, "Hill Giant"), (dragon, "Shivan Dragon")] {
        assert_eq!(state.objects[&card].zone, Zone::Hand);
        for viewer in [P0, P1, WATCHER] {
            assert_eq!(
                viewed_name(state, viewer, card),
                name,
                "{viewer:?} reads it"
            );
        }
    }
}

/// CR 800.4a: in a game that began with three players, everybody who loses leaves it, the last
/// one too. Their hands went with them, so the end of the game shows neither.
#[test]
fn the_end_of_a_three_player_game_shows_no_leavers_hand() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1, P2]);
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db());
    let angel = scenario.add_real_card(P2, "Serra Angel", Zone::Hand, db());
    let mut runner = scenario.build();

    let first = concede(&mut runner, P1);
    let mut last = concede(&mut runner, P2);
    last.events.splice(0..0, first.events);

    assert_eq!(
        last.state.waiting_for,
        WaitingFor::GameOver { winner: Some(P0) },
        "reach: P0 won the game"
    );
    assert_eq!(last.state.match_phase, MatchPhase::Completed);
    last.assert_still_named(dragon, &[P1]);
    last.assert_still_named(angel, &[P2]);
    assert_no_leaks(vec![
        last.leaks(dragon, &[P0, P2, WATCHER]),
        last.leaks(angel, &[P0, P1, WATCHER]),
    ]);
}

// ---------------------------------------------------------------------------
// Watching a one-against-many game
// ---------------------------------------------------------------------------

/// One hero plays a land while each of `holders` holds a card of their own. Teammates read each
/// other's hands (CR 808.5), nobody reads across the table (CR 402.3), and a watcher, who sits
/// on neither side, reads nothing.
fn assert_watcher_reads_no_hand(
    format: FormatConfig,
    seats: u8,
    heroes: &[PlayerId],
    holders: &[PlayerId],
) {
    let mut scenario = GameScenario::new_with_format(format, seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    // A Horde without cards has lost, so every library gets some.
    for seat in 0..seats {
        add_cards(&mut scenario, PlayerId(seat), "Forest", Zone::Library, 2);
    }
    let held: Vec<(PlayerId, ObjectId, &str)> = holders
        .iter()
        .zip(["Shivan Dragon", "Serra Angel", "Craw Wurm", "Hill Giant"])
        .map(|(&holder, name)| {
            let id = scenario.add_real_card(holder, name, Zone::Hand, db());
            (holder, id, name)
        })
        .collect();
    assert_eq!(held.len(), holders.len(), "one distinct card per holder");
    let land = scenario.add_real_card(heroes[0], "Forest", Zone::Hand, db());
    let mut runner = scenario.build();
    give_turn_to(&mut runner, heroes[0]);

    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("a hero may play a land in their main phase");

    let state = runner.state();
    assert_eq!(
        state.objects[&land].zone,
        Zone::Battlefield,
        "reach: the land was played"
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "reach: the game goes on, got {:?}",
        state.waiting_for
    );
    let mut leaks = Vec::new();
    for &(owner, id, name) in &held {
        assert_eq!(state.objects[&id].name, name);
        assert_eq!(state.objects[&id].zone, Zone::Hand);
        for viewer in (0..seats).map(PlayerId) {
            let same_side =
                viewer == owner || (heroes.contains(&viewer) && heroes.contains(&owner));
            assert_eq!(
                viewed_name(state, viewer, id),
                if same_side { name } else { HIDDEN },
                "{viewer:?} looks at {owner:?}'s hand"
            );
        }
        if state_json(state, WATCHER).contains(name) {
            leaks.push(format!("a watcher reads {owner:?}'s {name}"));
        }
    }
    assert_no_leaks(vec![leaks]);
}

#[test]
fn a_watcher_of_archenemy_reads_no_hand() {
    assert_watcher_reads_no_hand(FormatConfig::archenemy(), 3, &[P1, P2], &[P0, P1, P2]);
}

#[test]
fn a_watcher_of_archenemy_commander_reads_no_hand() {
    assert_watcher_reads_no_hand(
        FormatConfig::archenemy_commander(),
        4,
        &[P1, P2, P3],
        &[P0, P1, P2, P3],
    );
}

/// The archenemy concedes, so the heroes win. A finished match opens the hands of eliminated
/// players alone, and the winners' hands stay hidden from the archenemy and a watcher
/// (CR 402.3).
#[test]
fn the_end_of_an_archenemy_game_opens_no_heros_hand() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy(), 3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario, &[P0, P1, P2]);
    let held = [(P1, "Shivan Dragon"), (P2, "Serra Angel")]
        .map(|(hero, name)| (scenario.add_real_card(hero, name, Zone::Hand, db()), name));
    let mut runner = scenario.build();

    let last = concede(&mut runner, P0);
    assert!(
        matches!(last.state.waiting_for, WaitingFor::GameOver { .. }),
        "reach: the heroes won, got {:?}",
        last.state.waiting_for
    );
    assert_eq!(last.state.match_phase, MatchPhase::Completed);
    let mut leaks = Vec::new();
    for (id, name) in held {
        assert_eq!(
            last.state.objects[&id].zone,
            Zone::Hand,
            "reach: a winner still holds {name}"
        );
        for hero in [P1, P2] {
            assert_eq!(viewed_name(&last.state, hero, id), name);
        }
        leaks.push(last.leaks(id, &[P0, WATCHER]));
        leaks.push(last.unseated_leaks(id));
    }
    assert_no_leaks(leaks);
}

/// The Horde plays from its library and has no hand, so only the survivors hold cards.
#[test]
fn a_watcher_of_a_horde_game_reads_no_hand() {
    assert_watcher_reads_no_hand(
        FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset()),
        3,
        &[P1, P2],
        &[P1, P2],
    );
}

/// Two allied Hordes in seats 0 and 1 against the survivors in seats 2 and 3.
#[test]
fn a_watcher_of_a_two_horde_game_reads_no_hand() {
    assert_watcher_reads_no_hand(
        FormatConfig::horde(ChallengeDeck::LotrTwoTowersHorde.default_ruleset()),
        4,
        &[P2, P3],
        &[P2, P3],
    );
}

// ---------------------------------------------------------------------------
// A player leaves a game of three or more
// ---------------------------------------------------------------------------

/// P1 has one card in every zone a player can keep cards in.
struct LeaverBoard {
    runner: GameRunner,
    bolt: ObjectId,
    dragon: ObjectId,
    angel: ObjectId,
    public: Vec<(ObjectId, &'static str, Zone)>,
}

fn leaver_board() -> LeaverBoard {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain).with_life(P1, 3);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    add_cards(&mut scenario, P0, "Mountain", Zone::Battlefield, 1);
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db());
    let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Library, db());
    let public = [
        ("Craw Wurm", Zone::Graveyard),
        ("Hill Giant", Zone::Battlefield),
        ("Grizzly Bears", Zone::Exile),
    ]
    .into_iter()
    .map(|(name, zone)| (scenario.add_real_card(P1, name, zone, db()), name, zone))
    .collect();
    LeaverBoard {
        runner: scenario.build(),
        bolt,
        dragon,
        angel,
        public,
    }
}

/// CR 400.2 + CR 800.4a: leaving the game reveals neither the hand nor the library. The leaver
/// keeps seeing their own cards, and everybody keeps seeing the public ones.
fn assert_only_public_cards_are_named(
    departure: &Departure,
    dragon: ObjectId,
    angel: ObjectId,
    public: &[(ObjectId, &str, Zone)],
) {
    let everybody = [P0, P1, P2, WATCHER];
    departure.assert_left(P1, dragon, "Shivan Dragon", Zone::Hand);
    departure.assert_left(P1, angel, "Serra Angel", Zone::Library);
    departure.assert_no_pile(P1, &everybody);
    departure.assert_still_named(dragon, &[P1]);
    departure.assert_still_named(angel, &[P1]);
    let unseated = filter_state_for_unseated_viewer(&departure.state);
    for &(id, name, zone) in public {
        departure.assert_left(P1, id, name, zone);
        departure.assert_still_named(id, &everybody);
        assert_eq!(
            journaled_departure_names(&unseated, id),
            journaled_departure_names(&departure.state, id)
        );
    }

    let others = [P0, P2, WATCHER];
    assert_no_leaks(vec![
        departure.leaks(dragon, &others),
        departure.leaks(angel, &others),
        departure.unseated_leaks(dragon),
        departure.unseated_leaks(angel),
    ]);
}

#[test]
fn a_concession_reveals_neither_hand_nor_library() {
    let LeaverBoard {
        mut runner,
        dragon,
        angel,
        public,
        ..
    } = leaver_board();
    let departure = concede(&mut runner, P1);
    assert_only_public_cards_are_named(&departure, dragon, angel, &public);
}

/// The same for a player who loses to a state-based action.
#[test]
fn a_lethal_bolt_reveals_neither_hand_nor_library() {
    let LeaverBoard {
        mut runner,
        bolt,
        dragon,
        angel,
        public,
    } = leaver_board();
    runner.cast(bolt).target_player(P1).commit();
    let events = resolve_stack(&mut runner);
    let departure = Departure {
        state: runner.state().clone(),
        events,
    };
    assert_only_public_cards_are_named(&departure, dragon, angel, &public);
}

/// The journal of this turn's zone changes keeps the real names for the rules; a viewer's copy
/// of it must not.
#[test]
fn the_turn_journal_does_not_name_a_leavers_hidden_cards() {
    let LeaverBoard {
        mut runner, dragon, ..
    } = leaver_board();
    concede(&mut runner, P1);
    let journal_names_dragon = |state: &GameState| {
        state
            .zone_changes_this_turn
            .iter()
            .any(|record| record.object_id == dragon && record.name == "Shivan Dragon")
    };
    assert!(
        journal_names_dragon(runner.state()),
        "reach: the journal has the move"
    );
    assert!(journal_names_dragon(&filter_state_for_viewer(
        runner.state(),
        P1
    )));
    assert!(
        !journal_names_dragon(&filter_state_for_viewer(runner.state(), P0)),
        "P0's copy of the journal names Shivan Dragon"
    );
}

/// Telepathy: "Your opponents play with their hands revealed." CR 701.20a: the whole table saw
/// the hand, so it stays known. Nobody saw the library.
#[test]
fn a_hand_the_table_saw_stays_known_after_its_owner_leaves() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P2, "Telepathy", Zone::Battlefield, db());
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db());
    let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Library, db());
    let mut runner = scenario.build();
    // Continuous reveals are published at the end of an action.
    runner
        .act(GameAction::PassPriority)
        .expect("passing priority is legal");
    let others = [P0, P2, WATCHER];
    for viewer in others {
        assert_eq!(
            viewed_name(runner.state(), viewer, dragon),
            "Shivan Dragon",
            "reach: Telepathy shows the hand to {viewer:?}"
        );
        assert_eq!(viewed_name(runner.state(), viewer, angel), HIDDEN);
    }

    let departure = concede(&mut runner, P1);
    departure.assert_left(P1, dragon, "Shivan Dragon", Zone::Hand);
    departure.assert_left(P1, angel, "Serra Angel", Zone::Library);
    departure.assert_no_pile(P1, &others);
    departure.assert_still_named(dragon, &[P0, P1, P2, WATCHER]);
    assert_no_leaks(vec![departure.leaks(angel, &others)]);
}

/// Courser of Kruphix: "Play with the top card of your library revealed." Only the top card is
/// public; the one below it was never shown.
#[test]
fn only_the_revealed_top_card_of_a_leavers_library_stays_known() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P1, "Courser of Kruphix", Zone::Battlefield, db());
    let top = scenario.add_real_card(P1, "Craw Wurm", Zone::Library, db());
    let second = scenario.add_real_card(P1, "Serra Angel", Zone::Library, db());
    let mut runner = scenario.build();
    // Continuous reveals are published at the end of an action.
    runner
        .act(GameAction::PassPriority)
        .expect("passing priority is legal");
    let others = [P0, P2, WATCHER];
    for viewer in others {
        assert_eq!(
            viewed_name(runner.state(), viewer, top),
            "Craw Wurm",
            "reach: Courser of Kruphix shows the top card to {viewer:?}"
        );
        assert_eq!(viewed_name(runner.state(), viewer, second), HIDDEN);
    }

    let departure = concede(&mut runner, P1);
    departure.assert_left(P1, top, "Craw Wurm", Zone::Library);
    departure.assert_left(P1, second, "Serra Angel", Zone::Library);
    departure.assert_no_pile(P1, &others);
    departure.assert_still_named(top, &[P0, P1, P2, WATCHER]);
    assert_no_leaks(vec![departure.leaks(second, &others)]);
}

/// CR 808.5, which Archenemy uses through CR 904.2: teammates may review each other's hands, so
/// the teammate keeps the hand they could see. A library is nobody's to look at (CR 401.2).
#[test]
fn a_teammate_keeps_the_leavers_hand_but_not_the_library() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy(), 3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    add_cards(&mut scenario, P0, "Forest", Zone::Library, 2);
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db());
    let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Library, db());
    let teammates_card = scenario.add_real_card(P2, "Craw Wurm", Zone::Hand, db());
    let mut runner = scenario.build();
    give_turn_to(&mut runner, P2);
    assert_eq!(viewed_name(runner.state(), P2, dragon), "Shivan Dragon");
    assert_eq!(viewed_name(runner.state(), P0, dragon), HIDDEN);

    let departure = concede(&mut runner, P1);
    departure.assert_left(P1, dragon, "Shivan Dragon", Zone::Hand);
    departure.assert_left(P1, angel, "Serra Angel", Zone::Library);
    departure.assert_no_pile(P1, &[P0, P1, P2, WATCHER]);
    departure.assert_still_named(dragon, &[P1, P2]);
    departure.assert_still_named(angel, &[P1]);
    assert_eq!(
        viewed_name(&departure.state, P1, teammates_card),
        "Craw Wurm",
        "the player who left is still on the team"
    );
    assert_no_leaks(vec![
        departure.leaks(dragon, &[P0, WATCHER]),
        departure.leaks(angel, &[P0, P2, WATCHER]),
    ]);
}

/// Peek: "Look at target player's hand." CR 701.20e: the look is shown to P0 alone. P0 casts it
/// on P1, who then concedes.
fn peeked_at_and_conceded() -> (Departure, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let peek = scenario.add_real_card(P0, "Peek", Zone::Hand, db());
    add_cards(&mut scenario, P0, "Island", Zone::Battlefield, 1);
    add_cards(&mut scenario, P0, "Island", Zone::Library, 2);
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db());
    let mut runner = scenario.build();
    runner.cast(peek).target_player(P1).commit();
    resolve_stack(&mut runner);
    assert_eq!(
        viewed_name(runner.state(), P0, dragon),
        "Shivan Dragon",
        "reach: Peek showed P0 the hand"
    );
    for viewer in [P2, WATCHER] {
        assert_eq!(viewed_name(runner.state(), viewer, dragon), HIDDEN);
    }
    let departure = concede(&mut runner, P1);
    departure.assert_left(P1, dragon, "Shivan Dragon", Zone::Hand);
    (departure, dragon)
}

fn assert_only_the_peeker_knows(departure: &Departure, dragon: ObjectId) {
    departure.assert_no_pile(P1, &[P0, P1, P2, WATCHER]);
    departure.assert_still_named(dragon, &[P0, P1]);
    assert_no_leaks(vec![departure.leaks(dragon, &[P2, WATCHER])]);
}

#[test]
fn a_hand_one_player_looked_at_stays_known_to_that_player_alone() {
    let (departure, dragon) = peeked_at_and_conceded();
    assert_only_the_peeker_knows(&departure, dragon);
}

/// A saved game keeps who knew the card.
#[test]
fn a_restored_save_keeps_who_knew_a_leavers_card() {
    let (Departure { state, events }, dragon) = peeked_at_and_conceded();
    let save = serde_json::to_value(PersistedGameState::capture(state)).expect("the game saves");
    let restored = serde_json::from_value::<PersistedGameState>(save)
        .expect("the save parses")
        .into_game_state()
        .expect("the save restores");
    assert!(left_the_game(&restored, dragon));
    assert_only_the_peeker_knows(
        &Departure {
            state: restored,
            events,
        },
        dragon,
    );
}

/// A save from before the engine kept this list still loads. Nothing in it marks the leaver's
/// card as hidden, so the record of its departure then reads as that of any public card.
#[test]
fn a_save_without_the_departed_card_list_still_loads() {
    let (Departure { state, .. }, dragon) = peeked_at_and_conceded();
    let mut save =
        serde_json::to_value(PersistedGameState::capture(state)).expect("the game saves");
    let removed = save["state"]
        .as_object_mut()
        .expect("the save holds the state as an object")
        .remove(DEPARTED_CARD_LIST);
    assert!(
        removed.is_some_and(|list| list.as_array().is_some_and(|list| list.len() == 1)),
        "reach: the save marks Shivan Dragon"
    );
    let restored = serde_json::from_value::<PersistedGameState>(save)
        .expect("the older save parses")
        .into_game_state()
        .expect("the older save restores");
    assert_eq!(
        journaled_departure_names(&filter_state_for_viewer(&restored, P2), dragon),
        ["Shivan Dragon"]
    );
}

/// A saved game lists which departed cards to hide, and which objects each player took along.
/// Both lists are for the engine alone. No viewer receives either, and a restored game keeps
/// them to itself too.
#[test]
fn no_viewer_is_sent_the_lists_of_departed_cards() {
    let (Departure { state, .. }, dragon) = peeked_at_and_conceded();
    let save =
        serde_json::to_value(PersistedGameState::capture(state.clone())).expect("the game saves");
    assert_eq!(
        save["state"][DEPARTED_CARD_LIST].as_array().map(Vec::len),
        Some(1),
        "reach: the save marks Shivan Dragon"
    );
    let taken_along = &save["state"]["players"][usize::from(P1.0)][DEPARTED_OBJECT_LIST];
    assert_eq!(taken_along.as_array().map(Vec::len), Some(1));
    assert_eq!(
        taken_along[0]["id"],
        serde_json::json!(dragon),
        "reach: the save keeps what P1 took along"
    );
    let restored = serde_json::from_value::<PersistedGameState>(save)
        .expect("the save parses")
        .into_game_state()
        .expect("the save restores");
    for state in [&state, &restored] {
        for list in [DEPARTED_CARD_LIST, DEPARTED_OBJECT_LIST] {
            for viewer in [P0, P1, P2, WATCHER] {
                assert!(
                    !state_json(state, viewer).contains(list),
                    "{viewer:?} is sent {list}"
                );
            }
            assert!(!unseated_json(state).contains(list), "{list}");
        }
    }
}

/// A save by the engine as it was before departed cards left the game (see the fixture's
/// `.provenance`): P0 looked at P1's hand with Peek, P1 conceded, and Shivan Dragon lies in
/// exile, marked as hidden. It must still read as a card back to whoever did not know it.
/// Pull from Eternity then moves it to a graveyard, where it is a new object that everybody
/// sees (CR 400.7, CR 404.2).
#[test]
fn a_hand_card_an_older_save_kept_in_exile_stays_hidden() {
    let save = include_str!("../fixtures/legacy_saves/departed_hand_main_256045a2c9.json");
    assert!(
        !save.contains(DEPARTED_OBJECT_LIST),
        "reach: the writer did not know the list"
    );
    let restored = serde_json::from_str::<PersistedGameState>(save)
        .expect("the older save parses")
        .into_game_state()
        .expect("the older save restores");
    let find = |name: &str| {
        restored
            .objects
            .values()
            .find(|object| object.name == name)
            .map(|object| object.id)
            .expect("reach: the card is in the save")
    };
    let (dragon, pull) = (find("Shivan Dragon"), find("Pull from Eternity"));
    assert!(restored.eliminated_players.contains(&P1), "reach: P1 left");
    assert_eq!(restored.objects[&dragon].owner, P1);
    assert!(restored.exile.contains(&dragon), "reach: still in exile");

    for viewer in [P0, P1] {
        assert_eq!(viewed_name(&restored, viewer, dragon), "Shivan Dragon");
    }
    for viewer in [P2, WATCHER] {
        assert_eq!(viewed_name(&restored, viewer, dragon), HIDDEN);
        assert!(
            !state_json(&restored, viewer).contains("Shivan Dragon"),
            "{viewer:?} reads the card"
        );
    }
    assert!(!unseated_json(&restored).contains("Shivan Dragon"));

    let mut runner = GameRunner::from_state(restored);
    runner.cast(pull).target_object(dragon).resolve();
    assert_eq!(runner.state().objects[&dragon].zone, Zone::Graveyard);
    for viewer in [P0, P1, P2, WATCHER] {
        assert_eq!(viewed_name(runner.state(), viewer, dragon), "Shivan Dragon");
    }
}

/// Malevolent Rumble: "Reveal the top four cards of your library. You may put a permanent card
/// from among them into your hand." The table saw which card went to the hand (CR 701.20a), and
/// nothing else in that hand.
#[test]
fn a_card_revealed_on_its_way_to_the_hand_stays_known() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let rumble = scenario.add_real_card(P1, "Malevolent Rumble", Zone::Hand, db());
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db());
    add_cards(&mut scenario, P1, "Forest", Zone::Battlefield, 2);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db());
    add_cards(&mut scenario, P1, "Forest", Zone::Library, 3);
    let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Library, db());
    stock_libraries(&mut scenario, &[P0, P2]);
    let mut runner = scenario.build();
    give_turn_to(&mut runner, P1);

    runner.cast(rumble).commit();
    resolve_stack(&mut runner);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::DigChoice { player: P1, cards, .. }
                if cards.len() == 4 && cards.contains(&bears) && !cards.contains(&angel)
        ),
        "reach: P1 chooses among the four revealed cards, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards { cards: vec![bears] })
        .expect("taking a revealed permanent card is legal");
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: Malevolent Rumble finished"
    );
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    let others = [P0, P2, WATCHER];
    for viewer in others {
        assert_eq!(viewed_name(runner.state(), viewer, bears), "Grizzly Bears");
        assert_eq!(viewed_name(runner.state(), viewer, dragon), HIDDEN);
    }

    let departure = concede(&mut runner, P1);
    departure.assert_left(P1, bears, "Grizzly Bears", Zone::Hand);
    departure.assert_left(P1, dragon, "Shivan Dragon", Zone::Hand);
    departure.assert_no_pile(P1, &others);
    departure.assert_still_named(bears, &[P0, P1, P2, WATCHER]);
    assert_no_leaks(vec![departure.leaks(dragon, &others)]);
}

/// Flame Rift: "Flame Rift deals 4 damage to each player." P1 and P2 leave at the same moment,
/// so P1's Telepathy still counts for P2's hand, whichever of them the engine handles first.
#[test]
fn players_who_leave_together_keep_what_was_known_before_either_left() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_life(P1, 4)
        .with_life(P2, 4);
    let rift = scenario.add_real_card(P0, "Flame Rift", Zone::Hand, db());
    add_cards(&mut scenario, P0, "Mountain", Zone::Battlefield, 2);
    scenario.add_real_card(P1, "Telepathy", Zone::Battlefield, db());
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db());
    let giant = scenario.add_real_card(P2, "Hill Giant", Zone::Hand, db());
    let mut runner = scenario.build();

    runner.cast(rift).commit();
    let everybody = [P0, P1, P2, P3, WATCHER];
    for viewer in everybody {
        assert_eq!(
            viewed_name(runner.state(), viewer, giant),
            "Hill Giant",
            "reach: Telepathy shows P2's hand to {viewer:?}"
        );
    }
    let others = [P0, P3, WATCHER];
    for viewer in others {
        assert_eq!(viewed_name(runner.state(), viewer, dragon), HIDDEN);
    }
    let events = resolve_stack(&mut runner);

    let departure = Departure {
        state: runner.state().clone(),
        events,
    };
    departure.assert_left(P1, dragon, "Shivan Dragon", Zone::Hand);
    departure.assert_left(P2, giant, "Hill Giant", Zone::Hand);
    departure.assert_no_pile(P1, &everybody);
    departure.assert_no_pile(P2, &everybody);
    departure.assert_still_named(giant, &everybody);
    departure.assert_still_named(dragon, &[P1]);
    assert_no_leaks(vec![departure.leaks(dragon, &others)]);
}

/// Worst Fears: "(You see all cards that player could see and make all decisions for them.)"
/// CR 724.4: P0 saw P1's hand during the turn P0 controlled, and does not forget it.
#[test]
fn whoever_controlled_the_leavers_turn_keeps_the_hand_they_saw() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let fears = scenario.add_real_card(P0, "Worst Fears", Zone::Hand, db());
    add_cards(&mut scenario, P0, "Swamp", Zone::Battlefield, 8);
    // P1 draws for the turn before conceding.
    stock_libraries(&mut scenario, &[P0, P1, P2]);
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db());
    let mut runner = scenario.build();

    runner.cast(fears).target_player(P1).commit();
    resolve_stack(&mut runner);
    pass_to_main_phase_of(&mut runner, P1);
    assert_eq!(
        turn_decision_maker(runner.state()),
        P0,
        "reach: P0 controls P1's turn"
    );
    assert_eq!(viewed_name(runner.state(), P0, dragon), "Shivan Dragon");
    for viewer in [P2, WATCHER] {
        assert_eq!(viewed_name(runner.state(), viewer, dragon), HIDDEN);
    }

    let departure = concede(&mut runner, P1);
    departure.assert_left(P1, dragon, "Shivan Dragon", Zone::Hand);
    departure.assert_no_pile(P1, &[P0, P1, P2, WATCHER]);
    departure.assert_still_named(dragon, &[P0, P1]);
    assert_no_leaks(vec![departure.leaks(dragon, &[P2, WATCHER])]);
}

/// Duskmantle Seer: "At the beginning of your upkeep, each player reveals the top card of their
/// library, loses life equal to that card's mana value, then puts it into their hand." The card
/// that kills P1 is one the table has just seen (CR 701.20a); the rest of the hand is not.
#[test]
fn a_reveal_that_kills_its_owner_stays_known() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::Untap).with_life(P1, 6);
    scenario.add_real_card(P0, "Duskmantle Seer", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Library, db());
    scenario.add_real_card(P2, "Hill Giant", Zone::Library, db());
    for player in [P0, P1, P2] {
        add_cards(&mut scenario, player, "Island", Zone::Library, 1);
    }
    let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Hand, db());
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db());

    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    let others = [P0, P2, WATCHER];
    for viewer in others {
        assert_eq!(viewed_name(runner.state(), viewer, dragon), HIDDEN);
        assert_eq!(viewed_name(runner.state(), viewer, angel), HIDDEN);
    }
    let events = resolve_stack(&mut runner);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, GameEvent::CardsRevealed { player: P1, .. })),
        "reach: P1 revealed a card in the action that killed them"
    );

    let departure = Departure {
        state: runner.state().clone(),
        events,
    };
    departure.assert_left(P1, dragon, "Shivan Dragon", Zone::Hand);
    departure.assert_left(P1, angel, "Serra Angel", Zone::Hand);
    departure.assert_no_pile(P1, &others);
    departure.assert_still_named(dragon, &[P0, P1, P2, WATCHER]);
    assert_no_leaks(vec![departure.leaks(angel, &others)]);
}

/// The card lies face down in exile, and each of `backs` sees only a back.
fn assert_face_down_in_exile(state: &GameState, id: ObjectId, backs: &[PlayerId]) {
    let object = &state.objects[&id];
    assert_eq!(object.zone, Zone::Exile);
    assert!(object.face_down, "{} is face down", object.name);
    for &viewer in backs {
        assert_eq!(viewed_name(state, viewer, id), HIDDEN, "{viewer:?}");
    }
}

/// Necropotence: "Pay 1 life: Exile the top card of your library face down." CR 406.3: nobody may
/// look at that card, and its owner leaving does not turn it over.
#[test]
fn a_card_necropotence_exiled_stays_hidden_after_its_owner_leaves() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let necropotence = scenario.add_real_card(P1, "Necropotence", Zone::Battlefield, db());
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Library, db());
    stock_libraries(&mut scenario, &[P0, P1, P2]);
    let mut runner = scenario.build();
    give_turn_to(&mut runner, P1);
    runner.activate(necropotence, 0).resolve();
    let everybody = [P0, P1, P2, WATCHER];
    assert_face_down_in_exile(runner.state(), dragon, &everybody);

    let departure = concede(&mut runner, P1);
    departure.assert_left(P1, dragon, "Shivan Dragon", Zone::Exile);
    departure.assert_no_pile(P1, &everybody);
    departure.assert_still_named(dragon, &[P1]);
    assert_no_leaks(vec![
        departure.leaks(dragon, &[P0, P2, WATCHER]),
        departure.unseated_leaks(dragon),
    ]);
}

/// P1 foretells the card in their own turn.
fn foretell(runner: &mut GameRunner, id: ObjectId) {
    let card_id = runner.state().objects[&id].card_id;
    runner
        .act(GameAction::Foretell {
            object_id: id,
            card_id,
        })
        .expect("P1 may foretell a card in their main phase");
    assert!(runner.state().objects[&id].foretold, "reach: foretold");
}

/// CR 702.143f: "If a player leaves the game, all face-down foretold cards that player owns must
/// be revealed to all players."
fn assert_departure_reveals_foretold_doomskar(runner: &mut GameRunner, doomskar: ObjectId) {
    let everybody = [P0, P1, P2, WATCHER];
    let departure = concede(runner, P1);
    departure.assert_left(P1, doomskar, "Doomskar", Zone::Exile);
    departure.assert_no_pile(P1, &everybody);
    departure.assert_still_named(doomskar, &everybody);
    assert_eq!(
        journaled_departure_names(
            &filter_state_for_unseated_viewer(&departure.state),
            doomskar
        ),
        journaled_departure_names(&departure.state, doomskar)
    );
}

/// CR 702.143a: only its owner may look at a foretold card, until its owner leaves the game.
#[test]
fn a_foretold_card_is_revealed_when_its_owner_leaves() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let doomskar = scenario.add_real_card(P1, "Doomskar", Zone::Hand, db());
    add_cards(&mut scenario, P1, "Plains", Zone::Battlefield, 2);
    stock_libraries(&mut scenario, &[P0, P1, P2]);
    let mut runner = scenario.build();
    give_turn_to(&mut runner, P1);
    foretell(&mut runner, doomskar);
    assert_face_down_in_exile(runner.state(), doomskar, &[P0, P2, WATCHER]);
    assert_eq!(viewed_name(runner.state(), P1, doomskar), "Doomskar");

    assert_departure_reveals_foretold_doomskar(&mut runner, doomskar);
}

/// Worst Fears again (CR 724.4): that P0 could look at the foretold card already does not keep it
/// from the others.
#[test]
fn a_foretold_card_one_opponent_could_see_is_revealed_to_all() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let fears = scenario.add_real_card(P0, "Worst Fears", Zone::Hand, db());
    add_cards(&mut scenario, P0, "Swamp", Zone::Battlefield, 8);
    let doomskar = scenario.add_real_card(P1, "Doomskar", Zone::Hand, db());
    add_cards(&mut scenario, P1, "Plains", Zone::Battlefield, 2);
    // P1 draws for the turn before conceding.
    stock_libraries(&mut scenario, &[P0, P1, P2]);
    let mut runner = scenario.build();

    runner.cast(fears).target_player(P1).commit();
    resolve_stack(&mut runner);
    pass_to_main_phase_of(&mut runner, P1);
    assert_eq!(
        turn_decision_maker(runner.state()),
        P0,
        "reach: P0 controls P1's turn"
    );
    foretell(&mut runner, doomskar);
    assert_face_down_in_exile(runner.state(), doomskar, &[P2, WATCHER]);
    for viewer in [P0, P1] {
        assert_eq!(viewed_name(runner.state(), viewer, doomskar), "Doomskar");
    }

    assert_departure_reveals_foretold_doomskar(&mut runner, doomskar);
}

/// Gonti, Lord of Luxury: "When Gonti enters, look at the top four cards of target opponent's
/// library, exile one of them face down". `caster` casts it in their own turn, exiles `owner`'s
/// `name`, which is returned, and has one land left.
fn gonti_exiles(name: &str, caster: PlayerId, owner: PlayerId) -> (GameRunner, ObjectId) {
    gonti_exiles_with_lands(name, caster, owner, 1)
}

/// The same with `lands` untapped lands left.
fn gonti_exiles_with_lands(
    name: &str,
    caster: PlayerId,
    owner: PlayerId,
    lands: usize,
) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let gonti = scenario.add_real_card(caster, "Gonti, Lord of Luxury", Zone::Hand, db());
    add_cards(&mut scenario, caster, "Swamp", Zone::Battlefield, 4 + lands);
    let card = scenario.add_real_card(owner, name, Zone::Library, db());
    stock_libraries(&mut scenario, &[P0, P1, P2]);
    let mut runner = scenario.build();
    give_turn_to(&mut runner, caster);

    runner.cast(gonti).commit();
    resolve_stack(&mut runner);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if *player == caster
        ),
        "reach: Gonti asks for an opponent, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(owner)),
        })
        .expect("an opponent is a legal target");
    resolve_stack(&mut runner);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::DigChoice { player, cards, .. }
                if *player == caster && cards.len() == 4 && cards.contains(&card)
        ),
        "reach: Gonti's controller chooses among four cards, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards { cards: vec![card] })
        .expect("exiling one of the four is legal");
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: Gonti's ability finished"
    );
    assert_eq!(runner.state().objects[&card].owner, owner);
    assert_eq!(
        viewed_name(runner.state(), caster, card),
        name,
        "reach: Gonti's controller may look at the card"
    );
    (runner, card)
}

/// CR 406.3: a player once allowed to look at a face-down exiled card may keep looking at it.
#[test]
fn whoever_could_look_at_a_leavers_exiled_card_keeps_it() {
    let (mut runner, dragon) = gonti_exiles("Shivan Dragon", P0, P1);
    assert_face_down_in_exile(runner.state(), dragon, &[P1, P2, WATCHER]);

    let departure = concede(&mut runner, P1);
    departure.assert_left(P1, dragon, "Shivan Dragon", Zone::Exile);
    departure.assert_no_pile(P1, &[P0, P1, P2, WATCHER]);
    departure.assert_still_named(dragon, &[P0, P1]);
    assert_no_leaks(vec![
        departure.leaks(dragon, &[P2, WATCHER]),
        departure.unseated_leaks(dragon),
    ]);
    departure.assert_reveals(P1, &[]);
}

/// `caster` announces Lightning Bolt and stops at its target. P1, who owns the card, leaves.
/// CR 601.2a: the spell is on the stack for everybody to see, so nobody is shown a card back.
fn assert_leaver_keeps_no_secret_of_announced_bolt(
    runner: &mut GameRunner,
    caster: PlayerId,
    bolt: ObjectId,
    from: Zone,
) {
    let card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Lightning Bolt can be cast");
    let state = runner.state();
    assert!(
        matches!(
            &state.waiting_for,
            WaitingFor::TargetSelection { player, .. } if *player == caster
        ),
        "reach: Lightning Bolt asks for its target, got {:?}",
        state.waiting_for
    );
    assert!(
        state.stack.iter().any(|entry| entry.id == bolt),
        "reach: the spell is announced"
    );
    assert_eq!(state.objects[&bolt].zone, from, "reach: not paid for yet");

    let departure = concede(runner, P1);
    departure.assert_left(P1, bolt, "Lightning Bolt", from);
    departure.assert_still_named(bolt, &[P0, P1, P2, WATCHER]);
}

#[test]
fn a_leavers_card_announced_from_face_down_exile_is_public() {
    let (mut runner, bolt) = gonti_exiles("Lightning Bolt", P0, P1);
    assert_face_down_in_exile(runner.state(), bolt, &[P1, P2, WATCHER]);
    assert_leaver_keeps_no_secret_of_announced_bolt(&mut runner, P0, bolt, Zone::Exile);
}

#[test]
fn a_spell_its_caster_announced_from_hand_before_leaving_is_public() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db());
    add_cards(&mut scenario, P1, "Mountain", Zone::Battlefield, 1);
    stock_libraries(&mut scenario, &[P0, P1, P2]);
    let mut runner = scenario.build();
    give_turn_to(&mut runner, P1);
    assert_leaver_keeps_no_secret_of_announced_bolt(&mut runner, P1, bolt, Zone::Hand);
}

/// Begins to cast `card`, face down or face up, paying by hand.
fn begin_to_cast(runner: &mut GameRunner, card: ObjectId, face_down: bool) {
    let card_id = runner.state().objects[&card].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("the card can be cast");
    loop {
        let action = match runner.state().waiting_for {
            WaitingFor::AlternativeCastChoice { .. } => GameAction::ChooseAlternativeCast {
                choice: if face_down {
                    AlternativeCastDecision::Alternative
                } else {
                    AlternativeCastDecision::Normal
                },
            },
            WaitingFor::ModalFaceChoice { .. } => GameAction::ChooseModalFace { back_face: false },
            _ => break,
        };
        runner.act(action).expect("the choice is legal");
    }
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::ManaPayment { .. }),
        "reach: the spell is being paid for, got {:?}",
        state.waiting_for
    );
    assert!(state.stack.iter().any(|entry| entry.id == card));
}

/// Pays for the spell with everything its caster has.
fn pay_for(runner: &mut GameRunner, card: ObjectId) {
    for _ in 0..12 {
        if runner.state().objects[&card].zone == Zone::Stack {
            return;
        }
        let tap = legal_actions_full(runner.state())
            .2
            .into_values()
            .flatten()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .unwrap_or(GameAction::PassPriority);
        runner.act(tap).expect("the caster is paying");
    }
    panic!("the spell was never paid for");
}

/// CR 708.9: the owner of a face-down spell leaves, and everybody is told what it was. Culvert
/// Ambusher has "Disguise {4}{G}", so P0 may cast it face down out of Gonti's exile (CR 702.168b).
/// It is a spell from its announcement on (CR 601.2a), paid for or not.
#[test]
fn a_face_down_spell_is_revealed_when_its_owner_leaves() {
    for paid in [false, true] {
        let (mut runner, ambusher) = gonti_exiles_with_lands("Culvert Ambusher", P0, P1, 6);
        begin_to_cast(&mut runner, ambusher, true);
        if paid {
            pay_for(&mut runner, ambusher);
        }
        for viewer in [P2, WATCHER] {
            assert!(
                !state_json(runner.state(), viewer).contains("Culvert Ambusher"),
                "reach: {viewer:?} does not know the spell"
            );
        }
        let departure = concede(&mut runner, P1);
        assert!(left_the_game(&departure.state, ambusher));
        departure.assert_reveals(P1, &[(ambusher, "Culvert Ambusher")]);
    }
}

/// The same when the owner was casting it, from their hand.
#[test]
fn a_leavers_own_face_down_spell_is_revealed() {
    for paid in [false, true] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let ambusher = scenario.add_real_card(P1, "Culvert Ambusher", Zone::Hand, db());
        add_cards(&mut scenario, P1, "Forest", Zone::Battlefield, 5);
        stock_libraries(&mut scenario, &[P0, P1, P2]);
        let mut runner = scenario.build();
        give_turn_to(&mut runner, P1);
        begin_to_cast(&mut runner, ambusher, true);
        if paid {
            pay_for(&mut runner, ambusher);
        }
        let departure = concede(&mut runner, P1);
        assert!(left_the_game(&departure.state, ambusher));
        departure.assert_reveals(P1, &[(ambusher, "Culvert Ambusher")]);
    }
}

/// CR 406.3a: a card exiled face down is turned face up just before it is cast face up, so it is no
/// face-down spell and nothing is revealed when its owner leaves. In particular nobody is told the
/// name of its other face (Etali, Primal Sickness; Stomp).
#[test]
fn a_face_up_spell_from_face_down_exile_is_not_revealed() {
    for name in [
        "Etali, Primal Conqueror",
        "Bonecrusher Giant",
        "Culvert Ambusher",
    ] {
        for paid in [false, true] {
            let (mut runner, spell) = gonti_exiles_with_lands(name, P0, P1, 7);
            begin_to_cast(&mut runner, spell, false);
            if paid {
                pay_for(&mut runner, spell);
            }
            let departure = concede(&mut runner, P1);
            assert!(left_the_game(&departure.state, spell));
            departure.assert_reveals(P1, &[]);
        }
    }
}

/// The other way round: Gonti's controller leaves, and P2's card stays in exile face down
/// (CR 800.4a takes only what the leaver owns or controls).
/// P1 may still read it afterwards, which this test does not judge.
#[test]
fn a_card_a_leaver_exiled_face_down_does_not_open_up() {
    let (mut runner, dragon) = gonti_exiles("Shivan Dragon", P1, P2);
    let others = [P0, P2, WATCHER];
    assert_face_down_in_exile(runner.state(), dragon, &others);

    let departure = concede(&mut runner, P1);
    assert!(
        departure.state.eliminated_players.contains(&P1),
        "reach: P1 left the game"
    );
    assert!(
        !matches!(departure.state.waiting_for, WaitingFor::GameOver { .. }),
        "reach: the game goes on"
    );
    assert_face_down_in_exile(&departure.state, dragon, &others);
    assert_no_leaks(vec![
        departure.leaks(dragon, &others),
        departure.unseated_leaks(dragon),
    ]);
}

/// Manifest Dread: "Look at the top two cards of your library." Stops at P0's choice between
/// them. CR 701.20e: only P0 is shown the cards.
fn manifest_dread_choice() -> (GameRunner, [ObjectId; 2]) {
    manifest_dread_choice_with(|_| {})
}

fn manifest_dread_choice_with(
    add_more_cards: impl FnOnce(&mut GameScenario),
) -> (GameRunner, [ObjectId; 2]) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Manifest Dread", Zone::Hand, db());
    add_cards(&mut scenario, P0, "Forest", Zone::Battlefield, 2);
    let cards = ["Shivan Dragon", "Serra Angel"]
        .map(|name| scenario.add_real_card(P0, name, Zone::Library, db()));
    stock_libraries(&mut scenario, &[P0, P1, P2]);
    add_more_cards(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(spell).commit();
    resolve_stack(&mut runner);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ManifestDreadChoice { player: P0, cards: offered, .. }
                if offered.len() == 2 && cards.iter().all(|card| offered.contains(card))
        ),
        "reach: P0 chooses between the two cards, got {:?}",
        runner.state().waiting_for
    );
    (runner, cards)
}

#[test]
fn a_connection_without_a_seat_does_not_read_the_manifest_dread_cards() {
    let (runner, cards) = manifest_dread_choice();
    let state = runner.state();
    let unseated = unseated_json(state);
    let mut leaks = Vec::new();
    for (card, name) in cards.into_iter().zip(["Shivan Dragon", "Serra Angel"]) {
        assert_eq!(state.objects[&card].name, name);
        assert_eq!(viewed_name(state, P0, card), name, "the chooser looks");
        for viewer in [P1, P2, WATCHER] {
            assert_eq!(viewed_name(state, viewer, card), HIDDEN);
        }
        if unseated.contains(name) {
            leaks.push(format!("a connection without a seat reads {name}"));
        }
    }
    assert_no_leaks(vec![leaks]);
}

#[test]
fn conceding_during_manifest_dread_reveals_neither_card() {
    let (mut runner, [dragon, angel]) = manifest_dread_choice();
    let departure = concede(&mut runner, P0);
    departure.assert_left(P0, dragon, "Shivan Dragon", Zone::Library);
    departure.assert_left(P0, angel, "Serra Angel", Zone::Library);
    departure.assert_no_pile(P0, &[P0, P1, P2, WATCHER]);
    departure.assert_still_named(dragon, &[P0]);
    departure.assert_still_named(angel, &[P0]);
    let others = [P1, P2, WATCHER];
    assert_no_leaks(vec![
        departure.leaks(dragon, &others),
        departure.leaks(angel, &others),
        departure.unseated_leaks(dragon),
        departure.unseated_leaks(angel),
    ]);
}

/// CR 708.9: a face-down permanent is revealed to everybody when its owner leaves the game. The
/// card not chosen lies face up in the graveyard, for all to see.
#[test]
fn a_manifested_card_is_revealed_when_its_owner_leaves() {
    let (mut runner, [dragon, angel]) = manifest_dread_choice();
    runner
        .act(GameAction::SelectCards {
            cards: vec![dragon],
        })
        .expect("P0 may manifest either card");
    let state = runner.state();
    assert_eq!(state.objects[&dragon].zone, Zone::Battlefield);
    assert!(
        state.objects[&dragon].face_down,
        "reach: the card is manifested"
    );
    assert_eq!(state.objects[&angel].zone, Zone::Graveyard);
    for viewer in [P1, P2, WATCHER] {
        assert!(
            !state_json(state, viewer).contains("Shivan Dragon"),
            "reach: {viewer:?} does not know the manifested card"
        );
    }

    let departure = concede(&mut runner, P0);
    let everybody = [P0, P1, P2, WATCHER];
    departure.assert_left(P0, angel, "Serra Angel", Zone::Graveyard);
    departure.assert_still_named(angel, &everybody);
    assert!(left_the_game(&departure.state, dragon));
    departure.assert_reveals(P0, &[(dragon, "Shivan Dragon")]);
}

/// CR 731.2e + CR 708.9: Glowstone Recluse ("Mutate {3}{G}") merges over the manifested Shivan
/// Dragon. The permanent is face up and called Glowstone Recluse (CR 731.2a), and the Dragon
/// beneath is still a face-down component, so it is revealed when its owner leaves.
#[test]
fn a_manifested_card_beneath_a_mutating_creature_is_revealed_by_its_own_name() {
    let mut recluse = None;
    let (mut runner, [dragon, _]) = manifest_dread_choice_with(|scenario| {
        recluse = Some(scenario.add_real_card(P0, "Glowstone Recluse", Zone::Hand, db()));
        add_cards(scenario, P0, "Forest", Zone::Battlefield, 4);
    });
    let recluse = recluse.expect("the board was set up");
    runner
        .act(GameAction::SelectCards {
            cards: vec![dragon],
        })
        .expect("P0 may manifest either card");
    runner
        .cast(recluse)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(dragon)
        .resolve();
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .expect("P0 puts Glowstone Recluse on top");
    runner.advance_until_stack_empty();
    let merged = &runner.state().objects[&dragon];
    assert_eq!(merged.merged_components, [recluse, dragon], "reach");
    assert_eq!(merged.name, "Glowstone Recluse");
    assert!(!merged.face_down && merged.is_face_down_component());
    for viewer in [P1, P2, WATCHER] {
        assert!(
            !state_json(runner.state(), viewer).contains("Shivan Dragon"),
            "reach: {viewer:?} does not know the card beneath"
        );
    }

    let departure = concede(&mut runner, P0);
    assert!(left_the_game(&departure.state, recluse));
    assert!(left_the_game(&departure.state, dragon));
    departure.assert_reveals(P0, &[(dragon, "Shivan Dragon")]);
}

/// CR 724.4 speaks of objects in the game, and a card that left with its owner is no longer one
/// (CR 800.4a). P0 looked at it before; whoever controls P0's turn later did not.
#[test]
fn controlling_a_turn_does_not_show_what_that_player_knew_of_a_leavers_card() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let peek = scenario.add_real_card(P0, "Peek", Zone::Hand, db());
    let own_card = scenario.add_real_card(P0, "Hill Giant", Zone::Hand, db());
    add_cards(&mut scenario, P0, "Island", Zone::Battlefield, 1);
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db());
    let fears = scenario.add_real_card(P3, "Worst Fears", Zone::Hand, db());
    add_cards(&mut scenario, P3, "Swamp", Zone::Battlefield, 8);
    for player in [P0, P2, P3] {
        add_cards(&mut scenario, player, "Island", Zone::Library, 4);
    }
    let mut runner = scenario.build();

    runner.cast(peek).target_player(P1).commit();
    resolve_stack(&mut runner);
    assert_eq!(
        viewed_name(runner.state(), P0, dragon),
        "Shivan Dragon",
        "reach: Peek showed P0 the hand"
    );
    let departure = concede(&mut runner, P1);
    departure.assert_left(P1, dragon, "Shivan Dragon", Zone::Hand);
    departure.assert_no_pile(P1, &[P0, P1, P2, P3, WATCHER]);
    departure.assert_still_named(dragon, &[P0, P1]);

    pass_to_main_phase_of(&mut runner, P3);
    runner.cast(fears).target_player(P0).commit();
    resolve_stack(&mut runner);
    pass_to_main_phase_of(&mut runner, P0);
    let state = runner.state();
    assert_eq!(
        turn_decision_maker(state),
        P3,
        "reach: P3 controls P0's turn"
    );
    assert_eq!(
        viewed_name(state, P3, own_card),
        "Hill Giant",
        "reach: P3 sees P0's own hand"
    );

    let during_the_controlled_turn = Departure {
        state: state.clone(),
        events: departure.events.clone(),
    };
    during_the_controlled_turn.assert_still_named(dragon, &[P0, P1]);
    assert_no_leaks(vec![
        departure.leaks(dragon, &[P2, P3, WATCHER]),
        during_the_controlled_turn.leaks(dragon, &[P2, P3, WATCHER]),
    ]);
}
