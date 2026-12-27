//! Issue #11327 — a vote outcome that asks a player to choose must not hand out
//! priority before the choice is made.
//!
//! Sail into the West's embark branch ("each player may discard their hand and
//! draw seven cards") parks an optional choice for the first seat inside the
//! vote tally. The vote's final ballot used to grant priority unconditionally,
//! overwriting that prompt: nobody was asked, the resolution stayed live, and
//! the turn could never leave its cleanup step. The return branch ("each player
//! returns up to two cards from their graveyard to their hand") raises its
//! first seat's zone choice inside the tally the same way.
//!
//! CR 117.2e: no player has priority while a spell or ability is resolving.
//! CR 101.4 + CR 608.2e: the players' choices for each instruction are made in
//! turn order starting with the active player (Sail's rulings: "players decide
//! and announce in turn order, starting with the active player").
//! Known deviation, not asserted here: CR 101.4 then has the chosen actions
//! happen simultaneously, but the engine's per-seat legs apply each seat's
//! answer before the next seat is asked. These tests therefore check zones only
//! after the last choice, so they hold for either delivery order.
//! CR 603.2 + CR 603.3: "whenever players finish voting" abilities wait until
//! the vote's spell finishes resolving.
//!
//! A player who leaves the game during the walk makes no choice (CR 102.1 +
//! CR 800.4a): an offer to a seat that has left is never raised, and a seat that
//! leaves while its own offer or "up to" choice is open is settled at the
//! departure, so the instruction goes on for the players still in the game
//! (CR 608.2m) with no priority window while it does (CR 117.2e).

use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{ContinuousModification, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{is_in_no_zone, left_the_game};

const P2: PlayerId = PlayerId(2);

/// Sail into the West {2}{G}{U} Instant (Scryfall Oracle text).
const SAIL_INTO_THE_WEST: &str = "Will of the council — Starting with you, each player votes for return or embark. If return gets more votes, each player returns up to two cards from their graveyard to their hand, then you exile Sail into the West. If embark gets more votes or the vote is tied, each player may discard their hand and draw seven cards.";

/// Tyrant's Choice {1}{B} Sorcery (Scryfall Oracle text).
const TYRANTS_CHOICE: &str = "Will of the council — Starting with you, each player votes for death or torture. If death gets more votes, each opponent sacrifices a creature of their choice. If torture gets more votes or the vote is tied, each opponent loses 4 life.";

/// Plea for Power {3}{U} Sorcery (Scryfall Oracle text).
const PLEA_FOR_POWER: &str = "Will of the council — Starting with you, each player votes for time or knowledge. If time gets more votes, take an extra turn after this one. If knowledge gets more votes or the vote is tied, draw three cards.";

/// Grudge Keeper {1}{B} Creature — Zombie Wizard 2/1 (Scryfall Oracle text).
const GRUDGE_KEEPER: &str = "Whenever players finish voting, each opponent who voted for a choice you didn't vote for loses 2 life.";

/// Expropriate {7}{U}{U} Sorcery (Scryfall Oracle text).
const EXPROPRIATE: &str = "Council's dilemma — Starting with you, each player votes for time or money. For each time vote, take an extra turn after this one. For each money vote, choose a permanent owned by the voter and gain control of it. Exile Expropriate.";

/// Rise of the Dark Realms {7}{B}{B} Sorcery (Scryfall Oracle text).
const RISE_OF_THE_DARK_REALMS: &str =
    "Put all creature cards from all graveyards onto the battlefield under your control.";

const LIBRARY_SIZE: usize = 10;

fn seat(runner: &GameRunner, player: PlayerId) -> &engine::types::player::Player {
    runner
        .state()
        .players
        .iter()
        .find(|seat| seat.id == player)
        .expect("the seat exists")
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort_by_key(|id| id.0);
    ids
}

fn hand(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    seat(runner, player).hand.iter().copied().collect()
}

/// `player`'s hand without `spell`: the hand a seat keeps or discards once the
/// spell it holds has been cast.
fn hand_without(runner: &GameRunner, player: PlayerId, spell: ObjectId) -> Vec<ObjectId> {
    hand(runner, player)
        .into_iter()
        .filter(|card| *card != spell)
        .collect()
}

fn graveyard(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    seat(runner, player).graveyard.iter().copied().collect()
}

fn library(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    seat(runner, player).library.iter().copied().collect()
}

/// Each seat holds `hand_fillers` distinct cards in hand and a ten-card
/// library, so a seat that draws seven never draws from an empty library
/// (CR 704.5b).
fn stock_seats(scenario: &mut GameScenario, seats: &[PlayerId], hand_fillers: usize) {
    for &seat in seats {
        for n in 0..hand_fillers {
            scenario.add_card_to_hand(seat, &format!("Hand Filler {} {n}", seat.0));
        }
        for n in 0..LIBRARY_SIZE {
            scenario.add_card_to_library_top(seat, &format!("Library Card {} {n}", seat.0));
        }
    }
}

/// A precombat-main board with `seats` players where P0 is the active player
/// and `caster` holds Sail into the West. When the caster is not the active
/// player, it holds priority (an instant cast on another player's turn).
fn sail_board(
    seats: u8,
    caster: PlayerId,
    hand_fillers: usize,
    graveyard_fillers: usize,
) -> (GameRunner, ObjectId) {
    let players: Vec<PlayerId> = (0..seats).map(PlayerId).collect();
    let mut scenario = GameScenario::new_n_player(seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let sail = scenario
        .add_spell_to_hand_from_oracle(caster, "Sail into the West", true, SAIL_INTO_THE_WEST)
        .id();
    stock_seats(&mut scenario, &players, hand_fillers);
    for &seat in &players {
        let names: Vec<String> = (0..graveyard_fillers)
            .map(|n| format!("Graveyard Filler {} {n}", seat.0))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        scenario.with_graveyard(seat, &names);
    }
    let mut runner = scenario.build();
    if caster != P0 {
        let state = runner.state_mut();
        state.priority_player = caster;
        state.waiting_for = WaitingFor::Priority { player: caster };
    }
    assert_eq!(runner.state().active_player, P0, "P0 is the active player");
    (runner, sail)
}

/// Cast `spell` and submit `ballots` in order; each entry names the voter the
/// engine must be asking. Returns the events of the final ballot (the tally).
fn cast_and_vote(
    runner: &mut GameRunner,
    spell: ObjectId,
    ballots: &[(PlayerId, &str)],
) -> Vec<GameEvent> {
    let _ = runner.cast(spell).resolve();
    let mut last = Vec::new();
    for &(voter, choice) in ballots {
        let WaitingFor::VoteChoice { player, .. } = runner.state().waiting_for.clone() else {
            panic!(
                "expected {voter:?}'s vote, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, voter, "CR 701.38a: votes proceed in turn order");
        last = runner
            .act(GameAction::ChooseOption {
                choice: choice.to_string(),
            })
            .expect("the vote is accepted")
            .events;
    }
    last
}

fn assert_vote_resolved(events: &[GameEvent], choice: &str, votes: u32) {
    let tallies = events
        .iter()
        .find_map(|event| match event {
            GameEvent::VoteResolved { tallies, .. } => Some(tallies.clone()),
            _ => None,
        })
        .expect("the final ballot reveals the tally");
    assert!(
        tallies
            .iter()
            .any(|(name, count)| name == choice && *count == votes),
        "expected {choice}: {votes} in {tallies:?}"
    );
}

/// Assert the engine is asking `seat` whether to discard and draw seven, then
/// answer. CR 117.2e: no priority window may open while the choice is pending.
fn answer_embark(runner: &mut GameRunner, seat: PlayerId, accept: bool) {
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => {
            assert_eq!(*player, seat, "CR 101.4: seats decide in turn order")
        }
        other => panic!("expected {seat:?}'s embark choice, got {other:?}"),
    }
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("the embark answer is accepted");
}

/// Assert the engine is asking `seat` to choose cards from a zone (a graveyard
/// return or a sacrifice), then select `picks`.
fn answer_zone_choice(runner: &mut GameRunner, seat: PlayerId, picks: Vec<ObjectId>) {
    match &runner.state().waiting_for {
        WaitingFor::EffectZoneChoice { player, .. } => {
            assert_eq!(*player, seat, "CR 101.4: seats choose in turn order")
        }
        other => panic!("expected {seat:?}'s zone choice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards { cards: picks })
        .expect("the zone choice is accepted");
}

/// CR 104.3a: `player` concedes, which they may do at any time. Returns the
/// departure's events.
fn concede(runner: &mut GameRunner, player: PlayerId) -> Vec<GameEvent> {
    apply(
        runner.state_mut(),
        player,
        GameAction::Concede { player_id: player },
    )
    .expect("a player may concede at any time")
    .events
}

/// How many times `spell` was reported resolved (`GameEvent::StackResolved`).
fn stack_resolved_count(events: &[GameEvent], spell: ObjectId) -> usize {
    events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == spell),
        )
        .count()
}

/// No object remains in `Zone::Stack` once the spell has finished (CR 608.2n), including one that left the game with its departed owner (CR 800.4a).
fn assert_no_object_on_stack(runner: &GameRunner) {
    assert!(
        runner
            .state()
            .objects
            .values()
            .all(|object| object.zone != Zone::Stack),
        "no object is left on the stack"
    );
}

fn assert_all_left_the_game(runner: &GameRunner, ids: &[ObjectId], what: &str) {
    for id in ids {
        assert!(
            left_the_game(runner.state(), *id),
            "CR 800.4a: {what} left the game with its owner"
        );
    }
}

/// The spell finished resolving and the turn can end: the active player holds
/// priority on an empty stack with no live resolution (CR 117.3b), and passing
/// reaches the next turn through the cleanup step (CR 514.3a) instead of
/// re-running cleanup forever.
fn assert_resolved_and_turn_advances(runner: &mut GameRunner, next_active: PlayerId) {
    let state = runner.state();
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority {
            player: state.active_player
        },
        "CR 117.3b: the active player receives priority after the spell resolves"
    );
    assert!(state.stack.is_empty(), "the stack is empty");
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.resolution_stack.is_empty(), "no resolution is live");

    let start_turn = state.turn_number;
    pass_until(runner, "the next turn", |runner| {
        runner.state().turn_number > start_turn
    });
    assert_eq!(runner.state().active_player, next_active);
}

/// Pass priority, declaring no attackers or blockers and ordering triggers in
/// identity order, until `reached` holds. Panics on any other prompt, and when
/// `what` is not reached within 64 actions.
fn pass_until(runner: &mut GameRunner, what: &str, reached: impl Fn(&GameRunner) -> bool) {
    for _ in 0..64 {
        if reached(runner) {
            return;
        }
        let waiting = runner.state().waiting_for.clone();
        let action = match waiting {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
                continue;
            }
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: Vec::new(),
                bands: Vec::new(),
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: Vec::new(),
            },
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the pass is accepted");
                continue;
            }
            other => panic!("unexpected prompt before {what}: {other:?}"),
        };
        runner.act(action).expect("the turn advances");
    }
    panic!(
        "{what} never came: stuck in {:?} waiting for {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
}

