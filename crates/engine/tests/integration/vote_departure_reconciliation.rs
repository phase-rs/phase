//! Issue #9304 — a vote reconciles players who leave the game while it is
//! being taken.
//!
//! A vote carries its whole unresolved state (tallies, ballot ledger and the
//! queue of voters still to vote) on its `WaitingFor::VoteChoice` prompt.
//! CR 701.38a: each player, in turn order, votes. CR 800.4a: a player who left
//! the game is no longer one of those players, so:
//!
//! * no vote prompt is ever put to a player who left;
//! * a departed voter casts no ballot, and no choice is made in their place;
//! * ballots cast before a voter left stay in the tally (CR 800.4i);
//! * once no voter remains, the vote is finalized from the ballots already
//!   cast, and the rest of the spell (CR 608.2c) runs after that, once.
//!
//! For friend-or-foe labeling (`VoteActor::Delegated`) the labeled subject and
//! the labeling controller are separate: a departed subject is skipped, and a
//! departed controller can label nobody further.

use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{VoteActor, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Expropriate {7}{U}{U} Sorcery (Scryfall Oracle text).
const EXPROPRIATE: &str = "Council's dilemma — Starting with you, each player votes for time or money. For each time vote, take an extra turn after this one. For each money vote, choose a permanent owned by the voter and gain control of it. Exile Expropriate.";

/// Regna's Sanction {3}{W} Sorcery (Scryfall Oracle text).
const REGNAS_SANCTION: &str = "For each player, choose friend or foe. Each friend puts a +1/+1 counter on each creature they control. Each foe chooses one untapped creature they control, then taps the rest.";

const TIME: u32 = 0;
const FRIEND: u32 = 0;
const FOE: u32 = 1;

/// A precombat-main board with `seats` players, P0 active, where P0 holds
/// `spell`. Every seat holds two cards in hand and ten in its library.
fn board(seats: u8, name: &str, oracle: &str) -> (GameRunner, ObjectId) {
    let (scenario, spell) = scenario(seats, name, oracle);
    (scenario.build(), spell)
}

fn scenario(seats: u8, name: &str, oracle: &str) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .id();
    for seat in (0..seats).map(PlayerId) {
        for n in 0..2 {
            scenario.add_card_to_hand(seat, &format!("Hand Filler {} {n}", seat.0));
        }
        for n in 0..10 {
            scenario.add_card_to_library_top(seat, &format!("Library Card {} {n}", seat.0));
        }
    }
    (scenario, spell)
}

/// The open vote prompt: `(subject, authorized actor, remaining voters,
/// tallies, ballot ledger)`.
#[allow(clippy::type_complexity)]
fn vote_prompt(
    runner: &GameRunner,
) -> (
    PlayerId,
    PlayerId,
    Vec<PlayerId>,
    Vec<u32>,
    Vec<(PlayerId, u32)>,
) {
    match &runner.state().waiting_for {
        WaitingFor::VoteChoice {
            player,
            actor,
            remaining_voters,
            tallies,
            ballots,
            ..
        } => (
            *player,
            actor.resolve(*player),
            remaining_voters.iter().map(|(voter, _)| *voter).collect(),
            tallies.clone(),
            ballots.iter().copied().collect(),
        ),
        other => panic!("expected an open vote, got {other:?}"),
    }
}

/// Submit `choice` for the voter the engine is asking, which must be `voter`.
fn vote(runner: &mut GameRunner, voter: PlayerId, choice: &str, log: &mut Vec<GameEvent>) {
    let (subject, _, _, _, _) = vote_prompt(runner);
    assert_eq!(subject, voter, "CR 701.38a: votes proceed in turn order");
    let result = runner
        .act(GameAction::ChooseOption {
            choice: choice.to_string(),
        })
        .expect("the vote is accepted");
    log.extend(result.events);
}

