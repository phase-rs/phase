//! CR 903.9b + CR 608.2c: "each player shuffles their hand (and graveyard)
//! into their library, then ..." wheels in a Commander game, where one seat's
//! move pauses on its owner's choice to put a commander into the command zone
//! instead.
//!
//! The paused seat's move is a staged zone-change population. Every seat still
//! finishes its own instruction, the after-scope tail still runs last, and a
//! "that many" draw counts only the cards that actually arrived in the library
//! (CR 614.6: a commander put into the command zone instead was never shuffled
//! in; a declined one was).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::format::FormatConfig;
use engine::types::game_state::{ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

// Verbatim Oracle text (MTGJSON AtomicCards).
const TIMETWISTER: &str = "Each player shuffles their hand and graveyard into their library, then draws seven cards. (Then put Timetwister into its owner's graveyard.)";
const TIME_REVERSAL: &str = "Each player shuffles their hand and graveyard into their library, then draws seven cards. Exile Time Reversal.";
const TIME_SPIRAL: &str = "Exile Time Spiral. Each player shuffles their hand and graveyard into their library, then draws seven cards. You untap up to six lands.";
const WINDS_OF_CHANGE: &str = "Each player shuffles the cards from their hand into their library, then draws that many cards.";
const THE_GREAT_AURORA: &str = "Each player shuffles all cards from their hand and all permanents they own into their library, then draws that many cards. Each player may put any number of land cards from their hand onto the battlefield. Exile The Great Aurora.";
const WHIRLPOOL_WARRIOR: &str = "When this creature enters, shuffle the cards from your hand into your library, then draw that many cards.\n{R}, Sacrifice this creature: Each player shuffles the cards from their hand into their library, then draws that many cards.";

/// CR 903.9b: the commander replacement's `OptionalBranch` contract.
const ACCEPT: usize = 0;
const DECLINE: usize = 1;

/// A Commander-format game in the precombat main phase.
fn commander_game(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Seat a player with the given hand, graveyard G1–G2 and library L1–L5.
fn seat(scenario: &mut GameScenario, player: PlayerId, hand: &[&str]) {
    scenario.with_cards_in_hand(player, hand);
    scenario.with_graveyard(player, &["G1", "G2"]);
    scenario.with_library_top(player, &["L1", "L2", "L3", "L4", "L5"]);
}

fn commander_in_hand(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_hand(player, &format!("P{} Commander", player.0), 3, 3)
        .as_legendary()
        .commander()
        .id()
}

/// A whole resolution: its events, in order the owners asked the CR 903.9b
/// question, and in order the players who declined a "may" instruction.
struct Resolution {
    events: Vec<GameEvent>,
    prompted: Vec<PlayerId>,
    declined_optional: Vec<PlayerId>,
}

/// Drive a started resolution to an empty stack through public actions,
/// answering each CR 903.9b commander prompt with the next of `answers`,
/// declining every "may" instruction, and choosing every offered land for
/// Time Spiral's "You untap up to six lands." (CR 608.2d: both choices are
/// made while the effect applies).
fn finish(runner: &mut GameRunner, mut events: Vec<GameEvent>, answers: &[usize]) -> Resolution {
    let mut prompted = Vec::new();
    let mut declined_optional = Vec::new();
    let mut answers = answers.iter().copied();
    for _ in 0..64 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { player, .. } => {
                declined_optional.push(*player);
                GameAction::DecideOptionalEffect { accept: false }
            }
            WaitingFor::EffectZoneChoice {
                cards,
                count,
                effect_kind: EffectKind::Untap,
                ..
            } => GameAction::SelectCards {
                cards: cards.iter().take(*count).copied().collect(),
            },
            WaitingFor::ReplacementChoice {
                player,
                kind: ReplacementChoiceKind::OptionalBranch,
                candidates,
                ..
            } => {
                crate::support::assert_legacy_replacement(
                    runner.state(),
                    engine::types::game_state::ReplacementChoiceKind::OptionalBranch,
                );
                let commander = candidates
                    .first()
                    .expect("the replacement names its commander")
                    .source_id;
                // CR 903.9b + CR 121.1: a declined commander shuffled into the
                // library may be drawn again, and that draw would put it into
                // its owner's hand, so the owner is asked again; the draw keeps
                // the card.
                let index = if runner.state().objects[&commander].zone == Zone::Library {
                    DECLINE
                } else {
                    prompted.push(*player);
                    answers
                        .next()
                        .expect("one answer is supplied per commander prompt")
                };
                GameAction::ChooseReplacement { index }
            }
            other => panic!("unexpected prompt during resolution: {other:?}"),
        };
        events.extend(
            runner
                .act(action)
                .expect("the public action is accepted")
                .events,
        );
    }
    assert_eq!(answers.next(), None, "every supplied answer was asked for");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution completes at a Priority window, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack is empty");
    Resolution {
        events,
        prompted,
        declined_optional,
    }
}