/// Sail into the West, embark wins 2-1: every seat is asked, in turn order, and
/// each answer binds only that seat (CR 608.2d).
#[test]
fn sail_into_the_west_embark_asks_each_player_and_applies_each_answer() {
    let (mut runner, sail) = sail_board(3, P0, 2, 0);
    let before_hand: Vec<Vec<ObjectId>> = [P0, P1, P2]
        .map(|p| hand_without(&runner, p, sail))
        .to_vec();
    let before_library: Vec<Vec<ObjectId>> = [P0, P1, P2].map(|p| library(&runner, p)).to_vec();

    let tally = cast_and_vote(
        &mut runner,
        sail,
        &[(P0, "embark"), (P1, "embark"), (P2, "return")],
    );
    assert_vote_resolved(&tally, "embark", 2);

    answer_embark(&mut runner, P0, true);
    answer_embark(&mut runner, P1, false);
    answer_embark(&mut runner, P2, true);

    for (seat, accepted) in [(P0, true), (P1, false), (P2, true)] {
        let i = seat.0 as usize;
        if accepted {
            let now = hand(&runner, seat);
            assert_eq!(now.len(), 7, "{seat:?} drew seven");
            assert!(
                now.iter().all(|card| before_library[i].contains(card)),
                "{seat:?}'s new hand came from its library"
            );
            let yard = graveyard(&runner, seat);
            assert!(
                before_hand[i].iter().all(|card| yard.contains(card)),
                "{seat:?} discarded its hand"
            );
        } else {
            assert_eq!(
                hand(&runner, seat),
                before_hand[i],
                "{seat:?} kept its hand"
            );
            assert_eq!(library(&runner, seat), before_library[i]);
            assert!(graveyard(&runner, seat).is_empty());
        }
    }
    // CR 608.2n: the instant goes to its owner's graveyard as it finishes.
    assert_eq!(runner.state().objects[&sail].zone, Zone::Graveyard);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// Every seat accepts: all three hands are seven fresh cards.
#[test]
fn sail_into_the_west_embark_all_accept() {
    let (mut runner, sail) = sail_board(3, P0, 2, 0);
    cast_and_vote(
        &mut runner,
        sail,
        &[(P0, "embark"), (P1, "embark"), (P2, "return")],
    );
    for seat in [P0, P1, P2] {
        answer_embark(&mut runner, seat, true);
    }
    for seat in [P0, P1, P2] {
        assert_eq!(hand(&runner, seat).len(), 7, "{seat:?} drew seven");
        assert_eq!(library(&runner, seat).len(), LIBRARY_SIZE - 7);
    }
    assert_eq!(runner.state().objects[&sail].zone, Zone::Graveyard);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// "…or the vote is tied": a 1-1 vote between two players resolves embark.
#[test]
fn sail_into_the_west_tied_vote_embarks() {
    let (mut runner, sail) = sail_board(2, P0, 2, 0);
    let before_p1 = hand(&runner, P1);
    cast_and_vote(&mut runner, sail, &[(P0, "return"), (P1, "embark")]);
    answer_embark(&mut runner, P0, true);
    answer_embark(&mut runner, P1, false);
    assert_eq!(hand(&runner, P0).len(), 7, "P0 drew seven");
    assert_eq!(hand(&runner, P1), before_p1, "P1 kept its hand");
    assert_eq!(runner.state().objects[&sail].zone, Zone::Graveyard);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// Caster is not the active player (the issue's board): votes start with the
/// caster ("Starting with you", CR 701.38a), but the embark decisions start
/// with the active player (CR 101.4; Sail's ruling).
#[test]
fn sail_into_the_west_embark_decisions_start_with_the_active_player() {
    let (mut runner, sail) = sail_board(3, P1, 2, 0);
    let before_p0 = hand(&runner, P0);
    let before_p2 = hand(&runner, P2);
    let before_p1 = hand_without(&runner, P1, sail);

    let tally = cast_and_vote(
        &mut runner,
        sail,
        &[(P1, "embark"), (P2, "embark"), (P0, "return")],
    );
    assert_vote_resolved(&tally, "embark", 2);
    assert_vote_resolved(&tally, "return", 1);

    answer_embark(&mut runner, P0, false);
    answer_embark(&mut runner, P1, true);
    answer_embark(&mut runner, P2, false);

    assert_eq!(hand(&runner, P1).len(), 7, "P1 drew seven");
    let p1_yard = graveyard(&runner, P1);
    assert!(before_p1.iter().all(|card| p1_yard.contains(card)));
    assert_eq!(hand(&runner, P0), before_p0, "P0 kept its hand");
    assert_eq!(hand(&runner, P2), before_p2, "P2 kept its hand");
    assert_eq!(runner.state().objects[&sail].zone, Zone::Graveyard);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// A player with an empty hand may still embark: discarding an empty hand is
/// possible and drawing seven is possible (CR 608.2d), so the choice is
/// offered, and accepting draws seven.
#[test]
fn sail_into_the_west_empty_hand_may_still_embark() {
    let players = [P0, P1, P2];
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let sail = scenario
        .add_spell_to_hand_from_oracle(P0, "Sail into the West", true, SAIL_INTO_THE_WEST)
        .id();
    stock_seats(&mut scenario, &[P0, P2], 2);
    stock_seats(&mut scenario, &[P1], 0);
    let mut runner = scenario.build();
    let before: Vec<Vec<ObjectId>> = players.map(|p| hand_without(&runner, p, sail)).to_vec();
    assert!(before[1].is_empty(), "P1 starts with an empty hand");

    cast_and_vote(
        &mut runner,
        sail,
        &[(P0, "embark"), (P1, "embark"), (P2, "return")],
    );
    answer_embark(&mut runner, P0, false);
    answer_embark(&mut runner, P1, true);
    answer_embark(&mut runner, P2, false);

    assert_eq!(hand(&runner, P1).len(), 7, "P1 drew seven");
    assert!(
        graveyard(&runner, P1).is_empty(),
        "P1 had nothing to discard"
    );
    assert_eq!(hand(&runner, P0), before[0]);
    assert_eq!(hand(&runner, P2), before[2]);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// Return wins 2-1: each player chooses up to two cards from their own
/// graveyard, starting with the active player (Sail's ruling), then Sail is
/// exiled.
#[test]
fn sail_into_the_west_return_asks_each_player_then_exiles_itself() {
    let (mut runner, sail) = sail_board(3, P0, 0, 3);
    let yards: Vec<Vec<ObjectId>> = [P0, P1, P2].map(|p| graveyard(&runner, p)).to_vec();

    cast_and_vote(
        &mut runner,
        sail,
        &[(P0, "return"), (P1, "return"), (P2, "embark")],
    );
    answer_zone_choice(&mut runner, P0, yards[0][..2].to_vec());
    answer_zone_choice(&mut runner, P1, Vec::new());
    answer_zone_choice(&mut runner, P2, yards[2][..1].to_vec());

    for (seat, returned) in [(P0, 2), (P1, 0), (P2, 1)] {
        let i = seat.0 as usize;
        let now = hand(&runner, seat);
        assert_eq!(now.len(), returned, "{seat:?} returned {returned}");
        assert_eq!(sorted(now), sorted(yards[i][..returned].to_vec()));
        assert_eq!(
            sorted(graveyard(&runner, seat)),
            sorted(yards[i][returned..].to_vec())
        );
    }
    // CR 608.2c: "then you exile Sail into the West" — it never reaches the
    // graveyard.
    assert_eq!(runner.state().objects[&sail].zone, Zone::Exile);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// Return choices on another player's turn start with the active player, not
/// the caster (Sail's ruling + CR 101.4).
#[test]
fn sail_into_the_west_return_choices_start_with_the_active_player() {
    let (mut runner, sail) = sail_board(3, P1, 0, 3);
    let yards: Vec<Vec<ObjectId>> = [P0, P1, P2].map(|p| graveyard(&runner, p)).to_vec();

    cast_and_vote(
        &mut runner,
        sail,
        &[(P1, "return"), (P2, "return"), (P0, "embark")],
    );
    answer_zone_choice(&mut runner, P0, yards[0][..1].to_vec());
    answer_zone_choice(&mut runner, P1, yards[1][..2].to_vec());
    answer_zone_choice(&mut runner, P2, Vec::new());

    for (seat, returned) in [(P0, 1), (P1, 2), (P2, 0)] {
        let i = seat.0 as usize;
        assert_eq!(
            sorted(hand(&runner, seat)),
            sorted(yards[i][..returned].to_vec())
        );
        assert_eq!(
            sorted(graveyard(&runner, seat)),
            sorted(yards[i][returned..].to_vec())
        );
    }
    assert_eq!(runner.state().objects[&sail].zone, Zone::Exile);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// Tyrant's Choice, death wins 2-1: each opponent sacrifices a creature of their
/// choice, in turn order, and loses exactly the chosen one.
#[test]
fn tyrants_choice_death_asks_each_opponent_to_sacrifice() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Tyrant's Choice", false, TYRANTS_CHOICE)
        .id();
    let p1_creatures = [
        scenario.add_creature(P1, "Opponent One Bear", 2, 2).id(),
        scenario.add_creature(P1, "Opponent One Ox", 2, 4).id(),
    ];
    let p2_creatures = [
        scenario.add_creature(P2, "Opponent Two Bear", 2, 2).id(),
        scenario.add_creature(P2, "Opponent Two Ox", 2, 4).id(),
    ];
    stock_seats(&mut scenario, &[P0, P1, P2], 0);
    let mut runner = scenario.build();

    cast_and_vote(
        &mut runner,
        spell,
        &[(P0, "death"), (P1, "death"), (P2, "torture")],
    );
    answer_zone_choice(&mut runner, P1, vec![p1_creatures[1]]);
    answer_zone_choice(&mut runner, P2, vec![p2_creatures[0]]);

    let zone = |id: ObjectId| runner.state().objects[&id].zone;
    assert_eq!(zone(p1_creatures[0]), Zone::Battlefield);
    assert_eq!(zone(p1_creatures[1]), Zone::Graveyard);
    assert_eq!(zone(p2_creatures[0]), Zone::Graveyard);
    assert_eq!(zone(p2_creatures[1]), Zone::Battlefield);
    assert_eq!(zone(spell), Zone::Graveyard);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

fn grudge_keeper_triggers_on_stack(runner: &GameRunner, keeper: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == keeper
                && matches!(
                    &entry.kind,
                    StackEntryKind::TriggeredAbility {
                        trigger_event: Some(GameEvent::VoteResolved { .. }),
                        ..
                    }
                )
        })
        .count()
}

/// "Whenever players finish voting" triggers when the vote ends (CR 603.2) but
/// is put on the stack only after Sail into the West finishes resolving
/// (CR 603.3; ruling: "they won't go on the stack until the current spell or
/// ability finishes resolving"), exactly once.
#[test]
fn finish_voting_trigger_waits_for_every_embark_choice_then_triggers_once() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let sail = scenario
        .add_spell_to_hand_from_oracle(P0, "Sail into the West", true, SAIL_INTO_THE_WEST)
        .id();
    let keeper = scenario
        .add_creature_from_oracle(P0, "Grudge Keeper", 2, 1, GRUDGE_KEEPER)
        .id();
    stock_seats(&mut scenario, &[P0, P1, P2], 1);
    let mut runner = scenario.build();

    cast_and_vote(
        &mut runner,
        sail,
        &[(P0, "embark"), (P1, "embark"), (P2, "return")],
    );
    for (seat, accept) in [(P0, true), (P1, false), (P2, true)] {
        assert_eq!(
            grudge_keeper_triggers_on_stack(&runner, keeper),
            0,
            "CR 603.3 + CR 117.2e: no triggered ability is put on the stack while {seat:?} decides"
        );
        answer_embark(&mut runner, seat, accept);
    }
    assert_eq!(runner.state().objects[&sail].zone, Zone::Graveyard);
    assert_eq!(
        grudge_keeper_triggers_on_stack(&runner, keeper),
        1,
        "CR 603.3: the finish-voting trigger is put on the stack once"
    );
    // Resolve the trigger, then the turn can end.
    for _ in 0..8 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner.pass_holding_team().expect("the trigger resolves");
    }
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// Paired control: a prompt-free vote (Plea for Power, knowledge) puts the same
/// finish-voting trigger on the stack exactly once.
#[test]
fn finish_voting_trigger_fires_once_after_a_prompt_free_vote() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let plea = scenario
        .add_spell_to_hand_from_oracle(P0, "Plea for Power", false, PLEA_FOR_POWER)
        .id();
    let keeper = scenario
        .add_creature_from_oracle(P0, "Grudge Keeper", 2, 1, GRUDGE_KEEPER)
        .id();
    // Plea's "draw three cards" from an empty library would make P0 lose at
    // the next state-based action check (CR 704.5b), taking Grudge Keeper and
    // its trigger with it (CR 800.4a).
    stock_seats(&mut scenario, &[P0, P1, P2], 0);
    let mut runner = scenario.build();

    cast_and_vote(
        &mut runner,
        plea,
        &[(P0, "knowledge"), (P1, "knowledge"), (P2, "knowledge")],
    );
    assert_eq!(hand(&runner, P0).len(), 3, "knowledge: P0 drew three");
    assert_eq!(runner.state().objects[&plea].zone, Zone::Graveyard);
    assert_eq!(grudge_keeper_triggers_on_stack(&runner, keeper), 1);
}

/// The engine is asking `seat` whether to discard and draw seven, asserted
/// without answering.
fn assert_embark_prompt(runner: &GameRunner, seat: PlayerId) {
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => assert_eq!(*player, seat),
        other => panic!("expected {seat:?}'s embark choice, got {other:?}"),
    }
}

/// The engine is asking `seat` to choose cards from a zone, asserted without
/// answering.
fn assert_zone_prompt(runner: &GameRunner, seat: PlayerId) {
    match &runner.state().waiting_for {
        WaitingFor::EffectZoneChoice { player, .. } => assert_eq!(*player, seat),
        other => panic!("expected {seat:?}'s zone choice, got {other:?}"),
    }
}

/// The embark chooser whose turn it is concedes: their seat makes no choice
/// (CR 102.1 + CR 800.4a) and the next player in turn order is asked at once
/// (CR 101.4 + CR 608.2m), with no priority window (CR 117.2e).
#[test]
fn sail_into_the_west_a_conceding_embark_chooser_passes_the_choice_on() {
    let (mut runner, sail) = sail_board(3, P0, 2, 0);
    let before_hand: Vec<Vec<ObjectId>> = [P0, P1, P2]
        .map(|p| hand_without(&runner, p, sail))
        .to_vec();
    let before_library: Vec<Vec<ObjectId>> = [P0, P1, P2].map(|p| library(&runner, p)).to_vec();

    cast_and_vote(
        &mut runner,
        sail,
        &[(P0, "embark"), (P1, "embark"), (P2, "return")],
    );
    answer_embark(&mut runner, P0, true);
    assert_embark_prompt(&runner, P1);

    concede(&mut runner, P1);
    let p1_objects: Vec<ObjectId> = before_hand[1]
        .iter()
        .chain(&before_library[1])
        .copied()
        .collect();
    assert_all_left_the_game(&runner, &p1_objects, "P1's hand and library");
    // CR 101.4 + CR 117.2e: P2 is asked immediately; no priority in between.
    assert_embark_prompt(&runner, P2);
    answer_embark(&mut runner, P2, true);

    for seat in [P0, P2] {
        let i = seat.0 as usize;
        let now = hand(&runner, seat);
        assert_eq!(now.len(), 7, "{seat:?} drew seven");
        assert!(
            now.iter().all(|card| before_library[i].contains(card)),
            "{seat:?}'s new hand came from its library"
        );
        let yard = graveyard(&runner, seat);
        assert!(
            before_hand[i].iter().all(|card| yard.contains(card)),
            "{seat:?} discarded its hand"
        );
    }
    // CR 608.2n: the instant goes to its owner's graveyard as it finishes.
    assert_eq!(runner.state().objects[&sail].zone, Zone::Graveyard);
    assert_no_object_on_stack(&runner);
    // CR 800.4k: the departed P1 takes no turn.
    assert_resolved_and_turn_advances(&mut runner, P2);
}

/// A seat that leaves before its turn to decide is never asked (CR 102.1 +
/// CR 800.4a): the walk ends with the players still in the game.
#[test]
fn sail_into_the_west_a_seat_that_left_before_its_turn_is_never_asked() {
    let (mut runner, sail) = sail_board(3, P0, 2, 0);
    let before_p1 = hand(&runner, P1);
    let p2_objects: Vec<ObjectId> = hand(&runner, P2)
        .into_iter()
        .chain(library(&runner, P2))
        .collect();

    cast_and_vote(
        &mut runner,
        sail,
        &[(P0, "embark"), (P1, "embark"), (P2, "return")],
    );
    assert_embark_prompt(&runner, P0);
    concede(&mut runner, P2);
    assert_all_left_the_game(&runner, &p2_objects, "P2's hand and library");
    // The current chooser is still in the game, so their offer stands.
    assert_embark_prompt(&runner, P0);

    answer_embark(&mut runner, P0, true);
    answer_embark(&mut runner, P1, false);
    // CR 102.1 + CR 800.4a: P2 is never offered; the spell finishes at once.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "the departed P2 is not asked"
    );
    assert_eq!(hand(&runner, P0).len(), 7, "P0 drew seven");
    assert_eq!(hand(&runner, P1), before_p1, "P1 kept its hand");
    assert_eq!(runner.state().objects[&sail].zone, Zone::Graveyard);
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// The embark chooser is also Sail's controller and owner. Sail leaves the game
/// with its owner (CR 800.4a), and its instruction still finishes for the
/// players still in the game (CR 608.2m).
#[test]
fn sail_into_the_west_its_conceding_caster_leaves_the_embark_to_the_others() {
    let (mut runner, sail) = sail_board(3, P1, 2, 0);
    let before_p0 = hand(&runner, P0);

    cast_and_vote(
        &mut runner,
        sail,
        &[(P1, "embark"), (P2, "embark"), (P0, "return")],
    );
    answer_embark(&mut runner, P0, false);
    assert_embark_prompt(&runner, P1);

    concede(&mut runner, P1);
    assert!(
        is_in_no_zone(runner.state(), sail),
        "CR 800.4a: Sail left the game with its owner"
    );
    assert_embark_prompt(&runner, P2);
    answer_embark(&mut runner, P2, true);
    assert!(left_the_game(runner.state(), sail));

    assert_eq!(hand(&runner, P2).len(), 7, "P2 drew seven");
    assert_eq!(hand(&runner, P0), before_p0, "P0 kept its hand");
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P2);
}

/// A return chooser concedes while their graveyard choice is open: the cards
/// they could choose left with them, so they return nothing and the next player
/// chooses at once (CR 800.4a + CR 101.4 + CR 608.2m + CR 117.2e).
#[test]
fn sail_into_the_west_a_conceding_return_chooser_passes_the_choice_on() {
    let (mut runner, sail) = sail_board(3, P0, 0, 3);
    let yards: Vec<Vec<ObjectId>> = [P0, P1, P2].map(|p| graveyard(&runner, p)).to_vec();

    cast_and_vote(
        &mut runner,
        sail,
        &[(P0, "return"), (P1, "return"), (P2, "embark")],
    );
    answer_zone_choice(&mut runner, P0, yards[0][..2].to_vec());
    assert_zone_prompt(&runner, P1);

    concede(&mut runner, P1);
    assert_all_left_the_game(&runner, &yards[1], "P1's graveyard");
    assert_zone_prompt(&runner, P2);
    answer_zone_choice(&mut runner, P2, yards[2][..1].to_vec());

    assert_eq!(sorted(hand(&runner, P0)), sorted(yards[0][..2].to_vec()));
    assert_eq!(sorted(hand(&runner, P2)), sorted(yards[2][..1].to_vec()));
    // CR 608.2c: "then you exile Sail into the West".
    assert_eq!(runner.state().objects[&sail].zone, Zone::Exile);
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P2);
}