/// CR 104.3a: `player` concedes, which they may do at any time.
fn concede(runner: &mut GameRunner, player: PlayerId, log: &mut Vec<GameEvent>) {
    let result = apply(
        runner.state_mut(),
        player,
        GameAction::Concede { player_id: player },
    )
    .expect("a player may concede at any time");
    log.extend(result.events);
}

/// Every `VoteResolved` tally in `events`, as `(option, votes)` pairs.
fn vote_resolutions(events: &[GameEvent]) -> Vec<Vec<(String, u32)>> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::VoteResolved { tallies, .. } => Some(tallies.clone()),
            _ => None,
        })
        .collect()
}

fn tally(pairs: &[(&str, u32)]) -> Vec<(String, u32)> {
    pairs
        .iter()
        .map(|(option, votes)| ((*option).to_string(), *votes))
        .collect()
}

/// No vote prompt is open, and the resolution has finished: a player still in
/// the game holds priority on an empty stack.
fn assert_vote_finished(runner: &GameRunner) {
    let state = runner.state();
    let WaitingFor::Priority { player } = state.waiting_for else {
        panic!(
            "expected priority after the vote, got {:?}",
            state.waiting_for
        );
    };
    assert!(
        engine::game::players::is_alive(state, player),
        "CR 800.4a: priority never goes to a player who left"
    );
    assert!(state.stack.is_empty(), "the stack is empty");
    assert!(
        state.resolving_stack_entry.is_none(),
        "nothing is resolving"
    );
    assert!(state.resolution_stack.is_empty(), "no resolution is live");
}

/// How many times `spell` was reported resolved.
fn stack_resolved_count(events: &[GameEvent], spell: ObjectId) -> usize {
    events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == spell),
        )
        .count()
}

/// Expropriate finished: the rest of the spell ran after the tally, once
/// (CR 608.2c + CR 608.2n), and one extra turn was granted per time vote.
fn assert_expropriate_finished(
    runner: &GameRunner,
    log: &[GameEvent],
    spell: ObjectId,
    time_votes: usize,
) {
    assert_vote_finished(runner);
    let state = runner.state();
    assert_ne!(
        state.objects[&spell].zone,
        Zone::Stack,
        "Expropriate left the stack"
    );
    assert_eq!(
        stack_resolved_count(log, spell),
        1,
        "CR 608.2n: Expropriate finishes resolving exactly once"
    );
    assert_eq!(
        state.extra_turns.len(),
        time_votes,
        "one extra turn per time vote cast"
    );
}

/// A voter still queued leaves before the current voter answers. The current
/// voter's ballot advances straight to the next live voter, never to the one
/// who left, and the final tally counts only the ballots actually cast.
#[test]
fn a_queued_voter_who_left_is_never_asked() {
    let (mut runner, spell) = board(3, "Expropriate", EXPROPRIATE);
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());

    let (subject, _, queue, _, _) = vote_prompt(&runner);
    assert_eq!((subject, queue), (P0, vec![P1, P2]));

    concede(&mut runner, P1, &mut log);
    let (subject, _, queue, tallies, ballots) = vote_prompt(&runner);
    assert_eq!(subject, P0, "P0's prompt still stands");
    assert_eq!(
        queue,
        vec![P2],
        "the departed voter is pruned from the queue"
    );
    assert_eq!(tallies, vec![0, 0]);
    assert!(ballots.is_empty());

    vote(&mut runner, P0, "time", &mut log);
    let (subject, _, queue, tallies, ballots) = vote_prompt(&runner);
    assert_eq!(subject, P2, "CR 800.4a: P1 left, so P2 votes next");
    assert!(queue.is_empty());
    assert_eq!(tallies, vec![1, 0]);
    assert_eq!(ballots, vec![(P0, TIME)]);

    vote(&mut runner, P2, "time", &mut log);
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("time", 2), ("money", 0)])]
    );
    assert_eq!(
        runner
            .state()
            .last_vote_ballots
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![(P0, TIME), (P2, TIME)],
        "the ledger holds only the ballots cast"
    );
    assert_expropriate_finished(&runner, &log, spell, 2);
}