/// Cast `spell` and drive it to completion.
fn cast_and_finish(runner: &mut GameRunner, spell: ObjectId, answers: &[usize]) -> Resolution {
    let events = runner.cast(spell).resolve().events().to_vec();
    finish(runner, events, answers)
}

fn drawn(runner: &GameRunner) -> Vec<u32> {
    runner
        .state()
        .players
        .iter()
        .map(|player| player.cards_drawn_this_turn)
        .collect()
}

/// Each player's draws across the resolution, in seat order.
fn draws_since(runner: &GameRunner, before: &[u32]) -> Vec<u32> {
    drawn(runner)
        .iter()
        .zip(before)
        .map(|(after, before)| after - before)
        .collect()
}

fn hand_and_library(runner: &GameRunner, player: PlayerId) -> (usize, usize) {
    let state = &runner.state().players[player.0 as usize];
    (state.hand.len(), state.library.len())
}

fn shuffled_players(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some(*player_id),
            _ => None,
        })
        .collect()
}

fn shuffle_index(events: &[GameEvent], player: PlayerId) -> usize {
    events
        .iter()
        .position(|event| {
            matches!(event, GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } if *player_id == player)
        })
        .unwrap_or_else(|| panic!("P{} shuffled their library", player.0))
}

fn draw_indices(events: &[GameEvent], player: PlayerId) -> Vec<usize> {
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::CardDrawn { player_id, .. } if *player_id == player => Some(index),
            _ => None,
        })
        .collect()
}

/// CR 608.2c: a player draws only after that player's own shuffle.
fn assert_draws_follow_own_shuffle(events: &[GameEvent], players: &[PlayerId]) {
    for &player in players {
        let first_draw = *draw_indices(events, player)
            .first()
            .unwrap_or_else(|| panic!("P{} drew", player.0));
        assert!(
            shuffle_index(events, player) < first_draw,
            "P{}'s first draw follows their own shuffle",
            player.0
        );
    }
}

fn zone_change_index(events: &[GameEvent], object: ObjectId, to: Zone) -> usize {
    events
        .iter()
        .position(|event| {
            matches!(event, GameEvent::ZoneChanged { object_id, to: zone, .. }
                if *object_id == object && *zone == to)
        })
        .unwrap_or_else(|| panic!("{object:?} moved to {to:?}"))
}

fn assert_not_in_command(runner: &GameRunner, commander: ObjectId) {
    let zone = runner.state().objects[&commander].zone;
    assert!(
        matches!(zone, Zone::Library | Zone::Hand),
        "a declined commander is shuffled in (and may be redrawn), got {zone:?}"
    );
}