/// Guard: Tyrant's Choice's sacrifice walk already settles a conceding chooser
/// through its own collector; the next opponent is asked at once.
#[test]
fn tyrants_choice_a_conceding_sacrifice_chooser_passes_the_choice_on() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Tyrant's Choice", false, TYRANTS_CHOICE)
        .id();
    let p1_creatures = [
        scenario.add_creature(P1, "Opponent One Bear", 2, 2).id(),
        scenario.add_creature(P1, "Opponent One Ox", 2, 4).id(),
    ];
    let p2_creatures = [
        scenario.add_creature(P2, "Opponent Two Bear", 2, 2).id(),
        scenario.add_creature(P2, "Opponent Two Ox", 2, 4).id(),
    ];
    stock_seats(&mut scenario, &[P0, P1, P2], 0);
    let mut runner = scenario.build();

    cast_and_vote(
        &mut runner,
        spell,
        &[(P0, "death"), (P1, "death"), (P2, "torture")],
    );
    assert_zone_prompt(&runner, P1);
    concede(&mut runner, P1);
    assert_all_left_the_game(&runner, &p1_creatures, "P1's creatures");
    assert_zone_prompt(&runner, P2);
    answer_zone_choice(&mut runner, P2, vec![p2_creatures[0]]);

    let zone = |id: ObjectId| runner.state().objects[&id].zone;
    assert_eq!(zone(p2_creatures[0]), Zone::Graveyard);
    assert_eq!(zone(p2_creatures[1]), Zone::Battlefield);
    assert_eq!(zone(spell), Zone::Graveyard);
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P2);
}