/// The current voter leaves before answering. Their ballot is skipped, the
/// ballots already cast are kept, the next live voter is asked, and the tally
/// and the post-vote instruction happen exactly once.
#[test]
fn a_current_voter_who_leaves_is_skipped_and_the_next_voter_is_asked() {
    let (mut runner, spell) = board(4, "Expropriate", EXPROPRIATE);
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());

    vote(&mut runner, P0, "time", &mut log);
    let (subject, _, _, _, _) = vote_prompt(&runner);
    assert_eq!(subject, P1);

    concede(&mut runner, P1, &mut log);
    let (subject, actor, queue, tallies, ballots) = vote_prompt(&runner);
    assert_eq!((subject, actor), (P2, P2), "the next live voter is asked");
    assert_eq!(queue, vec![P3]);
    assert_eq!(tallies, vec![1, 0], "P1 cast no ballot");
    assert_eq!(ballots, vec![(P0, TIME)], "P0's ballot is kept");
    assert!(
        vote_resolutions(&log).is_empty(),
        "the vote is not over yet"
    );

    vote(&mut runner, P2, "time", &mut log);
    vote(&mut runner, P3, "time", &mut log);
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("time", 3), ("money", 0)])],
        "the vote resolves exactly once"
    );
    assert_eq!(
        runner
            .state()
            .last_vote_ballots
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![(P0, TIME), (P2, TIME), (P3, TIME)]
    );
    assert_expropriate_finished(&runner, &log, spell, 3);
}

/// Every voter still to vote leaves: a queued voter first, then the current
/// one. No ballot is invented for either; the vote is finalized from the
/// ballots already cast and the rest of Expropriate runs.
#[test]
fn when_every_remaining_voter_leaves_the_vote_finalizes_from_cast_ballots() {
    let (mut runner, spell) = board(4, "Expropriate", EXPROPRIATE);
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());

    vote(&mut runner, P0, "time", &mut log);
    vote(&mut runner, P1, "time", &mut log);
    concede(&mut runner, P3, &mut log);
    let (subject, _, queue, _, _) = vote_prompt(&runner);
    assert_eq!(subject, P2);
    assert!(queue.is_empty(), "the departed P3 is pruned");

    concede(&mut runner, P2, &mut log);
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::VoteChoice { .. }),
        "no vote prompt remains"
    );
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("time", 2), ("money", 0)])],
        "only the cast ballots are tallied"
    );
    assert_eq!(
        runner
            .state()
            .last_vote_ballots
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![(P0, TIME), (P1, TIME)]
    );
    assert_expropriate_finished(&runner, &log, spell, 2);
}

/// The current voter leaves through a state-based action (CR 704.5a: life 0)
/// rather than a concession: the same reconciliation applies.
#[test]
fn a_current_voter_who_loses_to_a_state_based_action_is_skipped() {
    let (mut runner, spell) = board(4, "Expropriate", EXPROPRIATE);
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());

    vote(&mut runner, P0, "time", &mut log);
    assert_eq!(vote_prompt(&runner).0, P1);

    runner
        .state_mut()
        .players
        .iter_mut()
        .find(|seat| seat.id == P1)
        .expect("P1 is seated")
        .life = 0;
    let mut sba_events = Vec::new();
    engine::game::sba::check_state_based_actions(runner.state_mut(), &mut sba_events);
    assert!(
        !engine::game::players::is_alive(runner.state(), P1),
        "CR 704.5a: P1 lost the game"
    );
    log.extend(sba_events);

    let (subject, _, queue, tallies, ballots) = vote_prompt(&runner);
    assert_eq!(subject, P2, "the next live voter is asked");
    assert_eq!(queue, vec![P3]);
    assert_eq!(tallies, vec![1, 0], "P1 cast no ballot");
    assert_eq!(ballots, vec![(P0, TIME)]);

    vote(&mut runner, P2, "time", &mut log);
    vote(&mut runner, P3, "time", &mut log);
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("time", 3), ("money", 0)])]
    );
    assert_expropriate_finished(&runner, &log, spell, 3);
}