fn timetwister_at_commander_prompt(
    players: u8,
) -> (GameRunner, ObjectId, ObjectId, Vec<GameEvent>) {
    let mut scenario = commander_game(players);
    let spell = scenario.add_real_card(
        P0,
        "Timetwister",
        Zone::Hand,
        crate::support::shared_card_db().expect("integration card fixture"),
    );
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 3],
    );
    for player in (0..players).map(PlayerId) {
        seat(&mut scenario, player, &["H1", "H2", "H3"]);
    }
    let commander = commander_in_hand(&mut scenario, P1);
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).resolve();
    let WaitingFor::ReplacementChoice {
        player: P1,
        kind: ReplacementChoiceKind::OptionalBranch,
        candidates,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "expected P1's commander prompt, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(candidates.first().unwrap().source_id, commander);
    (runner, spell, commander, outcome.events().to_vec())
}

#[test]
fn timetwister_last_seat_commander_prompt_precedes_every_draw() {
    let mut draws_before_prompt = Vec::new();
    for answer in [ACCEPT, DECLINE] {
        let (mut runner, spell, commander, events) = timetwister_at_commander_prompt(2);
        draws_before_prompt.push(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::CardDrawn { .. }))
                .count(),
        );
        let resolution = finish(&mut runner, events, &[answer]);
        assert_eq!(resolution.prompted, [P1]);
        if answer == ACCEPT {
            assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
        } else {
            assert_not_in_command(&runner, commander);
        }
        assert_eq!(drawn(&runner), [7, 7]);
        let spell_exit = zone_change_index(&resolution.events, spell, Zone::Graveyard);
        assert!(draw_indices(&resolution.events, P1)[6] < spell_exit);
    }
    // CR 903.9b + CR 608.2e: both answers settle the shuffle round first.
    assert_eq!(draws_before_prompt, [0, 0]);
}

#[test]
fn timetwister_continues_when_a_player_concedes_at_the_commander_prompt() {
    let (mut runner, spell, _, before) = timetwister_at_commander_prompt(3);
    let events = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 can concede at their commander prompt")
        .events;
    let resolution = finish(&mut runner, events, &[]);
    assert!(resolution.prompted.is_empty());
    assert!(runner.state().eliminated_players.contains(&P1));
    assert!(!shuffled_players(&before).contains(&P2));
    let concession = resolution
        .events
        .iter()
        .position(|event| matches!(event, GameEvent::PlayerLost { player_id: P1, .. }))
        .expect("P1's loss is published");
    assert!(concession < shuffle_index(&resolution.events, P2));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    let after_draws = [P0, P1, P2].map(|player| draw_indices(&resolution.events, player).len());
    // CR 104.3a + CR 608.2e: the draw round begins after the concession and
    // after the remaining player shuffles.
    assert_eq!(
        (
            [P0, P1, P2].map(|player| draw_indices(&before, player).len()),
            after_draws
        ),
        ([0, 0, 0], [7, 0, 7])
    );
    assert!(shuffle_index(&resolution.events, P2) < draw_indices(&resolution.events, P0)[0]);
}