/// The last embark chooser in turn order concedes at their own offer: no seat is
/// left to ask, so the spell finishes at once (CR 800.4a + CR 608.2n) and the
/// active player receives priority (CR 117.3b), with none given before.
#[test]
fn sail_into_the_west_the_last_embark_chooser_conceding_finishes_the_spell() {
    let (mut runner, sail) = sail_board(3, P0, 2, 0);
    let before_p1 = hand(&runner, P1);
    let p2_objects: Vec<ObjectId> = hand(&runner, P2)
        .into_iter()
        .chain(library(&runner, P2))
        .collect();

    cast_and_vote(
        &mut runner,
        sail,
        &[(P0, "embark"), (P1, "embark"), (P2, "return")],
    );
    answer_embark(&mut runner, P0, true);
    answer_embark(&mut runner, P1, false);
    assert_embark_prompt(&runner, P2);

    concede(&mut runner, P2);
    assert_all_left_the_game(&runner, &p2_objects, "P2's hand and library");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "the spell finished at the departure"
    );
    assert_eq!(hand(&runner, P0).len(), 7, "P0 drew seven");
    assert_eq!(hand(&runner, P1), before_p1, "P1 kept its hand");
    // CR 608.2n: the instant goes to its owner's graveyard as it finishes.
    assert_eq!(runner.state().objects[&sail].zone, Zone::Graveyard);
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// The last embark chooser is also Sail's caster, controller and owner. Sail
/// leaves the game with them (CR 800.4a), and its instruction has already been
/// carried out for the players still in the game (CR 608.2m).
#[test]
fn sail_into_the_west_its_caster_conceding_as_the_last_embark_chooser_finishes_the_spell() {
    let (mut runner, sail) = sail_board(3, P2, 2, 0);
    let before_p0 = hand(&runner, P0);

    cast_and_vote(
        &mut runner,
        sail,
        &[(P2, "embark"), (P0, "embark"), (P1, "return")],
    );
    answer_embark(&mut runner, P0, false);
    answer_embark(&mut runner, P1, true);
    assert_embark_prompt(&runner, P2);

    let events = concede(&mut runner, P2);
    assert!(
        left_the_game(runner.state(), sail),
        "CR 800.4a: Sail left the game with its owner"
    );
    // CR 608.2m: the departure finished Sail's instruction for the players still
    // in the game, so Sail is reported resolved once, not retired unresolved
    // with its departed controller.
    assert_eq!(stack_resolved_count(&events, sail), 1);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "the spell finished at the departure"
    );
    assert_eq!(hand(&runner, P1).len(), 7, "P1 drew seven");
    assert_eq!(hand(&runner, P0), before_p0, "P0 kept its hand");
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// The last return chooser concedes while their graveyard choice is open: the
/// cards they could choose left with them, so they return nothing, and "then you
/// exile Sail into the West" runs at once (CR 800.4a + CR 608.2c).
#[test]
fn sail_into_the_west_the_last_return_chooser_conceding_finishes_the_spell() {
    let (mut runner, sail) = sail_board(3, P0, 0, 3);
    let yards: Vec<Vec<ObjectId>> = [P0, P1, P2].map(|p| graveyard(&runner, p)).to_vec();

    cast_and_vote(
        &mut runner,
        sail,
        &[(P0, "return"), (P1, "return"), (P2, "embark")],
    );
    answer_zone_choice(&mut runner, P0, yards[0][..2].to_vec());
    answer_zone_choice(&mut runner, P1, yards[1][..1].to_vec());
    assert_zone_prompt(&runner, P2);

    concede(&mut runner, P2);
    assert_all_left_the_game(&runner, &yards[2], "P2's graveyard");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "the spell finished at the departure"
    );
    assert_eq!(sorted(hand(&runner, P0)), sorted(yards[0][..2].to_vec()));
    assert_eq!(sorted(hand(&runner, P1)), sorted(yards[1][..1].to_vec()));
    assert_eq!(runner.state().objects[&sail].zone, Zone::Exile);
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// The last return chooser is also Sail's caster, controller and owner. Their
/// graveyard cards and Sail leave the game with them (CR 800.4a); they return
/// nothing, and the instruction has already been carried out for the players
/// still in the game (CR 608.2m).
#[test]
fn sail_into_the_west_its_caster_conceding_as_the_last_return_chooser_finishes_the_spell() {
    let (mut runner, sail) = sail_board(3, P2, 0, 3);
    let yards: Vec<Vec<ObjectId>> = [P0, P1, P2].map(|p| graveyard(&runner, p)).to_vec();
    cast_and_vote(
        &mut runner,
        sail,
        &[(P2, "return"), (P0, "return"), (P1, "embark")],
    );
    answer_zone_choice(&mut runner, P0, yards[0][..2].to_vec());
    answer_zone_choice(&mut runner, P1, yards[1][..1].to_vec());
    assert_zone_prompt(&runner, P2);
    let events = concede(&mut runner, P2);
    assert_all_left_the_game(&runner, &yards[2], "P2's graveyard");
    assert!(
        left_the_game(runner.state(), sail),
        "CR 800.4a: Sail left the game with its owner"
    );
    // CR 608.2m: reported resolved once, not retired unresolved with its departed controller.
    assert_eq!(stack_resolved_count(&events, sail), 1);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(sorted(hand(&runner, P0)), sorted(yards[0][..2].to_vec()));
    assert_eq!(sorted(hand(&runner, P1)), sorted(yards[1][..1].to_vec()));
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P1);
}