/// The vote's controller leaves while another player is voting. Under an
/// ordinary vote each voter acts for themselves, so the open prompt stands and
/// the players still in the game finish voting; the controller's earlier ballot
/// still counts (CR 800.4i), and the resolution finishes under a player still
/// in the game. Contrast the friend-or-foe labeling controller below, who is
/// the only player authorized to act.
#[test]
fn a_vote_goes_on_without_its_departed_controller() {
    let (mut runner, spell) = board(4, "Expropriate", EXPROPRIATE);
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());

    vote(&mut runner, P0, "time", &mut log);
    assert_eq!(vote_prompt(&runner).0, P1);

    concede(&mut runner, P0, &mut log);
    let (subject, actor, queue, tallies, ballots) = vote_prompt(&runner);
    assert_eq!((subject, actor), (P1, P1), "P1's prompt stands");
    assert_eq!(queue, vec![P2, P3]);
    assert_eq!(tallies, vec![1, 0]);
    assert_eq!(ballots, vec![(P0, TIME)], "P0's cast ballot is kept");

    vote(&mut runner, P1, "time", &mut log);
    vote(&mut runner, P2, "time", &mut log);
    vote(&mut runner, P3, "time", &mut log);
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("time", 4), ("money", 0)])]
    );
    assert_eq!(
        runner
            .state()
            .last_vote_ballots
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![(P0, TIME), (P1, TIME), (P2, TIME), (P3, TIME)]
    );
    assert_vote_finished(&runner);
}

fn counters(runner: &GameRunner, creature: ObjectId) -> u32 {
    runner.state().objects[&creature]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// Regna's Sanction cast by P0 on a four-player board where P0, P2 and P3 each
/// control one creature and P1 controls none.
fn regnas_sanction_board() -> (GameRunner, ObjectId, [ObjectId; 3]) {
    let (mut scenario, spell) = scenario(4, "Regna's Sanction", REGNAS_SANCTION);
    let creatures = [P0, P2, P3].map(|seat| {
        scenario
            .add_creature(seat, &format!("Bear {}", seat.0), 2, 2)
            .id()
    });
    (scenario.build(), spell, creatures)
}

/// Friend-or-foe: labeled subjects leave. A queued subject is pruned, and the
/// subject being labeled when they leave is skipped; the controller keeps
/// labeling the players still in the game, and the labels already made are
/// carried out.
#[test]
fn friend_or_foe_skips_labeled_subjects_who_leave() {
    let (mut runner, spell, [p0_bear, _, _]) = regnas_sanction_board();
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());

    vote(&mut runner, P0, "friend", &mut log);
    let (subject, actor, queue, _, _) = vote_prompt(&runner);
    assert_eq!((subject, actor), (P1, P0), "P0 labels P1");
    assert_eq!(queue, vec![P2, P3]);

    // A queued subject leaves: P1's labeling prompt stands.
    concede(&mut runner, P3, &mut log);
    let (subject, actor, queue, _, _) = vote_prompt(&runner);
    assert_eq!((subject, actor), (P1, P0));
    assert_eq!(queue, vec![P2], "the departed subject is pruned");

    vote(&mut runner, P1, "foe", &mut log);
    let (subject, actor, _, tallies, ballots) = vote_prompt(&runner);
    assert_eq!((subject, actor), (P2, P0));
    assert_eq!(tallies, vec![1, 1]);
    assert_eq!(ballots, vec![(P0, FRIEND), (P1, FOE)]);

    // The subject being labeled leaves: their label is skipped, and with no
    // subject left the labeling is finalized.
    concede(&mut runner, P2, &mut log);
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::VoteChoice { .. }),
        "no labeling prompt remains"
    );
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("friend", 1), ("foe", 1)])]
    );
    assert_eq!(
        runner
            .state()
            .last_vote_ballots
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![(P0, FRIEND), (P1, FOE)]
    );
    assert_eq!(counters(&runner, p0_bear), 1, "the friend's creature grows");
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
}