/// CR 903.9b + CR 608.2c: seat 0's move pauses on the commander choice; the
/// owner puts it into the command zone, and both seats still shuffle and draw
/// seven, each drawing after their own shuffle.
#[test]
fn timetwister_seat_zero_commander_accept_completes_every_seat() {
    let mut scenario = commander_game(2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Timetwister", false, TIMETWISTER)
        .id();
    seat(&mut scenario, P0, &["H1", "H2", "H3"]);
    seat(&mut scenario, P1, &["H1", "H2", "H3"]);
    let commander = commander_in_hand(&mut scenario, P0);
    let mut runner = scenario.build();

    let resolution = cast_and_finish(&mut runner, spell, &[ACCEPT]);

    assert_eq!(resolution.prompted, [P0]);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    // P0: library 5 + hand 3 + graveyard 2 = 10, then draws 7.
    assert_eq!(hand_and_library(&runner, P0), (7, 3));
    assert_eq!(hand_and_library(&runner, P1), (7, 3));
    let graveyard = |player: PlayerId| -> Vec<ObjectId> {
        runner.state().players[player.0 as usize]
            .graveyard
            .iter()
            .copied()
            .collect()
    };
    assert_eq!(
        graveyard(P0),
        [spell],
        "Timetwister is not shuffled in by its own effect"
    );
    assert!(graveyard(P1).is_empty());
    assert_eq!(shuffled_players(&resolution.events), [P0, P1]);
    assert_draws_follow_own_shuffle(&resolution.events, &[P0, P1]);
}

/// CR 903.9b: declining keeps the requested library destination.
#[test]
fn timetwister_seat_zero_commander_decline_shuffles_it_in() {
    let mut scenario = commander_game(2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Timetwister", false, TIMETWISTER)
        .id();
    seat(&mut scenario, P0, &["H1", "H2", "H3"]);
    seat(&mut scenario, P1, &["H1", "H2", "H3"]);
    let commander = commander_in_hand(&mut scenario, P0);
    let mut runner = scenario.build();

    let resolution = cast_and_finish(&mut runner, spell, &[DECLINE]);

    assert_eq!(resolution.prompted, [P0]);
    assert_not_in_command(&runner, commander);
    // P0: library 5 + hand 4 + graveyard 2 = 11, then draws 7.
    assert_eq!(hand_and_library(&runner, P0), (7, 4));
    assert_eq!(hand_and_library(&runner, P1), (7, 3));
    assert_eq!(shuffled_players(&resolution.events), [P0, P1]);
}

/// CR 903.9b + CR 608.2c: the last seat pauses; the after-scope "Exile Time
/// Reversal." still follows that seat's own draw.
#[test]
fn time_reversal_last_seat_commander_accept_exiles_the_spell_last() {
    let mut scenario = commander_game(2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Time Reversal", false, TIME_REVERSAL)
        .id();
    seat(&mut scenario, P0, &["H1", "H2", "H3"]);
    seat(&mut scenario, P1, &["H1", "H2", "H3"]);
    let commander = commander_in_hand(&mut scenario, P1);
    let mut runner = scenario.build();

    let resolution = cast_and_finish(&mut runner, spell, &[ACCEPT]);

    assert_eq!(resolution.prompted, [P1]);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    assert_eq!(hand_and_library(&runner, P1), (7, 3));
    assert_eq!(hand_and_library(&runner, P0), (7, 3));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Exile);
    let last_p1_draw = *draw_indices(&resolution.events, P1)
        .last()
        .expect("P1 drew");
    assert!(
        last_p1_draw < zone_change_index(&resolution.events, spell, Zone::Exile),
        "the spell is exiled after the paused seat's last draw"
    );
}

/// CR 903.9b + CR 608.2c: several pauses across seats, hand and graveyard
/// origins, and mixed answers; the after-scope untap still runs.
#[test]
fn time_spiral_four_players_mixed_commander_answers_complete() {
    let mut scenario = commander_game(4);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Time Spiral", false, TIME_SPIRAL)
        .id();
    let land = scenario.add_basic_land(P0, ManaColor::Blue);
    for player in [P0, P1, P2, P3] {
        seat(&mut scenario, player, &["H1", "H2", "H3"]);
    }
    let p0_commander = commander_in_hand(&mut scenario, P0);
    let p1_commander = commander_in_hand(&mut scenario, P1);
    let p3_commander = scenario
        .add_creature_to_graveyard(P3, "P3 Commander", 3, 3)
        .as_legendary()
        .commander()
        .id();
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&land).unwrap().tapped = true;

    // CR 903.9a: P3 first leaves its commander in the graveyard.
    runner
        .act(GameAction::PassPriority)
        .expect("the initial commander state-based choice is reachable");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CommanderZoneChoice { player: P3, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("the owner leaves the commander in the graveyard");

    let events = runner.cast(spell).resolve().events().to_vec();
    let resolution = finish(&mut runner, events, &[ACCEPT, DECLINE, ACCEPT]);

    assert_eq!(resolution.prompted, [P0, P1, P3]);
    assert_eq!(runner.state().objects[&p0_commander].zone, Zone::Command);
    assert_not_in_command(&runner, p1_commander);
    assert_eq!(runner.state().objects[&p3_commander].zone, Zone::Command);
    for player in [P0, P1, P2, P3] {
        assert_eq!(hand_and_library(&runner, player).0, 7, "P{} hand", player.0);
    }
    assert!(
        !runner.state().objects[&land].tapped,
        "the land is untapped"
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Exile);
    assert_eq!(shuffled_players(&resolution.events), [P0, P1, P2, P3]);
}

/// CR 903.9b + CR 614.6 (Winds of Change ruling): after seat 0's pause, each
/// player draws their own count of cards shuffled into their library; the
/// commander put into the command zone instead is not counted.
#[test]
fn winds_of_change_seat_zero_accept_draws_each_players_own_count() {
    let mut scenario = commander_game(2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Winds of Change", false, WINDS_OF_CHANGE)
        .id();
    seat(&mut scenario, P0, &["H1", "H2", "H3"]);
    seat(&mut scenario, P1, &["H1"]);
    let commander = commander_in_hand(&mut scenario, P0);
    let mut runner = scenario.build();
    let before = drawn(&runner);

    let resolution = cast_and_finish(&mut runner, spell, &[ACCEPT]);

    assert_eq!(resolution.prompted, [P0]);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    assert_eq!(draws_since(&runner, &before), [3, 1]);
    assert_eq!(hand_and_library(&runner, P0).0, 3);
    assert_eq!(hand_and_library(&runner, P1).0, 1);
}

/// CR 903.9b + CR 614.6: when the last seat pauses, the completed seat keeps
/// its own count and the paused seat adds only its arrivals.
#[test]
fn winds_of_change_last_seat_accept_draws_each_players_own_count() {
    let mut scenario = commander_game(2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Winds of Change", false, WINDS_OF_CHANGE)
        .id();
    seat(&mut scenario, P0, &["H1", "H2", "H3", "H4"]);
    seat(&mut scenario, P1, &["H1", "H2"]);
    let commander = commander_in_hand(&mut scenario, P1);
    let mut runner = scenario.build();
    let before = drawn(&runner);

    let resolution = cast_and_finish(&mut runner, spell, &[ACCEPT]);

    assert_eq!(resolution.prompted, [P1]);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    assert_eq!(draws_since(&runner, &before), [4, 2]);
}

/// CR 903.9b: a declined commander is shuffled in, so it is counted.
#[test]
fn winds_of_change_seat_zero_decline_counts_the_commander() {
    let mut scenario = commander_game(2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Winds of Change", false, WINDS_OF_CHANGE)
        .id();
    seat(&mut scenario, P0, &["H1", "H2", "H3"]);
    seat(&mut scenario, P1, &["H1"]);
    let commander = commander_in_hand(&mut scenario, P0);
    let mut runner = scenario.build();
    let before = drawn(&runner);

    let resolution = cast_and_finish(&mut runner, spell, &[DECLINE]);

    assert_eq!(resolution.prompted, [P0]);
    assert_not_in_command(&runner, commander);
    assert_eq!(draws_since(&runner, &before), [4, 1]);
}

/// CR 608.2c + CR 608.2f + CR 903.9b: under Winds of Change, seat 0, with an empty library,
/// draws back its declined commander and pauses on the redirect; each later seat still draws
/// its own count.
#[test]
fn winds_of_change_seat_zero_draw_pause_keeps_each_later_seats_count() {
    let mut scenario = commander_game(3);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Winds of Change", false, WINDS_OF_CHANGE)
        .id();
    scenario.with_cards_in_hand(P0, &["H1", "H2", "H3"]);
    seat(&mut scenario, P1, &["H1"]);
    seat(&mut scenario, P2, &["H1", "H2"]);
    let commander = commander_in_hand(&mut scenario, P0);
    let mut runner = scenario.build();
    let before = drawn(&runner);

    let resolution = cast_and_finish(&mut runner, spell, &[DECLINE]);

    assert_eq!(resolution.prompted, [P0]);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Hand);
    assert_eq!(draws_since(&runner, &before), [4, 1, 2]);
}

/// CR 608.2c + CR 608.2f + CR 903.9b: under Winds of Change, seat 1's draw pauses on its
/// commander; the seat after it still draws its own count.
#[test]
fn winds_of_change_middle_seat_draw_pause_keeps_the_last_seats_count() {
    let mut scenario = commander_game(3);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Winds of Change", false, WINDS_OF_CHANGE)
        .id();
    seat(&mut scenario, P0, &["H1", "H2", "H3"]);
    scenario.with_cards_in_hand(P1, &["H1"]);
    seat(&mut scenario, P2, &["H1", "H2", "H3"]);
    let commander = commander_in_hand(&mut scenario, P1);
    let mut runner = scenario.build();
    let before = drawn(&runner);

    let resolution = cast_and_finish(&mut runner, spell, &[DECLINE]);

    assert_eq!(resolution.prompted, [P1]);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Hand);
    assert_eq!(draws_since(&runner, &before), [3, 2, 3]);
}

/// CR 608.2c + CR 903.9b: a commander that is a seat's only card moves alone. That seat
/// still shuffles before the next one acts, and every seat draws its own count.
#[test]
fn winds_of_change_lone_commander_keeps_the_rest_of_the_spell() {
    for (owner, answer, draws) in [
        (P0, DECLINE, [1, 2]),
        (P0, ACCEPT, [0, 2]),
        (P1, DECLINE, [2, 1]),
        (P1, ACCEPT, [2, 0]),
    ] {
        let mut scenario = commander_game(2);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Winds of Change", false, WINDS_OF_CHANGE)
            .id();
        for player in [P0, P1] {
            let hand: &[&str] = if player == owner { &[] } else { &["H1", "H2"] };
            seat(&mut scenario, player, hand);
        }
        commander_in_hand(&mut scenario, owner);
        let mut runner = scenario.build();
        let before = drawn(&runner);

        let resolution = cast_and_finish(&mut runner, spell, &[answer]);

        assert_eq!(resolution.prompted, [owner]);
        assert_eq!(shuffled_players(&resolution.events), [P0, P1]);
        assert_eq!(draws_since(&runner, &before), draws);
    }
}

/// CR 608.2c + CR 903.9b: two seats in a row pause on a lone commander, and the last seat
/// still acts after both.
#[test]
fn winds_of_change_two_lone_commanders_keep_turn_order() {
    let mut scenario = commander_game(3);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Winds of Change", false, WINDS_OF_CHANGE)
        .id();
    seat(&mut scenario, P0, &[]);
    seat(&mut scenario, P1, &[]);
    seat(&mut scenario, P2, &["H1", "H2"]);
    commander_in_hand(&mut scenario, P0);
    commander_in_hand(&mut scenario, P1);
    let mut runner = scenario.build();
    let before = drawn(&runner);

    let resolution = cast_and_finish(&mut runner, spell, &[DECLINE, ACCEPT]);

    assert_eq!(resolution.prompted, [P0, P1]);
    assert_eq!(shuffled_players(&resolution.events), [P0, P1, P2]);
    assert_eq!(draws_since(&runner, &before), [1, 0, 2]);
}

/// CR 608.2c + CR 903.9b: the fixed-count wheel keeps the same order and its seven draws.
#[test]
fn timetwister_lone_commander_shuffles_in_turn_order() {
    let mut scenario = commander_game(2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Timetwister", false, TIMETWISTER)
        .id();
    let commander = commander_in_hand(&mut scenario, P0);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["1", "2", "3", "4", "5", "6", "7", "8"]);
    }
    let mut runner = scenario.build();
    let before = drawn(&runner);

    let resolution = cast_and_finish(&mut runner, spell, &[ACCEPT]);

    assert_eq!(resolution.prompted, [P0]);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    assert_eq!(shuffled_players(&resolution.events), [P0, P1]);
    assert_eq!(draws_since(&runner, &before), [7, 7]);
}

/// CR 608.2c: without a commander nothing pauses (guard for the rows above).
#[test]
fn timetwister_without_a_commander_completes() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Timetwister", false, TIMETWISTER)
        .id();
    seat(&mut scenario, P0, &["H1", "H2", "H3"]);
    seat(&mut scenario, P1, &["H1", "H2", "H3"]);
    let mut runner = scenario.build();

    let resolution = cast_and_finish(&mut runner, spell, &[]);

    assert!(resolution.prompted.is_empty());
    assert_eq!(hand_and_library(&runner, P0), (7, 3));
    assert_eq!(hand_and_library(&runner, P1), (7, 3));
    let p0_graveyard: Vec<ObjectId> = runner.state().players[P0.0 as usize]
        .graveyard
        .iter()
        .copied()
        .collect();
    assert_eq!(p0_graveyard, [spell]);
    assert!(runner.state().players[P1.0 as usize].graveyard.is_empty());
}

/// Cast Whirlpool Warrior and drive its enters trigger to completion.
fn whirlpool_warrior_etb(
    mut scenario: GameScenario,
    answers: &[usize],
) -> (GameRunner, Vec<u32>, Resolution) {
    let warrior = scenario
        .add_creature_to_hand_from_oracle(P0, "Whirlpool Warrior", 2, 2, WHIRLPOOL_WARRIOR)
        .id();
    scenario.with_library_top(P0, &["L1", "L2", "L3", "L4", "L5"]);
    scenario.with_library_top(P1, &["L1", "L2", "L3", "L4", "L5"]);
    let mut runner = scenario.build();
    let before = drawn(&runner);
    let resolution = cast_and_finish(&mut runner, warrior, answers);
    (runner, before, resolution)
}

/// CR 903.9b + CR 614.6: a single-chain "draw that many" after a paused move
/// counts only the cards that arrived in the library.
#[test]
fn whirlpool_warrior_etb_commander_accept_draws_the_shuffled_count() {
    let mut scenario = commander_game(2);
    scenario.with_cards_in_hand(P0, &["H1", "H2"]);
    let commander = commander_in_hand(&mut scenario, P0);

    let (runner, before, resolution) = whirlpool_warrior_etb(scenario, &[ACCEPT]);

    assert_eq!(resolution.prompted, [P0]);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    assert_eq!(draws_since(&runner, &before)[0], 2);
    assert_eq!(hand_and_library(&runner, P0).0, 2);
}

/// CR 608.2c + CR 903.9b: a commander that is the only card in hand moves alone. Declined,
/// it was shuffled in, so "that many" is one.
#[test]
fn whirlpool_warrior_etb_lone_commander_decline_draws_one() {
    let mut scenario = commander_game(2);
    let commander = commander_in_hand(&mut scenario, P0);

    let (runner, before, resolution) = whirlpool_warrior_etb(scenario, &[DECLINE]);

    assert_eq!(resolution.prompted, [P0]);
    assert_not_in_command(&runner, commander);
    assert_eq!(draws_since(&runner, &before)[0], 1);
    assert_eq!(hand_and_library(&runner, P0), (1, 5));
}

/// CR 614.6 + CR 903.9b: put into the command zone instead, the lone commander was never
/// shuffled in, so nothing is drawn.
#[test]
fn whirlpool_warrior_etb_lone_commander_accept_draws_nothing() {
    let mut scenario = commander_game(2);
    let commander = commander_in_hand(&mut scenario, P0);

    let (runner, before, resolution) = whirlpool_warrior_etb(scenario, &[ACCEPT]);

    assert_eq!(resolution.prompted, [P0]);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    assert_eq!(draws_since(&runner, &before)[0], 0);
    assert_eq!(hand_and_library(&runner, P0), (0, 5));
}

/// CR 608.2c: the unpaused single chain draws its moved count (reach guard for
/// the paused row above).
#[test]
fn whirlpool_warrior_etb_without_a_commander_draws_the_shuffled_count() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_cards_in_hand(P0, &["H1", "H2", "H3"]);

    let (runner, before, resolution) = whirlpool_warrior_etb(scenario, &[]);

    assert!(resolution.prompted.is_empty());
    assert_eq!(draws_since(&runner, &before)[0], 3);
    assert_eq!(hand_and_library(&runner, P0).0, 3);
}