/// Braids, Conjurer Adept {2}{U}{U} Legendary Creature — Human Wizard 2/2
/// (MTGJSON Oracle text).
const BRAIDS_CONJURER_ADEPT: &str = "At the beginning of each player's upkeep, that player may put an artifact, creature, or land card from their hand onto the battlefield.";

/// A single bound player rather than a seat of an "each player" walk: the
/// upkeep player concedes while Braids's offer to them is open. They are no
/// longer a player (CR 102.1 + CR 800.4a), so the offer resolves as declined,
/// the trigger finishes, and their turn goes on without an active player, the
/// next player in turn order receiving priority instead (CR 800.4j).
#[test]
fn braids_conjurer_adept_upkeep_player_conceding_at_their_offer_finishes_the_trigger() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let braids = scenario
        .add_creature_from_oracle(P0, "Braids, Conjurer Adept", 2, 2, BRAIDS_CONJURER_ADEPT)
        .id();
    let bear = scenario
        .add_creature_to_hand(P1, "Grizzly Bears", 2, 2)
        .id();
    stock_seats(&mut scenario, &[P0, P1, P2], 0);
    let mut runner = scenario.build();

    pass_until(&mut runner, "P1's upkeep offer", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        )
    });
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => {
            assert_eq!(*player, P1, "Braids asks the upkeep player")
        }
        other => panic!("expected P1's Braids offer, got {other:?}"),
    }

    concede(&mut runner, P1);
    assert_all_left_the_game(&runner, &[bear], "P1's hand");
    let state = runner.state();
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority { player: P2 },
        "CR 800.4j: the trigger finished and the next player receives priority"
    );
    assert!(state.stack.is_empty(), "the trigger left the stack");
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.resolution_stack.is_empty(), "no resolution is live");
    assert_eq!(state.objects[&braids].zone, Zone::Battlefield);

    // The game goes on: P1's turn ends and P2 takes the next one.
    let start_turn = state.turn_number;
    pass_until(&mut runner, "the next turn", |runner| {
        runner.state().turn_number > start_turn
    });
    assert_eq!(runner.state().active_player, P2);
}