/// Friend-or-foe: the controller who labels every subject leaves. Nobody else
/// labels in their place (they were the only player authorized to), so the
/// labeling ends with the labels already made: no prompt is ever put to the
/// departed controller, and the unlabeled subjects are neither friend nor foe.
#[test]
fn friend_or_foe_ends_with_the_labels_made_when_the_labeling_controller_leaves() {
    let (mut runner, spell, [_, p2_bear, p3_bear]) = regnas_sanction_board();
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());

    vote(&mut runner, P0, "friend", &mut log);
    vote(&mut runner, P1, "foe", &mut log);
    let (subject, actor, queue, _, _) = vote_prompt(&runner);
    assert_eq!((subject, actor), (P2, P0));
    assert_eq!(queue, vec![P3]);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::VoteChoice {
            actor: VoteActor::Delegated(P0),
            ..
        }
    ));

    concede(&mut runner, P0, &mut log);
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::VoteChoice { .. }),
        "CR 800.4a: no labeling prompt is put to the departed controller"
    );
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("friend", 1), ("foe", 1)])],
        "the labeling ends with the labels already made"
    );
    assert_eq!(
        runner
            .state()
            .last_vote_ballots
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![(P0, FRIEND), (P1, FOE)]
    );
    for bear in [p2_bear, p3_bear] {
        let object = &runner.state().objects[&bear];
        assert_eq!(
            (counters(&runner, bear), object.tapped),
            (0, false),
            "unlabeled subjects are neither friend nor foe"
        );
    }
    assert_vote_finished(&runner);
}

/// The vote is over and its per-ballot bodies are being carried out
/// (`PendingVoteBallotIteration`). A voter whose ballot is still queued there
/// leaves while the controller chooses for an earlier ballot. Their ballot was
/// cast, so it still counts (CR 800.4i) and is not replaced; its body finds
/// nothing of theirs left to choose (CR 800.4a), so nobody is asked about it,
/// and the spell finishes once.
#[test]
fn a_cast_ballot_of_a_voter_who_left_still_counts_and_asks_nobody() {
    let (mut scenario, spell) = scenario(3, "Expropriate", EXPROPRIATE);
    let p1_bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let p2_giant = scenario.add_creature(P2, "Hill Giant", 3, 3).id();
    let mut runner = scenario.build();
    let mut log = Vec::new();
    log.extend(runner.cast(spell).resolve().events().iter().cloned());

    vote(&mut runner, P0, "time", &mut log);
    vote(&mut runner, P1, "money", &mut log);
    vote(&mut runner, P2, "money", &mut log);
    assert_eq!(
        vote_resolutions(&log),
        vec![tally(&[("time", 1), ("money", 2)])]
    );
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!((*player, cards.clone()), (P0, vec![p1_bear]));
        }
        other => panic!("expected P0's choice for P1's ballot, got {other:?}"),
    }

    concede(&mut runner, P2, &mut log);
    assert_eq!(runner.state().objects[&p2_giant].zone, Zone::Exile);
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!((*player, cards.clone()), (P0, vec![p1_bear]));
        }
        other => panic!("P0's choice for P1's ballot stands, got {other:?}"),
    }
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![p1_bear],
        })
        .expect("P0 selects P1's permanent");
    log.extend(result.events);

    assert_eq!(runner.state().objects[&p1_bear].controller, P0);
    assert_eq!(stack_resolved_count(&log, spell), 1);
    assert_vote_finished(&runner);
    assert_eq!(runner.state().extra_turns.len(), 1, "one time vote");
}