/// CR 903.9b + CR 614.6 + CR 608.2e: every draw comes in the round after the
/// pause, and each player's draw counts only that player's own arrivals.
#[test]
fn great_aurora_seat_zero_accept_draws_each_players_own_count() {
    let mut scenario = commander_game(2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "The Great Aurora", false, THE_GREAT_AURORA)
        .id();
    seat(&mut scenario, P0, &["H1", "H2", "H3"]);
    seat(&mut scenario, P1, &["H1"]);
    let commander = commander_in_hand(&mut scenario, P0);
    let mut runner = scenario.build();
    let before = drawn(&runner);

    let resolution = cast_and_finish(&mut runner, spell, &[ACCEPT]);

    assert_eq!(resolution.prompted, [P0]);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    assert_eq!(draws_since(&runner, &before), [3, 1]);
    assert_eq!(
        resolution.declined_optional,
        [P0, P1],
        "each player is offered the land drop, in turn order"
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Exile);
    assert_draws_follow_own_shuffle(&resolution.events, &[P0, P1]);
}

/// CR 903.9b + CR 614.6: the paused last seat reads its own arrivals, not the
/// completed seat's count and not the commander.
#[test]
fn great_aurora_last_seat_accept_draws_each_players_own_count() {
    let mut scenario = commander_game(2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "The Great Aurora", false, THE_GREAT_AURORA)
        .id();
    seat(&mut scenario, P0, &["H1", "H2", "H3", "H4"]);
    seat(&mut scenario, P1, &["H1", "H2"]);
    let commander = commander_in_hand(&mut scenario, P1);
    let mut runner = scenario.build();
    let before = drawn(&runner);

    let resolution = cast_and_finish(&mut runner, spell, &[ACCEPT]);

    assert_eq!(resolution.prompted, [P1]);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    assert_eq!(draws_since(&runner, &before), [4, 2]);
    assert_eq!(
        resolution.declined_optional,
        [P0, P1],
        "each player is offered the land drop, in turn order"
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Exile);
}

/// CR 903.9b: a declined commander is shuffled in, so it is counted.
#[test]
fn great_aurora_seat_zero_decline_counts_the_commander() {
    let mut scenario = commander_game(2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "The Great Aurora", false, THE_GREAT_AURORA)
        .id();
    seat(&mut scenario, P0, &["H1", "H2", "H3"]);
    seat(&mut scenario, P1, &["H1"]);
    let commander = commander_in_hand(&mut scenario, P0);
    let mut runner = scenario.build();
    let before = drawn(&runner);

    let resolution = cast_and_finish(&mut runner, spell, &[DECLINE]);

    assert_eq!(resolution.prompted, [P0]);
    assert_not_in_command(&runner, commander);
    assert_eq!(draws_since(&runner, &before), [4, 1]);
    assert_eq!(
        resolution.declined_optional,
        [P0, P1],
        "each player is offered the land drop, in turn order"
    );
}