/// CR 701.38 + CR 117.2e: Expropriate resolves per-ballot outcomes across
/// successive money votes through public actions. After the final ballot, the
/// controller is prompted for P1's permanent and then immediately for P2's
/// permanent without any intervening priority window; both chosen permanents
/// change control to the caster, Expropriate is exiled, and resolution settles.
#[test]
fn expropriate_money_votes_prompt_successively_without_priority_and_gain_control() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let expropriate = scenario
        .add_spell_to_hand_from_oracle(P0, "Expropriate", false, EXPROPRIATE)
        .id();
    let p0_perm = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let p1_perm = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let p2_perm = scenario.add_creature(P2, "Hill Giant", 3, 3).id();
    stock_seats(&mut scenario, &[P0, P1, P2], 0);
    let mut runner = scenario.build();

    let tally_events = cast_and_vote(
        &mut runner,
        expropriate,
        &[(P0, "time"), (P1, "money"), (P2, "money")],
    );
    assert_vote_resolved(&tally_events, "time", 1);
    assert_vote_resolved(&tally_events, "money", 2);

    // First money ballot (P1): P0 chooses a permanent owned by P1 with no priority window.
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice {
            player,
            cards,
            count,
            ..
        } => {
            assert_eq!(
                *player, P0,
                "Expropriate's controller chooses for P1's ballot"
            );
            assert_eq!(*count, 1);
            assert!(
                cards.contains(&p1_perm),
                "P1's permanent must be offered for P1's money vote, got {cards:?}"
            );
            assert!(
                !cards.contains(&p2_perm) && !cards.contains(&p0_perm),
                "only permanents owned by P1 may be offered, got {cards:?}"
            );
        }
        other => panic!("expected first Expropriate money prompt, got {other:?}"),
    }
    let mut selection_events = runner
        .act(GameAction::SelectCards {
            cards: vec![p1_perm],
        })
        .expect("P0 selects P1's permanent")
        .events;

    // CR 608.2c: "Exile Expropriate." follows every ballot, so the spell is still on the stack here.
    assert_eq!(
        runner.state().objects[&expropriate].zone,
        Zone::Stack,
        "Expropriate is not exiled before the last ballot"
    );

    // Second money ballot (P2): P0 is prompted immediately for P2's permanent, still no priority.
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice {
            player,
            cards,
            count,
            ..
        } => {
            assert_eq!(
                *player, P0,
                "Expropriate's controller chooses for P2's ballot"
            );
            assert_eq!(*count, 1);
            assert!(
                cards.contains(&p2_perm),
                "P2's permanent must be offered for P2's money vote, got {cards:?}"
            );
            assert!(
                !cards.contains(&p1_perm) && !cards.contains(&p0_perm),
                "only permanents owned by P2 may be offered, got {cards:?}"
            );
        }
        other => panic!("expected second Expropriate money prompt, got {other:?}"),
    }
    selection_events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: vec![p2_perm],
            })
            .expect("P0 selects P2's permanent")
            .events,
    );

    let state = runner.state();
    assert_eq!(
        state.objects[&p1_perm].controller, P0,
        "P0 gained control of P1's permanent"
    );
    assert_eq!(
        state.objects[&p2_perm].controller, P0,
        "P0 gained control of P2's permanent"
    );
    assert_eq!(state.extra_turns.len(), 1, "one time vote, one extra turn");
    assert_eq!(
        state.objects[&expropriate].zone,
        Zone::Exile,
        "Expropriate exiles itself as it resolves"
    );
    let exile_moves = selection_events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged { object_id, to: Zone::Exile, .. } if *object_id == expropriate
            )
        })
        .count();
    assert_eq!(exile_moves, 1, "CR 608.2c: Expropriate is exiled once");
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P0);
}

/// CR 608.2c + CR 500.7: three time votes take three extra turns, then "Exile
/// Expropriate." still runs even though no money vote was cast, so the spell
/// never reaches the graveyard (CR 608.2n).
#[test]
fn expropriate_all_time_votes_take_three_extra_turns_and_exile_it() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let expropriate = scenario.add_real_card(P0, "Expropriate", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        (0..9)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    stock_seats(&mut scenario, &[P0, P1, P2], 0);
    let mut runner = scenario.build();

    let tally_events = cast_and_vote(
        &mut runner,
        expropriate,
        &[(P0, "time"), (P1, "time"), (P2, "time")],
    );
    assert_vote_resolved(&tally_events, "time", 3);

    let state = runner.state();
    assert_eq!(
        state.extra_turns.len(),
        3,
        "each time vote takes an extra turn"
    );
    assert!(state.extra_turns.iter().all(|turn| turn.player == P0));
    assert_eq!(
        state.objects[&expropriate].zone,
        Zone::Exile,
        "Expropriate exiles itself after the vote"
    );
    assert!(!graveyard(&runner, P0).contains(&expropriate));
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P0);
}

/// CR 104.3a + CR 800.4a + CR 608.2d + CR 609.3: the voter conceding while
/// Expropriate's controller chooses a permanent for their money vote takes
/// every permanent they own out of the game, so that ballot can choose
/// nothing. It settles with no selection, and the controller is asked for the
/// next money ballot (P2's) right away: no priority window opens in between
/// (CR 117.2e). P0 then gains control of P2's chosen permanent and Expropriate
/// finishes resolving.
#[test]
fn expropriate_voter_conceding_at_their_money_prompt_settles_that_ballot_and_continues() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let expropriate = scenario
        .add_spell_to_hand_from_oracle(P0, "Expropriate", false, EXPROPRIATE)
        .id();
    let p0_perm = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let p1_perm = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let p2_perm = scenario.add_creature(P2, "Hill Giant", 3, 3).id();
    stock_seats(&mut scenario, &[P0, P1, P2], 0);
    let mut runner = scenario.build();

    let tally_events = cast_and_vote(
        &mut runner,
        expropriate,
        &[(P0, "time"), (P1, "money"), (P2, "money")],
    );
    assert_vote_resolved(&tally_events, "time", 1);
    assert_vote_resolved(&tally_events, "money", 2);

    // First money ballot (P1): P0 is choosing among P1's permanents.
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P0, "Expropriate's controller chooses");
            assert_eq!(cards, &vec![p1_perm], "P1's ballot offers P1's permanent");
        }
        other => panic!("expected the first Expropriate money prompt, got {other:?}"),
    }

    // P1 concedes at that prompt: their permanent leaves the game, so their
    // ballot has no permanent left to choose.
    concede(&mut runner, P1);
    assert_all_left_the_game(&runner, &[p1_perm], "P1's permanent");

    // Second money ballot (P2): P0 is asked next, with no priority in between.
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(
                *player, P0,
                "Expropriate's controller chooses for P2's ballot"
            );
            assert_eq!(
                cards,
                &vec![p2_perm],
                "only P2's permanent is offered for P2's money vote"
            );
        }
        other => panic!("expected the second Expropriate money prompt, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![p2_perm],
        })
        .expect("P0 selects P2's permanent");

    let state = runner.state();
    assert_eq!(
        state.objects[&p2_perm].controller, P0,
        "P0 gained control of P2's permanent"
    );
    assert_eq!(state.objects[&p0_perm].controller, P0);
    // CR 608.2d + CR 609.3: P1's emptied ballot chose nothing, so it gained
    // control of nothing; only P2's ballot installed a control effect.
    let control_effects: Vec<_> = state
        .transient_continuous_effects
        .iter()
        .filter(|effect| {
            effect.source_id == expropriate
                && effect
                    .modifications
                    .contains(&ContinuousModification::ChangeController)
        })
        .map(|effect| effect.affected.clone())
        .collect();
    assert_eq!(
        control_effects,
        vec![TargetFilter::SpecificObject { id: p2_perm }],
        "the emptied ballot gains control of nothing"
    );
    assert_eq!(
        state.objects[&expropriate].zone,
        Zone::Exile,
        "Expropriate exiles itself as it resolves"
    );
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P0);
}

/// CR 104.3a + CR 800.4a + CR 400.7 + CR 117.2e: P2 controls P1's Grizzly
/// Bears through Rise of the Dark Realms, and P1 also controls their own Hill
/// Giant. P0 casts Expropriate and P1 votes money, so P0 chooses between the
/// Bears and Hill Giant, both owned by P1. P2 conceding at that prompt exiles
/// the Bears, which P2 still controlled (CR 800.4a), while Hill Giant stays a
/// legal choice. The prompt is refreshed at once, with no priority in between,
/// to offer only Hill Giant; the Bears' old ID is rejected, and P0 gains
/// control of Hill Giant as Expropriate finishes resolving.
#[test]
fn expropriate_money_prompt_is_refreshed_when_a_departure_exiles_one_of_its_choices() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let expropriate = scenario
        .add_spell_to_hand_from_oracle(P0, "Expropriate", false, EXPROPRIATE)
        .id();
    let rise = scenario
        .add_spell_to_hand_from_oracle(
            P2,
            "Rise of the Dark Realms",
            false,
            RISE_OF_THE_DARK_REALMS,
        )
        .id();
    let bears = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    stock_seats(&mut scenario, &[P0, P1, P2], 0);
    let mut runner = scenario.build();

    // P2's turn: Rise of the Dark Realms puts P1's Bears onto the battlefield
    // under P2's control.
    pass_until(&mut runner, "P2's precombat main", |runner| {
        let state = runner.state();
        state.active_player == P2
            && state.phase == Phase::PreCombatMain
            && state.waiting_for == WaitingFor::Priority { player: P2 }
    });
    let _ = runner.cast(rise).resolve();
    let state = runner.state();
    assert_eq!(state.objects[&bears].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&bears].controller, P2,
        "P2 controls the Bears"
    );
    assert_eq!(state.objects[&bears].owner, P1, "P1 still owns the Bears");

    // P0's next turn: Expropriate, with one money vote (P1's).
    pass_until(&mut runner, "P0's precombat main", |runner| {
        let state = runner.state();
        state.active_player == P0
            && state.phase == Phase::PreCombatMain
            && state.waiting_for == WaitingFor::Priority { player: P0 }
    });
    let tally_events = cast_and_vote(
        &mut runner,
        expropriate,
        &[(P0, "time"), (P1, "money"), (P2, "time")],
    );
    assert_vote_resolved(&tally_events, "time", 2);
    assert_vote_resolved(&tally_events, "money", 1);

    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P0, "Expropriate's controller chooses");
            assert_eq!(
                sorted(cards.clone()),
                sorted(vec![bears, giant]),
                "both permanents P1 owns are offered for P1's money vote"
            );
        }
        other => panic!("expected P1's money prompt, got {other:?}"),
    }

    // P2 concedes at P0's prompt: the Bears P2 controlled are exiled.
    concede(&mut runner, P2);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Exile,
        "CR 800.4a: an object the departed player controlled is exiled"
    );

    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P0, "the same prompt, with no priority in between");
            assert_eq!(cards, &vec![giant], "only Hill Giant is left to choose");
        }
        other => panic!("expected the refreshed money prompt, got {other:?}"),
    }
    assert!(
        runner
            .act(GameAction::SelectCards { cards: vec![bears] })
            .is_err(),
        "CR 400.7: the exiled Bears are a new object the choice can't name"
    );
    runner
        .act(GameAction::SelectCards { cards: vec![giant] })
        .expect("P0 chooses Hill Giant");

    let state = runner.state();
    assert_eq!(
        state.objects[&giant].controller, P0,
        "P0 gained control of Hill Giant"
    );
    assert_eq!(
        state.objects[&expropriate].zone,
        Zone::Exile,
        "Expropriate exiles itself as it resolves"
    );
    assert_no_object_on_stack(&runner);
    assert_resolved_and_turn_advances(&mut runner, P0);
}
